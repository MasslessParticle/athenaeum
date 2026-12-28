//! The import commands (`docs/design/2026-12-21-import.md`, "Commands"): one function each, over `crate::import`.
//!
//! A source read and an import run on a thread of their own, never in `spawn_blocking`: a quitting host waits for
//! those. The worker is told nothing at quit. What it had written is safe, and the run reads as `interrupted` next time.

use crate::api::content_index::autostart_after_user_scan;
use crate::api::{db, ApiError, PathPolicy};
use crate::events::{emit_event, ProgressEmitter};
use crate::import::active::{self, ActiveImport};
use crate::import::models::*;
use crate::import::plan::{self, EditTarget};
use crate::import::source::{SourcePhase, SourceProgress};
use crate::import::{db as import_db, run};
use crate::services::ServiceContext;
use crate::settings::keys::IMPORT_OPTIONS;
use rusqlite::Connection;
use std::collections::HashSet;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Component, Path};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PROGRESS_EVENT: &str = "import-progress";
const COMPLETE_EVENT: &str = "import-complete";
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

/// Held by the host around [`import_preview_path`]'s render, before its image permit: a preview reads a whole frame from
/// a card into memory, and two at once take longer than one after the other.
pub static PREVIEW_GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The largest file a preview is made of: the render holds the whole image in memory.
const MAX_PREVIEW_BYTES: u64 = if cfg!(test) { 1024 * 1024 } else { 1024 * 1024 * 1024 };

// ---- paths ----

/// `path` with every link resolved lies inside the allowed roots. A path that is not there (an unplugged drive) is
/// judged by the part that is; one of which nothing is there (a drive letter without a drive) has no links to resolve
/// and is judged as it is written.
fn check_path(policy: &PathPolicy, path: &str) -> Result<(), ApiError> {
    if matches!(policy, PathPolicy::AllowAll) || path.trim().is_empty() {
        return Ok(());
    }
    let path = Path::new(path);
    let goes_up = |p: &Path| p.components().any(|c| c == Component::ParentDir);
    let there = path.ancestors().find_map(|a| Some((a.canonicalize().ok()?, path.strip_prefix(a).ok()?)));
    let real = match there {
        Some((real, rest)) => (!goes_up(rest)).then(|| real.join(rest)),
        None => (path.is_absolute() && !goes_up(path)).then(|| path.to_path_buf()),
    };
    if real.is_some_and(|real| policy.check(&real).is_ok()) {
        return Ok(());
    }
    // The path as it was given, not the resolved one.
    Err(ApiError::Forbidden(format!("{} is outside the folders this server may use", path.display())))
}

fn check_options(policy: &PathPolicy, options: &ImportOptions) -> Result<(), ApiError> {
    [&options.library_path, &options.second_copy_path].into_iter().flatten().try_for_each(|p| check_path(policy, p))
}

/// The folders of a stored run again: the allowed roots may be others than when it was made.
fn check_run(conn: &Connection, policy: &PathPolicy, run_id: i64) -> Result<(), ApiError> {
    let run = find_run(conn, run_id, &HashSet::new())?;
    check_path(policy, &run.source_path)?;
    check_options(policy, &run.options)
}

// ---- reading ----

fn find_run(conn: &Connection, run_id: i64, running: &HashSet<i64>) -> Result<ImportRun, ApiError> {
    import_db::get_run(conn, run_id, running)?.ok_or_else(|| no_such_import(run_id))
}

fn no_such_import(run_id: i64) -> ApiError {
    ApiError::NotFound(format!("Import {run_id} no longer exists"))
}

/// Read runs together with the set of running ones. A worker that starts or ends between the two reads would make its
/// run look interrupted, so they are read again until the set stood still.
fn steady<T>(db_path: &Path, read: impl Fn(&HashSet<i64>) -> Result<T, ApiError>) -> Result<T, ApiError> {
    let mut running = active::running(db_path);
    loop {
        let out = read(&running)?;
        let now = active::running(db_path);
        if now == running {
            return Ok(out);
        }
        running = now;
    }
}

/// Every import, newest first.
pub fn list_imports(ctx: &ServiceContext) -> Result<Vec<ImportRun>, ApiError> {
    let db = db(ctx)?;
    let conn = db.conn();
    steady(db.path(), |running| Ok(import_db::list_runs(&conn, running)?))
}

