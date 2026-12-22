//! The import commands with their worker threads. The emitter is where a test looks in: a worker sends its progress from
//! inside the work, so a hook there can hold it, break it, or look at what others see at that moment.

use super::*;
use crate::import::test_support::{below, light, put, tick, Bench};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Condvar, MutexGuard};

type Hook = Box<dyn FnMut(&str, &Value) + Send>;

/// Keeps what is sent.
#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<(String, Value)>>,
    more: Condvar,
    hook: Mutex<Option<Hook>>,
}

impl ProgressEmitter for Recorder {
    fn emit_json(&self, name: &str, payload: Value) {
        if let Some(hook) = self.hook.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
            hook(name, &payload);
        }
        self.events().push((name.into(), payload));
        self.more.notify_all();
    }
}

impl Recorder {
    fn events(&self) -> MutexGuard<'_, Vec<(String, Value)>> {
        self.events.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// A bench and the app over its catalog.
struct App {
    ctx: Arc<ServiceContext>,
    sent: Arc<Recorder>,
    /// Ends of runs already waited for.
    ends: std::cell::Cell<usize>,
    /// Last: the catalog is closed before its folder goes.
    b: Bench,
}

impl App {
    /// `lights` frames on a watched card.
    fn new(lights: u32) -> Self {
        let b = Bench::new();
        for n in 1..=lights {
            put(&b.card, &format!("a/L_{n:03}.fits"), &light("M31", n));
        }
        b.watch_card();
        let ctx = Arc::new(ServiceContext::new_for_tests(b.db.path().to_path_buf()));
        Self { ctx, sent: Arc::default(), ends: Default::default(), b }
    }

    fn hook(&self, hook: impl FnMut(&str, &Value) + Send + 'static) {
        *self.sent.hook.lock().unwrap_or_else(|p| p.into_inner()) = Some(Box::new(hook));
    }