/// The plan of a run with one page of its frames: of a group or of the whole run, all or the failed ones.
pub fn get_import_plan(
    ctx: &ServiceContext,
    run_id: i64,
    group_id: Option<&str>,
    offset: i64,
    limit: i64,
    failed_only: bool,
) -> Result<ImportPlanPage, ApiError> {
    let db = db(ctx)?;
    let conn = db.conn();
    steady(db.path(), |running| plan::page(&conn, run_id, group_id, failed_only, offset, limit, running))
}

fn overview(ctx: &ServiceContext, run_id: i64) -> Result<ImportPlanPage, ApiError> {
    get_import_plan(ctx, run_id, None, 0, 0, false)
}

// ---- options and edits ----

/// The options the next import starts with: the last saved ones, else the defaults.
pub fn get_import_options(ctx: &ServiceContext) -> Result<ImportOptions, ApiError> {
    saved_options(&*db(ctx)?.conn())
}

/// Only a convenience, so a stored text that does not decode never stands in the way of an import.
fn saved_options(conn: &Connection) -> Result<ImportOptions, ApiError> {
    let Some(json) = crate::db::get_setting(conn, IMPORT_OPTIONS)? else {
        return Ok(ImportOptions::default());
    };
    Ok(serde_json::from_str(&json).unwrap_or_else(|e| {
        tracing::error!(key = IMPORT_OPTIONS, error = %e, "saved import options do not decode, using the defaults");
        ImportOptions::default()
    }))
}

/// Save the options for the next import and, with `run_id`, change those of a run that has not started.
pub fn set_import_options(
    ctx: &ServiceContext,
    policy: &PathPolicy,
    run_id: Option<i64>,
    options: &ImportOptions,
) -> Result<Option<ImportPlanPage>, ApiError> {
    check_options(policy, options)?;
    let options = plan::checked_options(options)?;
    let json = serde_json::to_string(&options).map_err(|e| ApiError::Internal(e.to_string()))?;
    {
        let conn = db(ctx)?.conn();
        if let Some(run_id) = run_id {
            // Planning reads the source again, to compare it with what is in the library.
            check_path(policy, &find_run(&conn, run_id, &HashSet::new())?.source_path)?;
            plan::set_options(&conn, run_id, &options)?;
        }
        crate::db::set_setting(&conn, IMPORT_OPTIONS, &json)?;
    }
    run_id.map(|run_id| overview(ctx, run_id)).transpose()
}

/// Tick, untick or correct frames: those of `item_ids`, or a whole group.
pub fn edit_import_items(
    ctx: &ServiceContext,
    policy: &PathPolicy,
    run_id: i64,
    item_ids: Option<&[i64]>,
    group_id: Option<&str>,
    edit: &ImportEdit,
) -> Result<ImportPlanPage, ApiError> {
    let target = match (item_ids, group_id) {
        (Some(ids), None) => EditTarget::Items(ids),
        (None, Some(id)) => EditTarget::Group(id),
        _ => return Err(ApiError::Invalid("Name either the frames or the group to change".into())),
    };
    {
        let conn = db(ctx)?.conn();
        check_run(&conn, policy, run_id)?;
        plan::edit_items(&conn, run_id, target, edit)?;
    }
    overview(ctx, run_id)
}

// ---- running ----

/// Make a run for a source folder and start reading it. Without `library_path` the saved library folder is used.
pub fn scan_import_source(
    ctx: &Arc<ServiceContext>,
    emitter: Arc<dyn ProgressEmitter>,
    policy: &PathPolicy,
    source_path: &str,
    library_path: Option<&str>,
) -> Result<ImportRun, ApiError> {
    check_path(policy, source_path)?;
    let db = db(ctx)?;
    let conn = db.conn();
    let mut options = saved_options(&conn)?;
    if let Some(library) = library_path.filter(|p| !p.trim().is_empty()) {
        options.library_path = Some(library.to_string());
    }
    check_options(policy, &options)?;
    let active = active::claim(db.path())?;
    let run_id = plan::create_run(&conn, Path::new(source_path), &options, &active::running(db.path()))?;
    active.set_run(run_id);
    let run = find_run(&conn, run_id, &HashSet::from([run_id]))?;
    drop(conn);
    spawn_worker(ctx, emitter, active, run_id, read_source, None)?;
    Ok(run)
}

/// Start copying a reviewed run.
pub fn start_import(
    ctx: &Arc<ServiceContext>,
    emitter: Arc<dyn ProgressEmitter>,
    policy: &PathPolicy,
    run_id: i64,
) -> Result<ImportRun, ApiError> {
    copy_on(ctx, emitter, policy, run_id, false, |conn| run::start(conn, run_id))
}

/// Go on with a run that stopped part-way; with `retry_failed` the failed files get another chance, in an ended run too.
pub fn resume_import(
    ctx: &Arc<ServiceContext>,
    emitter: Arc<dyn ProgressEmitter>,
    policy: &PathPolicy,
    run_id: i64,
    retry_failed: bool,
) -> Result<ImportRun, ApiError> {
    copy_on(ctx, emitter, policy, run_id, false, |conn| run::resume(conn, run_id, retry_failed))
}

/// Stop a run, or give up one that nobody works on. What was copied stays, and is still cataloged: a run that had
/// started therefore ends a little later, with `import-complete`.
pub fn cancel_import(
    ctx: &Arc<ServiceContext>,
    emitter: Arc<dyn ProgressEmitter>,
    policy: &PathPolicy,
    run_id: i64,
) -> Result<(), ApiError> {
    use ImportRunStatus::*;
    let db = db(ctx)?;
    if active::cancel(db.path(), run_id) {
        tracing::info!(run_id, "import cancel requested");
        return Ok(());
    }
    let conn = db.conn();
    if import_db::cancel_unstarted(&conn, run_id)? {
        tracing::info!(run_id, "import cancelled before it started");
        emit_event(&*emitter, COMPLETE_EVENT, &ImportCompleteEvent { run_id, status: Cancelled });
        return Ok(());
    }
    match import_db::stored_status(&conn, run_id)? {
        None => Err(no_such_import(run_id)),
        Some(Cancelled) => Ok(()),
        Some(Done | Failed) => Err(ApiError::Conflict("This import has already ended".into())),
        Some(_) => {
            drop(conn);
            copy_on(ctx, emitter, policy, run_id, true, |conn| run::abandon(conn, run_id)).map(|_| ())
        }
    }
}

/// Claim a run, let `enter` take it to `copying` and put a worker on it. The answer is read before the worker starts, so
/// it never tells of an end whose event is still to come.
fn copy_on(
    ctx: &Arc<ServiceContext>,
    emitter: Arc<dyn ProgressEmitter>,
    policy: &PathPolicy,
    run_id: i64,
    cancelled: bool,
    enter: impl FnOnce(&Connection) -> Result<(), ApiError>,
) -> Result<ImportRun, ApiError> {
    let db = db(ctx)?;
    let conn = db.conn();
    check_run(&conn, policy, run_id)?;
    let active = active::claim_run(db.path(), run_id)?;
    enter(&conn)?;
    if cancelled {
        active.cancel_flag().store(true, Ordering::SeqCst);
    }
    let run = find_run(&conn, run_id, &HashSet::from([run_id]))?;
    drop(conn);
    // New files in the catalog, as after a scan the user started.
    spawn_worker(ctx, emitter, active, run_id, copy_and_catalog, Some(autostart_after_user_scan))?;
    Ok(run)
}

// ---- the worker ----

type Work = fn(&ServiceContext, &ActiveImport, i64, &dyn ProgressEmitter) -> Result<(), ApiError>;
/// What follows an import whose end has been told.
type After = fn(&ServiceContext, Arc<dyn ProgressEmitter>);

fn read_source(ctx: &ServiceContext, active: &ActiveImport, run_id: i64, emitter: &dyn ProgressEmitter) -> Result<(), ApiError> {
    let conn = db(ctx)?.conn();
    let meter = ScanMeter { run_id, emitter, told: Mutex::default() };
    plan::scan(&conn, run_id, active.cancel_flag(), &|p| meter.tell(p)).map(|_| ())
}

fn copy_and_catalog(ctx: &ServiceContext, active: &ActiveImport, run_id: i64, emitter: &dyn ProgressEmitter) -> Result<(), ApiError> {
    run::run_to_end(ctx, active, run_id, emitter).map(|_| ())
}

fn spawn_worker(
    ctx: &Arc<ServiceContext>,
    emitter: Arc<dyn ProgressEmitter>,
    active: ActiveImport,
    run_id: i64,
    work: Work,
    after: Option<After>,
) -> Result<(), ApiError> {
    let worker_ctx = Arc::clone(ctx);
    let spawned = std::thread::Builder::new().name(format!("import-{run_id}")).spawn(move || {
        let ctx = &*worker_ctx;
        let broke = match catch_unwind(AssertUnwindSafe(|| work(ctx, &active, run_id, &*emitter))) {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(e.to_string()),
            Err(panic) => Some(format!("Athenaeum hit an internal error: {}", panic_text(&*panic))),
        };
        if let Some(error) = &broke {
            tracing::error!(run_id, error = %error, "import worker broke off");
        }
        let status = settle(ctx, &active, run_id, broke.as_deref()).unwrap_or_else(|e| {
            tracing::error!(run_id, error = %e, "the end of an import could not be read");
            ImportRunStatus::Interrupted
        });
        // Whoever hears of the end may start the next import at once.
        drop(active);
        emit_event(&*emitter, COMPLETE_EVENT, &ImportCompleteEvent { run_id, status });
        if let Some(after) = after {
            after(ctx, emitter);
        }
    });
    // The claim went with the closure: the run reads as interrupted.
    spawned.map(|_| ()).map_err(|e| {
        tracing::error!(run_id, error = %e, "import worker could not be started");
        ApiError::Internal(format!("The import could not be started: {e}"))
    })
}