    fn unhook(&self) {
        *self.sent.hook.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// Hold the worker at the first progress event `when` picks. Hears of it, lets it go.
    fn hold(&self, when: impl Fn(&Value) -> bool + Send + 'static) -> (Receiver<()>, Sender<()>) {
        let (reached, hears) = channel();
        let (go, waits) = channel::<()>();
        let mut held = false;
        self.hook(move |name, p| {
            if name == PROGRESS_EVENT && !held && when(p) {
                held = true;
                reached.send(()).unwrap();
                waits.recv_timeout(Duration::from_secs(60)).unwrap();
            }
            slow_down(name, p);
        });
        (hears, go)
    }

    /// The end of the run the last command started.
    fn end(&self) -> (i64, ImportRunStatus) {
        let nth = self.ends.get();
        self.ends.set(nth + 1);
        let find = |events: &[(String, Value)]| events.iter().filter(|(n, _)| n == COMPLETE_EVENT).nth(nth).map(|(_, p)| p.clone());
        let (events, timeout) = self
            .sent
            .more
            .wait_timeout_while(self.sent.events(), Duration::from_secs(60), |e| find(e).is_none())
            .unwrap();
        assert!(!timeout.timed_out(), "no import-complete: {:?}", *events);
        let end: ImportCompleteEvent = serde_json::from_value(find(&events).unwrap()).unwrap();
        (end.run_id, end.status)
    }

    fn progress(&self) -> Vec<ImportProgressEvent> {
        self.sent
            .events()
            .iter()
            .filter(|(n, _)| n == PROGRESS_EVENT)
            .map(|(_, p)| serde_json::from_value(p.clone()).unwrap())
            .collect()
    }

    fn try_scan(&self, policy: &PathPolicy, source: &Path, library: Option<&Path>) -> Result<ImportRun, ApiError> {
        let library = library.map(|l| l.to_str().unwrap());
        scan_import_source(&self.ctx, self.sent.clone(), policy, source.to_str().unwrap(), library)
    }

    fn scan(&self) -> ImportRun {
        self.try_scan(&PathPolicy::AllowAll, &self.b.card, Some(&self.b.library)).unwrap()
    }

    /// A run that has been read.
    fn ready(&self) -> i64 {
        let id = self.scan().id;
        assert_eq!(self.end(), (id, ImportRunStatus::Ready));
        id
    }

    fn start(&self, id: i64) -> Result<ImportRun, ApiError> {
        start_import(&self.ctx, self.sent.clone(), &PathPolicy::AllowAll, id)
    }

    fn resume(&self, id: i64, retry_failed: bool) -> Result<ImportRun, ApiError> {
        resume_import(&self.ctx, self.sent.clone(), &PathPolicy::AllowAll, id, retry_failed)
    }

    fn cancel(&self, id: i64) -> Result<(), ApiError> {
        cancel_import(&self.ctx, self.sent.clone(), &PathPolicy::AllowAll, id)
    }

    fn edit(&self, id: i64, ids: Option<&[i64]>, group: Option<&str>, edit: ImportEdit) -> Result<ImportPlanPage, ApiError> {
        edit_import_items(&self.ctx, &PathPolicy::AllowAll, id, ids, group, &edit)
    }

    fn page(&self, id: i64) -> ImportPlanPage {
        get_import_plan(&self.ctx, id, None, 0, 1000, false).unwrap()
    }

    fn listed(&self, id: i64) -> ImportRun {
        list_imports(&self.ctx).unwrap().into_iter().find(|r| r.id == id).unwrap()
    }

    /// Whether the library holds the original's bytes.
    fn copied(&self, n: u32) -> bool {
        let to = below(&self.b.library, &format!("Lights/M31/2026-12-12/Ha/L_{n:03}.fits"));
        std::fs::read(to).is_ok_and(|bytes| bytes == light("M31", n))
    }

    fn sql(&self, sql: &str) {
        assert!(self.b.db.conn().execute(sql, []).unwrap() > 0, "{sql}");
    }

    /// A run whose worker panicked with one file placed.
    fn broken(&self) -> i64 {
        let id = self.ready();
        self.hook(|name, p| {
            slow_down(name, p);
            assert!(!is_copying(p, 1), "the worker broke");
        });
        self.start(id).unwrap();
        assert_eq!(self.end(), (id, ImportRunStatus::Interrupted));
        self.unhook();
        id
    }
}

fn is_copying(p: &Value, current: i64) -> bool {
    p["phase"] == "copying" && p["current"] == current
}

/// Long enough for the copy to tell of every file, however small.
fn slow_down(name: &str, p: &Value) {
    if name == PROGRESS_EVENT && p["phase"] == "copying" {
        std::thread::sleep(PROGRESS_EVERY + Duration::from_millis(10));
    }
}

// ---- the whole way ----

#[test]
fn a_night_goes_through_all_commands() {
    let app = App::new(3);
    put(&app.b.base().join("elsewhere"), "x.txt", b"x");
    // Whoever hears of an end finds it stored, and may start the next import.
    let ctx = app.ctx.clone();
    app.hook(move |name, p| {
        if name == COMPLETE_EVENT {
            let run = list_imports(&ctx).unwrap().into_iter().find(|r| r.id == p["runId"]).unwrap();
            assert_eq!(serde_json::to_value(run.status).unwrap(), p["status"]);
            assert_eq!(active::running(ctx.db.get().unwrap().path()), HashSet::new());
            drop(active::claim(ctx.db.get().unwrap().path()).unwrap());
        }
    });

    let run = app.scan();
    assert_eq!((run.status, run.library_path.as_deref()), (ImportRunStatus::Scanning, app.b.library.to_str()));
    assert_eq!(app.end(), (run.id, ImportRunStatus::Ready));
    let id = run.id;

    let page = app.page(id);
    assert_eq!((page.items_total, page.groups.len(), page.blockers.len()), (3, 1, 0), "{:?}", page.blockers);
    let third = page.items.iter().find(|i| i.rel_path == "a/L_003.fits").unwrap().id;
    let page = app.edit(id, Some(&[third]), None, tick(false)).unwrap();
    assert_eq!((page.run.counts.selected, page.items.len(), page.items_total), (2, 0, 3));
    let options = ImportOptions { follow_up: ImportFollowUp { group: false, ..Default::default() }, ..page.run.options };
    let page = set_import_options(&app.ctx, &PathPolicy::AllowAll, Some(id), &options).unwrap().unwrap();
    assert_eq!(page.run.options, options);
    assert_eq!(get_import_options(&app.ctx).unwrap(), options);

    let started = app.start(id).unwrap();
    assert_eq!(started.status, ImportRunStatus::Copying);
    assert!(started.started_at.is_some());
    assert_eq!(app.end(), (id, ImportRunStatus::Done));
    assert_eq!([1, 2, 3].map(|n| app.copied(n)), [true, true, false]);
    let run = &list_imports(&app.ctx).unwrap()[0];
    let summary = run.summary.as_ref().unwrap();
    assert_eq!((run.status, run.counts.copied, summary.copied, summary.skipped_unticked), (ImportRunStatus::Done, 2, 2, 1));

    let told = app.progress();
    let steps: Vec<_> = told.iter().map(|p| p.step).filter(Option::is_some).collect();
    assert_eq!(steps.first(), Some(&Some(ImportScanStep::Listing)));
    assert!(steps.contains(&Some(ImportScanStep::Reading)));
    let first_copy = told.iter().position(|p| p.phase == ImportRunStatus::Copying).unwrap();
    assert!(told[..first_copy].iter().all(|p| p.phase == ImportRunStatus::Scanning && p.step.is_some()));
    assert!(told[first_copy..].iter().all(|p| p.phase != ImportRunStatus::Scanning && p.step.is_none()));
    assert!(matches!(app.start(id), Err(ApiError::Conflict(_))), "an ended run does not start again");
}

#[test]
fn one_import_at_a_time() {
    let app = App::new(2);
    let (reached, go) = app.hold(|p| p["phase"] == "scanning");
    let id = app.scan().id;
    reached.recv_timeout(Duration::from_secs(60)).unwrap();
    assert_eq!(app.listed(id).status, ImportRunStatus::Scanning);
    let refused = app.try_scan(&PathPolicy::AllowAll, &app.b.card, None);
    assert!(matches!(refused, Err(ApiError::Conflict(_))), "{refused:?}");
    go.send(()).unwrap();
    assert_eq!(app.end(), (id, ImportRunStatus::Ready), "the refused one took nothing away");

    let (reached, go) = app.hold(|p| p["phase"] == "copying");
    app.start(id).unwrap();
    reached.recv_timeout(Duration::from_secs(60)).unwrap();
    assert_eq!(app.listed(id).status, ImportRunStatus::Copying);
    for refused in [app.start(id), app.resume(id, true), app.try_scan(&PathPolicy::AllowAll, &app.b.card, None)] {
        assert!(matches!(refused, Err(ApiError::Conflict(_))), "{refused:?}");
    }
    assert!(matches!(app.edit(id, None, Some("x"), tick(true)), Err(ApiError::Conflict(_))));
    go.send(()).unwrap();
    assert_eq!(app.end(), (id, ImportRunStatus::Done));
}

// ---- cancel ----

#[test]
fn cancel_while_the_source_is_read() {
    let app = App::new(2);
    let (reached, go) = app.hold(|_| true);
    let id = app.scan().id;
    reached.recv_timeout(Duration::from_secs(60)).unwrap();
    app.cancel(id).unwrap();
    go.send(()).unwrap();
    assert_eq!(app.end(), (id, ImportRunStatus::Cancelled));
    assert_eq!(app.listed(id).status, ImportRunStatus::Cancelled);
    app.cancel(id).unwrap();
    assert!(matches!(app.cancel(id + 9), Err(ApiError::NotFound(_))));
}

/// The source was read to its end, `ready` is stored, and the cancel arrives before the worker is gone.
#[test]
fn a_cancel_is_not_lost_at_the_end_of_the_read() {
    let app = App::new(1);
    let id = app.ready();
    let held = active::claim_run(app.b.db.path(), id).unwrap();
    app.cancel(id).unwrap();
    assert_eq!(settle(&app.ctx, &held, id, None).unwrap(), ImportRunStatus::Cancelled);
    assert_eq!(app.listed(id).status, ImportRunStatus::Cancelled);
}

#[test]
fn cancel_before_the_start() {
    let app = App::new(1);
    let id = app.ready();
    app.cancel(id).unwrap();
    assert_eq!(app.end(), (id, ImportRunStatus::Cancelled));
    let run = app.listed(id);
    assert!(run.status == ImportRunStatus::Cancelled && run.started_at.is_none() && run.finished_at.is_some());
    assert!(matches!(app.start(id), Err(ApiError::Conflict(_))));

    // A read whose process went away: stored `scanning`, nobody on it.
    let id = app.ready();
    app.sql("UPDATE import_runs SET status = 'scanning'");
    assert_eq!(app.listed(id).status, ImportRunStatus::Interrupted);
    assert!(matches!(app.resume(id, false), Err(ApiError::Conflict(_))));
    app.cancel(id).unwrap();
    assert_eq!(app.end(), (id, ImportRunStatus::Cancelled));
}

#[test]
fn cancel_while_copying_keeps_what_was_copied() {
    let app = App::new(3);
    let id = app.ready();
    let (reached, go) = app.hold(|p| is_copying(p, 1));
    app.start(id).unwrap();
    reached.recv_timeout(Duration::from_secs(60)).unwrap();
    app.cancel(id).unwrap();
    go.send(()).unwrap();
    assert_eq!(app.end(), (id, ImportRunStatus::Cancelled));
    assert_eq!([1, 2, 3].map(|n| app.copied(n)), [true, false, false]);
    assert_eq!(app.listed(id).counts.copied, 1);
}

#[test]
fn cancel_a_run_that_stopped_part_way() {
    let app = App::new(3);
    let id = app.broken();
    app.cancel(id).unwrap();
    assert_eq!(app.end(), (id, ImportRunStatus::Cancelled));
    assert_eq!([1, 2, 3].map(|n| app.copied(n)), [true, false, false]);
    app.cancel(id).unwrap();

    let id = app.ready();
    app.start(id).unwrap();
    assert_eq!(app.end(), (id, ImportRunStatus::Done));
    assert!(matches!(app.cancel(id), Err(ApiError::Conflict(_))));
}

// ---- a worker that breaks ----

#[test]
fn a_panic_interrupts_the_run_and_is_told() {
    let app = App::new(3);
    let id = app.broken();
    let run = app.listed(id);
    assert_eq!(run.status, ImportRunStatus::Interrupted);
    assert!(run.error.as_deref().is_some_and(|e| e.contains("the worker broke")), "{:?}", run.error);
    app.resume(id, false).unwrap();
    assert_eq!(app.end(), (id, ImportRunStatus::Done));
    assert_eq!([1, 2, 3].map(|n| app.copied(n)), [true; 3]);
    assert_eq!(app.listed(id).error, None);
}

#[test]
fn a_panic_while_reading_leaves_nothing_to_resume() {
    let app = App::new(2);
    app.hook(|name, _| assert_ne!(name, PROGRESS_EVENT, "the reader broke"));
    let id = app.scan().id;
    assert_eq!(app.end(), (id, ImportRunStatus::Interrupted));
    let run = app.listed(id);
    assert!(run.status == ImportRunStatus::Interrupted && run.error.is_some() && run.started_at.is_none());
    assert!(matches!(app.resume(id, false), Err(ApiError::Conflict(_))));
    app.unhook();
    let next = app.ready();
    assert_eq!(list_imports(&app.ctx).unwrap().iter().map(|r| r.id).collect::<Vec<_>>(), [next]);
}

// ---- options ----

#[test]
fn options_are_kept_for_the_next_import() {
    let app = App::new(1);
    let all = &PathPolicy::AllowAll;
    assert_eq!(get_import_options(&app.ctx).unwrap(), ImportOptions::default());

    let mut options = app.b.options();
    options.time_zone = None;
    options.templates.light = "L/{target}".into();
    options.follow_up.analyze = false;
    assert!(set_import_options(&app.ctx, all, None, &options).unwrap().is_none());
    assert_eq!(get_import_options(&app.ctx).unwrap(), options);
    let refused = ImportOptions { templates: ImportTemplates { light: "{nonsense}".into(), ..Default::default() }, ..options.clone() };
    assert!(matches!(set_import_options(&app.ctx, all, None, &refused), Err(ApiError::Invalid(_))));
    assert_eq!(get_import_options(&app.ctx).unwrap(), options);

    // A new import starts with them; a library named with the source goes first.
    let run = app.try_scan(all, &app.b.card, None).unwrap();
    assert_eq!(run.options, options);
    app.end();
    let other = app.b.base().join("other");
    std::fs::create_dir(&other).unwrap();
    let run = app.try_scan(all, &app.b.card, Some(&other)).unwrap();
    assert_eq!(run.options, ImportOptions { library_path: Some(other.to_string_lossy().into_owned()), ..options.clone() });
    app.end();

    app.sql("UPDATE settings SET value = '{broken' WHERE key = 'import.options'");
    assert_eq!(get_import_options(&app.ctx).unwrap(), ImportOptions::default());
}

// ---- paths ----

/// A host that may only see `roots`.
fn only(roots: &[&Path]) -> PathPolicy {
    PathPolicy::AllowedRoots(roots.iter().map(|r| crate::test_support::canonical_path(r)).collect())
}

fn forbidden<T: std::fmt::Debug>(what: &str, answer: Result<T, ApiError>) {
    assert!(matches!(answer, Err(ApiError::Forbidden(_))), "{what}: {answer:?}");
}

#[test]
fn a_path_outside_the_allowed_roots_is_refused() {
    let app = App::new(1);
    let (card, library) = (&app.b.card, &app.b.library);
    let (no_library, no_card) = (only(&[card]), only(&[library]));
    let roundabout: PathBuf = card.join("..").join("library");
    let not_there: PathBuf = card.join("nothing").join("..").join("..").join("library");
    let offline = app.b.base().join("unplugged");

    forbidden("source", app.try_scan(&no_card, card, Some(library)));
    let told = app.try_scan(&no_card, card, None).unwrap_err().to_string();
    assert!(told.contains(&format!("{} is outside", card.display())), "names the path as given: {told}");
    forbidden("library", app.try_scan(&no_library, card, Some(library)));
    forbidden("library through ..", app.try_scan(&no_library, card, Some(&roundabout)));
    forbidden("library through a folder that is not there", app.try_scan(&no_library, card, Some(&not_there)));
    forbidden("a folder that is not there", app.try_scan(&no_library, card, Some(&offline)));
    for (what, options) in [
        ("saved library", app.b.options()),
        ("saved second copy", ImportOptions { second_copy_path: Some(library.to_string_lossy().into()), ..Default::default() }),
    ] {
        forbidden(what, set_import_options(&app.ctx, &no_library, None, &options));
    }
    assert_eq!(get_import_options(&app.ctx).unwrap(), ImportOptions::default());
    assert!(list_imports(&app.ctx).unwrap().is_empty());

    // Saved while it was allowed.
    set_import_options(&app.ctx, &PathPolicy::AllowAll, None, &app.b.options()).unwrap();
    forbidden("library from the options", app.try_scan(&no_library, card, None));

    let both = only(&[card, library]);
    let id = app.try_scan(&both, card, Some(library)).unwrap().id;
    assert_eq!(app.end(), (id, ImportRunStatus::Ready));
    let below_card = ImportOptions { library_path: Some(card.join("new").to_string_lossy().into()), ..Default::default() };
    set_import_options(&app.ctx, &both, Some(id), &below_card).unwrap();
}

/// The drive of a stored run's card or second folder is unplugged, its letter with it: the run can still be resumed.
#[cfg(windows)]
#[test]
fn a_folder_on_a_drive_that_is_gone_is_judged_as_written() {
    let mut free = ('D'..='Z').rev().map(|l| format!("{l}:\\")).filter(|d| !Path::new(d).exists());
    let (gone, other) = (free.next().unwrap(), free.next().unwrap());
    let policy = PathPolicy::AllowedRoots(vec![Path::new(&gone).join("Copies")]);
    check_path(&policy, &format!("{gone}Copies\\2026")).unwrap();
    for path in [format!("{gone}Private"), format!("{gone}Copies\\..\\Private"), format!("{other}Copies"), "Copies".into()] {
        forbidden(&path, check_path(&policy, &path));
    }
}

/// The second folder is saved with the run, checked wherever the run is used, and gets its copies by the commands; an
/// ended run gets the ones it lacks.
#[test]
fn the_second_folder_goes_through_all_commands() {
    let app = App::new(3);
    let (ctx, sent) = (&app.ctx, || app.sent.clone());
    let (card, library, second) = (&app.b.card, &app.b.library, &app.b.second);
    std::fs::create_dir(second).unwrap();
    let both = app.b.options();
    assert!(both.second_copy_path.is_some());
    let (allowed, no_second) = (only(&[card, library, second]), only(&[card, library]));

    forbidden("saved", set_import_options(ctx, &no_second, None, &both));
    set_import_options(ctx, &allowed, None, &both).unwrap();
    assert_eq!(get_import_options(ctx).unwrap(), both);
    forbidden("second folder from the options", app.try_scan(&no_second, card, Some(library)));
    let id = app.try_scan(&allowed, card, Some(library)).unwrap().id;
    assert_eq!(app.end(), (id, ImportRunStatus::Ready));
    let run = app.listed(id);
    assert_eq!((&run.second_copy_path, &run.options.second_copy_path), (&both.second_copy_path, &both.second_copy_path));
    forbidden("options", set_import_options(ctx, &no_second, Some(id), &both));
    forbidden("start", start_import(ctx, sent(), &no_second, id));

    // Cancelled at its second copies.
    let (seen, go) = app.hold(|p| p["place"] == "second" && p["current"] == 1);
    start_import(ctx, sent(), &allowed, id).unwrap();
    seen.recv_timeout(Duration::from_secs(60)).unwrap();
    app.cancel(id).unwrap();
    go.send(()).unwrap();
    assert_eq!(app.end(), (id, ImportRunStatus::Cancelled));
    app.unhook();
    let c = app.listed(id).counts;
    assert_eq!((c.copied, c.to_catalog, c.second_copied + c.second_to_copy), (3, 0, 3));
    assert!(c.second_to_copy > 0);

    assert!(matches!(app.resume(id, false), Err(ApiError::Conflict(_))), "ended, and nobody asked for more");
    forbidden("resume", resume_import(ctx, sent(), &no_second, id, true));
    assert_eq!(resume_import(ctx, sent(), &allowed, id, true).unwrap().status, ImportRunStatus::Copying);
    assert_eq!(app.end(), (id, ImportRunStatus::Done));
    assert!(app.listed(id).summary.unwrap().all_verified);
    for n in 1..=3 {
        let copy = below(second, &format!("Lights/M31/2026-12-12/Ha/L_{n:03}.fits"));
        assert!(app.copied(n) && std::fs::read(copy).unwrap() == light("M31", n));
    }
    assert!(matches!(app.resume(id, true), Err(ApiError::Conflict(_))), "nothing is missing");
}

/// The allowed roots changed after the run was made.
#[test]
fn a_stored_run_is_checked_again() {
    let app = App::new(2);
    let id = app.ready();
    let item = app.page(id).items[0].id;
    let (ctx, sent) = (&app.ctx, || app.sent.clone());
    for policy in [only(&[&app.b.card]), only(&[&app.b.library])] {
        forbidden("start", start_import(ctx, sent(), &policy, id));
        forbidden("edit", edit_import_items(ctx, &policy, id, Some(&[item]), None, &tick(false)));
        forbidden("options", set_import_options(ctx, &policy, Some(id), &app.b.options()));
    }
    let no_card = only(&[&app.b.library]);
    forbidden("preview", import_preview_path(ctx, &no_card, id, item));
    assert_eq!(app.listed(id).status, ImportRunStatus::Ready);
    app.cancel(id).unwrap();
    app.end();

    let id = app.broken();
    forbidden("resume", resume_import(ctx, sent(), &no_card, id, false));
    forbidden("give up", cancel_import(ctx, sent(), &no_card, id));
    assert_eq!(app.listed(id).status, ImportRunStatus::Interrupted);
    assert_eq!(active::running(app.b.db.path()), HashSet::new());
}

// ---- the plan page ----

#[test]
fn an_edit_names_frames_or_a_group() {
    let app = App::new(2);
    let id = app.ready();
    let group = app.page(id).groups[0].id.clone();
    assert!(matches!(app.edit(id, None, None, tick(false)), Err(ApiError::Invalid(_))));
    assert!(matches!(app.edit(id, Some(&[1]), Some(&group), tick(false)), Err(ApiError::Invalid(_))));
    assert_eq!(app.edit(id, None, Some(&group), tick(false)).unwrap().run.counts.selected, 0);
    assert!(matches!(app.edit(id + 9, None, Some(&group), tick(false)), Err(ApiError::NotFound(_))));
}

#[test]
fn failed_files_can_be_asked_for_alone() {
    let app = App::new(4);
    let id = app.ready();
    let failed = |group: Option<&str>, offset, limit| {
        let page = get_import_plan(&app.ctx, id, group, offset, limit, true).unwrap();
        (page.items.into_iter().map(|i| i.file_name).collect::<Vec<_>>(), page.items_total)
    };
    assert_eq!(failed(None, 0, 10), (vec![], 0));
    app.sql("UPDATE import_items SET copy_status = 'failed', error = 'x' WHERE file_name = 'L_002.fits'");
    app.sql("UPDATE import_items SET copy_status = 'placed', second_status = 'failed' WHERE file_name = 'L_004.fits'");
    app.sql("UPDATE import_items SET copy_status = 'placed', second_status = 'placed' WHERE file_name = 'L_003.fits'");
    assert_eq!(failed(None, 0, 10), (vec!["L_002.fits".into(), "L_004.fits".into()], 2));
    assert_eq!(failed(None, 1, 1), (vec!["L_004.fits".into()], 2));
    let group = app.page(id).groups[0].id.clone();
    assert_eq!(failed(Some(&group), 0, 10).1, 2);
    assert_eq!(app.page(id).items_total, 4);
}

#[test]
fn a_group_tells_what_is_known_and_what_a_tick_reaches() {
    let app = App::new(5);
    let id = app.ready();
    let group = &app.page(id).groups[0];
    assert_eq!((group.count, group.tickable_count, group.known_kinds.as_slice()), (5, 5, [ImportKnown::New].as_slice()));

    app.sql("UPDATE import_items SET known = 'app_output', selected = 0 WHERE file_name = 'L_001.fits'");
    app.sql("UPDATE import_items SET known = 'duplicate_in_source', selected = 0 WHERE file_name IN ('L_002.fits', 'L_003.fits')");
    app.sql("UPDATE import_items SET known = 'in_catalog', selected = 0 WHERE file_name = 'L_004.fits'");
    app.sql(r#"UPDATE import_items SET review_reasons = '["no_type","unreadable"]', selected = 0 WHERE file_name = 'L_005.fits'"#);
    let page = app.page(id);
    let of = |s: ImportSection| page.groups.iter().find(|g| g.section == s).unwrap();
    let known = of(ImportSection::Known);
    assert_eq!((known.count, known.tickable_count), (4, 3));
    assert_eq!(known.known_kinds, [ImportKnown::InCatalog, ImportKnown::DuplicateInSource, ImportKnown::AppOutput]);
    assert_eq!((of(ImportSection::Review).count, of(ImportSection::Review).tickable_count), (1, 0));
    // The promise: after "tick all" the group is as full as it says it can get.
    let after = app.edit(id, None, Some(&known.id), tick(true)).unwrap();
    assert_eq!(after.groups.iter().find(|g| g.id == known.id).unwrap().selected_count, 3);
}

// ---- progress ----

#[test]
fn a_read_tells_ten_times_a_second_and_only_counts_up() {
    let sent = Recorder::default();
    let meter = ScanMeter { run_id: 3, emitter: &sent, told: Mutex::default() };
    let tell = |phase, current, total| meter.tell(SourceProgress { phase, current, total, file: "a/L.fits" });
    let began = Instant::now();
    for n in 1..=5000 {
        tell(SourcePhase::Listing, n, 0);
    }
    let next = std::sync::atomic::AtomicUsize::new(1);
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| loop {
                let n = next.fetch_add(1, Ordering::SeqCst);
                if n > 5000 {
                    break;
                }
                tell(SourcePhase::Reading, n, 5000);
            });
        }
    });
    tell(SourcePhase::Comparing, 1, 7);
    let told: Vec<ImportProgressEvent> =
        sent.events().iter().map(|(_, p)| serde_json::from_value(p.clone()).unwrap()).collect();
    let most = 4 + began.elapsed().as_millis() / PROGRESS_EVERY.as_millis();
    assert!(told.len() as u128 <= most, "{} events", told.len());
    assert!(told.windows(2).all(|w| w[0].step != w[1].step || w[0].current < w[1].current), "{told:?}");
    let last_read = told.iter().rfind(|p| p.step == Some(ImportScanStep::Reading)).unwrap();
    assert_eq!((last_read.current, last_read.total), (5000, 5000));
    assert_eq!(told.last().unwrap().step, Some(ImportScanStep::Comparing));
    assert!(told.iter().all(|p| p.run_id == 3 && p.phase == ImportRunStatus::Scanning));
}

// ---- the preview ----

#[test]
fn a_preview_is_of_a_file_of_the_run() {
    let app = App::new(2);
    app.b.change_card(|card| put(card, "a/big.fits", &vec![0u8; MAX_PREVIEW_BYTES as usize + 1]));
    let id = app.ready();
    let items = app.page(id).items;
    let of = |name: &str| items.iter().find(|i| i.file_name == name).unwrap();
    let ask = |run, item| import_preview_path(&app.ctx, &PathPolicy::AllowAll, run, item);
    assert_eq!(ask(id, of("L_001.fits").id).unwrap(), of("L_001.fits").source_path);
    assert!(matches!(ask(id, of("big.fits").id), Err(ApiError::Invalid(_))));
    assert!(matches!(ask(id + 1, of("L_001.fits").id), Err(ApiError::NotFound(_))), "a frame of another run");
    assert!(matches!(ask(id, 9999), Err(ApiError::NotFound(_))));

    app.b.change_card(|card| std::fs::remove_file(card.join("a/L_001.fits")).unwrap());
    let gone = ask(id, of("L_001.fits").id).unwrap_err();
    assert!(matches!(&gone, ApiError::NotFound(m) if m.contains("a/L_001.fits")), "{gone}");
}