/// What a worker leaves behind: the reason when it broke off, and the status everyone reads from now on.
fn settle(ctx: &ServiceContext, active: &ActiveImport, run_id: i64, broke: Option<&str>) -> Result<ImportRunStatus, ApiError> {
    let conn = db(ctx)?.try_conn().map_err(|e| ApiError::Internal(e.to_string()))?;
    if let Some(error) = broke {
        import_db::break_off(&conn, run_id, error)?;
    }
    let stored = import_db::stored_status(&conn, run_id)?.ok_or_else(|| no_such_import(run_id))?;
    // A cancel that came when the source had just been read to its end.
    if stored == ImportRunStatus::Ready
        && active.cancel_flag().load(Ordering::SeqCst)
        && import_db::cancel_unstarted(&conn, run_id)?
    {
        return Ok(ImportRunStatus::Cancelled);
    }
    Ok(if stored.is_active() { ImportRunStatus::Interrupted } else { stored })
}

fn panic_text(panic: &(dyn std::any::Any + Send)) -> &str {
    panic.downcast_ref::<&str>().copied().or_else(|| panic.downcast_ref::<String>().map(String::as_str)).unwrap_or("unknown")
}

/// Turns the per-file calls of a source read, which come from many threads, into about ten events a second that only
/// ever count up.
struct ScanMeter<'a> {
    run_id: i64,
    emitter: &'a dyn ProgressEmitter,
    told: Mutex<Told>,
}

#[derive(Default)]
struct Told {
    step: Option<ImportScanStep>,
    current: usize,
    at: Option<Instant>,
}

impl ScanMeter<'_> {
    fn tell(&self, p: SourceProgress<'_>) {
        let step = match p.phase {
            SourcePhase::Listing => ImportScanStep::Listing,
            SourcePhase::Reading => ImportScanStep::Reading,
            SourcePhase::Comparing => ImportScanStep::Comparing,
        };
        let mut told = self.told.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let new_step = told.step != Some(step);
        if !new_step && p.current <= told.current {
            return;
        }
        told.step = Some(step);
        told.current = p.current;
        let last = p.total > 0 && p.current == p.total;
        if !new_step && !last && told.at.is_some_and(|at| at.elapsed() < PROGRESS_EVERY) {
            return;
        }
        told.at = Some(Instant::now());
        // Sent under the lock, or two threads could swap their events.
        emit_event(self.emitter, PROGRESS_EVENT, &ImportProgressEvent {
            run_id: self.run_id,
            phase: ImportRunStatus::Scanning,
            step: Some(step),
            place: None,
            current: p.current as i64,
            total: p.total as i64,
            bytes_done: 0,
            bytes_total: 0,
            current_file: Some(p.file.to_string()),
        });
    }
}

// ---- the preview ----

/// The source file of a run's frame, for the host to render like any frame (`rustafits_processor`), holding
/// [`PREVIEW_GATE`]. Only files a run lists can be asked for.
pub fn import_preview_path(ctx: &ServiceContext, policy: &PathPolicy, run_id: i64, item_id: i64) -> Result<String, ApiError> {
    let item = import_db::get_item(&*db(ctx)?.conn(), run_id, item_id)?
        .ok_or_else(|| ApiError::NotFound("This frame is not part of this import".into()))?;
    check_path(policy, &item.source_path)?;
    let meta = std::fs::metadata(&item.source_path)
        .map_err(|e| ApiError::NotFound(format!("{} cannot be opened in the source folder: {e}", item.rel_path)))?;
    if !meta.is_file() {
        return Err(ApiError::NotFound(format!("{} is no longer a file", item.rel_path)));
    }
    if meta.len() > MAX_PREVIEW_BYTES {
        return Err(ApiError::Invalid(format!("{} is too large for a preview", item.rel_path)));
    }
    Ok(item.source_path)
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod tests;
