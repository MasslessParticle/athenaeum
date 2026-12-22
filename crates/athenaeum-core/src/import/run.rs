//! A run from its start to its end: the copy phase, then the catalog ([`super::catalog`]) and the follow-up
//! ([`super::follow_up`]).
//!
//! The copy phase takes every ticked file, one after the other, until all are done or something stops it. One file at a
//! time, reading and writing overlapped: a card or a hard disk that has to serve two files at once spends the time on
//! finding them.

use super::copy::{self, CopyError, Job, Root, Side};
use super::models::*;
use super::template::fold;
use super::active::ActiveImport;
use super::{catalog, db, device, follow_up, plan};
use crate::api::ApiError;
use crate::events::{emit_event, ProgressEmitter};
use crate::models::ImageType;
use crate::services::ServiceContext;
use anyhow::{Context, Result};
use rusqlite::Connection;
use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// At most about ten a second.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

/// The largest file FAT32 holds. Windows calls the drive full when a file grows past it.
const FAT32_LIMIT: i64 = u32::MAX as i64;

pub type OnCopyProgress<'a> = &'a mut dyn FnMut(ImportProgressEvent);

/// Take a reviewed run to `copying`, or refuse with the reasons. The caller has registered the run in
/// [`super::active`] and then calls [`run_to_end`], usually on a thread of its own.
pub fn start(conn: &Connection, run_id: i64) -> Result<(), ApiError> {
    plan::begin_copy(conn, run_id)
}

/// Take a run that stopped part-way back to `copying`; [`run_to_end`] then goes on where it ended. `retry_failed` gives the
/// failed files another chance, in a finished run too.
pub fn resume(conn: &Connection, run_id: i64, retry_failed: bool) -> Result<(), ApiError> {
    plan::resume_copy(conn, run_id, retry_failed)
}

/// End a run that stopped part-way and is not to go on: called with the cancel flag set, [`run_to_end`] cleans up
/// after it without copying anything more, and catalogs what was placed.
pub fn abandon(conn: &Connection, run_id: i64) -> Result<(), ApiError> {
    use ImportRunStatus::*;
    if !db::begin_copying(conn, run_id, &[Interrupted, Copying, Cataloging, FollowingUp])? {
        return Err(ApiError::Conflict("This import is not one that stopped part-way".into()));
    }
    Ok(())
}

/// How the copy phase ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CopyEnd {
    /// Every ticked file is placed or failed.
    Finished,
    Cancelled,
    /// Why nothing more can be copied now.
    Interrupted(String),
}

/// Work on a run that [`start`], [`resume`] or [`abandon`] put into `copying`, to its end: copy, catalog, follow-up.
/// Emits `import-progress`; the caller emits `import-complete` after this returned and `active` is dropped.
///
/// An `Err` is a run that broke off; it is stored as `interrupted` and can be resumed. What went wrong and stopped
/// nothing is in the summary. Holds no pooled connection while it calls anything that takes one.
pub fn run_to_end(
    ctx: &ServiceContext,
    active: &ActiveImport,
    run_id: i64,
    emitter: &dyn ProgressEmitter,
) -> Result<ImportRunStatus, ApiError> {
    let database = crate::api::db(ctx)?;
    refuse_unstarted(&database.conn(), run_id)?;
    work(ctx, active, run_id, emitter).map_err(|e| broke_off(&database.conn(), run_id, e))
}

fn work(
    ctx: &ServiceContext,
    active: &ActiveImport,
    run_id: i64,
    emitter: &dyn ProgressEmitter,
) -> Result<ImportRunStatus> {
    let database = crate::api::db(ctx)?;
    let cancel = active.cancel_flag();
    let run = db::get_run(&database.conn(), run_id, &HashSet::from([run_id]))?.context("the import no longer exists")?;

    // Held from before the first copy, so that no scan catalogs half an import.
    let held = if cancel.load(Ordering::SeqCst) {
        None
    } else {
        match catalog::cover(ctx, &run)? {
            Ok(root) => {
                let steps = Steps::new(emitter, &run, ImportRunStatus::Copying, 0);
                catalog::hold(ctx, &root, active, || steps.tell(run.counts.copied, run.counts.selected, catalog::WAITING))
            }
            Err(why) => {
                return finish(&database.conn(), run_id, CopyEnd::Interrupted(why), &ImportSummary::default());
            }
        }
    };
    let (mut end, summary) = {
        let conn = database.conn();
        let end = copy_phase(&conn, run_id, cancel, &mut |p| send(emitter, &p))?;
        (end, db::store_copy_summary(&conn, run_id)?)
    };
    if matches!(end, CopyEnd::Interrupted(_)) || summary.copied == 0 {
        return finish(&database.conn(), run_id, end, &summary);
    }
    // This cancel has done its work, also where nothing was left to copy. One that comes from here on is about the wait
    // for a scan and the follow-up.
    let cancelled = cancel.swap(false, Ordering::SeqCst);

    let steps = Steps::new(emitter, &run, ImportRunStatus::Cataloging, summary.bytes);
    let mut remarks = match catalog::catalog(ctx, &run, held, active, &steps)? {
        Ok(errors) => errors,
        Err(why) if cancelled || cancel.load(Ordering::SeqCst) => {
            end = CopyEnd::Cancelled;
            vec![format!("Copied files are not in the catalog yet; a scan of the library adds them. {why}")]
        }
        Err(why) => return finish(&database.conn(), run_id, CopyEnd::Interrupted(why), &summary),
    };
    remarks.extend(catalog_remarks(&database.conn(), run_id)?);
    // What a scan the user starts does at its end.
    #[cfg(all(feature = "render", feature = "solver"))]
    crate::api::collab_autopublish::request_auto_publish(None);

    db::set_phase(&database.conn(), run_id, ImportRunStatus::FollowingUp)?;
    let steps = Steps::new(emitter, &run, ImportRunStatus::FollowingUp, summary.bytes);
    remarks.extend(follow_up::follow_up(ctx, &run, cancel, cancelled, &steps)?);

    let conn = database.conn();
    let uncalibrated =
        if run.options.follow_up.match_calibration { db::lights_without_calibration(&conn, run_id)? } else { Vec::new() };
    db::end_follow_up(&conn, run_id, uncalibrated, remarks)?;
    finish(&conn, run_id, end, &summary)
}

/// The copy phase alone, and the run ends with it: what the tests of the copy look at.
#[cfg(test)]
pub fn run(
    conn: &Connection,
    run_id: i64,
    cancel: &AtomicBool,
    progress: OnCopyProgress<'_>,
) -> Result<ImportRunStatus, ApiError> {
    refuse_unstarted(conn, run_id)?;
    copy_phase(conn, run_id, cancel, progress)
        .and_then(|end| finish(conn, run_id, end, &db::store_copy_summary(conn, run_id)?))
        .map_err(|e| broke_off(conn, run_id, e))
}

fn refuse_unstarted(conn: &Connection, run_id: i64) -> Result<(), ApiError> {
    if db::stored_status(conn, run_id)? != Some(ImportRunStatus::Copying) {
        return Err(ApiError::Conflict("This import has not been started".into()));
    }
    Ok(())
}

fn broke_off(conn: &Connection, run_id: i64, e: anyhow::Error) -> ApiError {
    let error = format!("{e:#}");
    tracing::error!(run_id, error = %error, "import broke off");
    if let Err(e) = db::end_run(conn, run_id, ImportRunStatus::Interrupted, Some(&error)) {
        tracing::error!(run_id, error = %format!("{e:#}"), "interrupted import could not be recorded");
    }
    e.into()
}

fn finish(conn: &Connection, run_id: i64, end: CopyEnd, summary: &ImportSummary) -> Result<ImportRunStatus> {
    let (status, error) = match end {
        CopyEnd::Interrupted(why) => (ImportRunStatus::Interrupted, Some(why)),
        CopyEnd::Cancelled => (ImportRunStatus::Cancelled, None),
        CopyEnd::Finished if summary.copied == 0 && summary.failed > 0 => {
            (ImportRunStatus::Failed, Some("None of the files could be copied.".to_string()))
        }
        CopyEnd::Finished => (ImportRunStatus::Done, None),
    };
    db::end_run(conn, run_id, status, error.as_deref())?;
    tracing::info!(
        run_id,
        status = status.as_str(),
        copied = summary.copied,
        adopted = summary.adopted,
        failed = summary.failed,
        error = error.as_deref().unwrap_or(""),
        "import ended"
    );
    Ok(status)
}

/// The remarks stored with the items, one line per reason.
fn catalog_remarks(conn: &Connection, run_id: i64) -> Result<Vec<String>> {
    const NAMED: usize = 3;
    let mut reasons: Vec<(String, bool, Vec<String>)> = Vec::new();
    for (name, why, cataloged) in db::catalog_remarks(conn, run_id)? {
        match reasons.iter_mut().find(|(w, c, _)| (w.as_str(), *c) == (why.as_str(), cataloged)) {
            Some((_, _, names)) => names.push(name),
            None => reasons.push((why, cataloged, vec![name])),
        }
    }
    let line = |(why, cataloged, names): (String, bool, Vec<String>)| {
        let more = names.len().saturating_sub(NAMED);
        let mut listed = names[..names.len().min(NAMED)].join(", ");
        if more > 0 {
            listed.push_str(&format!(" and {more} more"));
        }
        let what = if cataloged { "In the catalog, with a problem" } else { "Copied and verified, but not in the catalog" };
        format!("{what}: {listed} ({why})")
    };
    Ok(reasons.into_iter().map(line).collect())
}

/// The one place that makes the event.
fn send(emitter: &dyn ProgressEmitter, progress: &ImportProgressEvent) {
    emit_event(emitter, "import-progress", progress);
}

/// Progress of the phases after the copy. `current` and `total` count the step under way, `current_file` names it.
pub(super) struct Steps<'a> {
    emitter: &'a dyn ProgressEmitter,
    run_id: i64,
    phase: ImportRunStatus,
    bytes_done: i64,
    bytes_total: i64,
    last: Mutex<Option<Instant>>,
}

impl<'a> Steps<'a> {
    pub(super) fn new(emitter: &'a dyn ProgressEmitter, run: &ImportRun, phase: ImportRunStatus, bytes: i64) -> Self {
        Self { emitter, run_id: run.id, phase, bytes_done: bytes, bytes_total: bytes, last: Mutex::new(None) }
    }

    #[cfg(all(feature = "render", feature = "solver"))]
    pub(super) fn emitter(&self) -> &'a dyn ProgressEmitter {
        self.emitter
    }

    /// A new step is always told.
    pub(super) fn tell(&self, current: i64, total: i64, what: &str) {
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        let progress = ImportProgressEvent {
            run_id: self.run_id,
            phase: self.phase,
            step: None,
            current,
            total,
            bytes_done: self.bytes_done,
            bytes_total: self.bytes_total,
            current_file: (!what.is_empty()).then(|| what.to_string()),
        };
        send(self.emitter, &progress);
    }

    /// An emitter for a job of the app: its `progress` events become this run's, its `complete` event is dropped (the
    /// window raises a notification for it, and an import is one job), anything else passes.
    pub(super) fn relay(&self, progress: &'static str, complete: &'static str, prefix: &str) -> Relay<'_> {
        Relay { steps: self, progress, complete, prefix: prefix.to_string(), passes: &[], total: 0, reached: Mutex::new(0) }
    }
}

pub(super) struct Relay<'a> {
    steps: &'a Steps<'a>,
    progress: &'static str,
    complete: &'static str,
    prefix: String,
    /// The event's `phase` values that go over the same `total` things, each from its first to its last.
    passes: &'static [&'static str],
    total: i64,
    /// The highest count told. Held while telling: a job may count on several threads.
    reached: Mutex<i64>,
}

impl Relay<'_> {
    /// Every pass is an equal share of one count to `total`. A phase that is not one of them leaves the count alone.
    pub(super) fn in_passes(self, passes: &'static [&'static str], total: i64) -> Self {
        Self { passes, total, ..self }
    }

    fn count(&self, payload: &serde_json::Value) -> (i64, i64) {
        let of = |key: &str| payload[key].as_i64().unwrap_or(0);
        let (current, total) = (of("current"), of("total"));
        if self.passes.is_empty() {
            return (current, total);
        }
        let pass = self.passes.iter().position(|p| payload["phase"] == *p);
        let done = pass.filter(|_| total > 0).map_or(0, |pass| {
            self.total * (pass as i64 * total + current.min(total)) / (self.passes.len() as i64 * total)
        });
        (done, self.total)
    }
}

impl ProgressEmitter for Relay<'_> {
    fn emit_json(&self, event_name: &str, payload: serde_json::Value) {
        if event_name == self.progress {
            let now = |key: &str| payload[key].as_i64().unwrap_or(0);
            let due = {
                let last = self.steps.last.lock().unwrap_or_else(|e| e.into_inner());
                last.is_none_or(|at| at.elapsed() >= PROGRESS_EVERY)
            };
            if due || (now("total") > 0 && now("current") == now("total")) {
                let file = payload["current_file"].as_str().unwrap_or("");
                let name = file.rsplit(['/', '\\']).next().unwrap_or(file);
                let mut reached = self.reached.lock().unwrap_or_else(|e| e.into_inner());
                let (count, total) = self.count(&payload);
                *reached = count.max(*reached);
                self.steps.tell(*reached, total, &format!("{}{name}", self.prefix));
            }
        } else if event_name != self.complete {
            self.steps.emitter.emit_json(event_name, payload);
        }
    }
}

fn copy_phase(conn: &Connection, run_id: i64, cancel: &AtomicBool, progress: OnCopyProgress<'_>) -> Result<CopyEnd> {
    let run = db::get_run(conn, run_id, &HashSet::from([run_id]))?.context("the import no longer exists")?;
    let library = run.options.library_path.as_deref().context("the import has no library folder")?;
    let mut items: Vec<ImportItem> =
        db::load_items(conn, run_id)?.into_iter().filter(|i| i.selected && i.can_be_ticked()).collect();
    // A run that is cancelled ends, whatever cannot be reached any more.
    let stopped = |why: String| {
        Ok(if cancel.load(Ordering::SeqCst) { CopyEnd::Cancelled } else { CopyEnd::Interrupted(why) })
    };
    let library = Root::at(Path::new(library));
    if let Err(e) = library.check() {
        return stopped(gone("library", &library.path, &e.to_string()));
    }
    if let Some(why) = tidy_up(conn, run_id, &library, &mut items)? {
        return stopped(why);
    }

    let mut meter = Meter::new(run_id, &items, progress);
    let mut todo: Vec<&ImportItem> = items
        .iter()
        .filter(|i| matches!(i.copy_status, ImportCopyStatus::Pending | ImportCopyStatus::Verified))
        .collect();
    if todo.is_empty() {
        return Ok(CopyEnd::Finished);
    }
    todo.sort_by_key(|i| (i.copy_status != ImportCopyStatus::Verified, precedence(i)));

    let names = items.iter().filter_map(|i| i.dest_rel.as_deref()).map(fold).collect();
    let mut job = Job { conn, run_id, source: Root::at(Path::new(&run.source_path)), library, cancel, names };

    for item in todo {
        meter.begin(item);
        match copy_one(&mut job, item, &mut meter) {
            Ok(()) => {}
            Err(CopyError::Store(e)) => return Err(e.context(format!("the state of {} was not stored", item.rel_path))),
            Err(CopyError::Cancelled) => {
                db::set_unproven(conn, item.id, ImportCopyStatus::Pending)?;
                return Ok(CopyEnd::Cancelled);
            }
            Err(CopyError::File(why)) => fail(conn, run_id, item, &why)?,
            Err(CopyError::Io { side, doing, error }) => {
                tracing::warn!(run_id, path = %item.source_path, error = %error, "{doing}");
                match judge(&job, &items, item, side, doing, &error) {
                    Verdict::File(why) => fail(conn, run_id, item, &why)?,
                    Verdict::Stop(why) => {
                        db::set_unproven(conn, item.id, ImportCopyStatus::Pending)?;
                        return stopped(why);
                    }
                }
            }
        }
        meter.end(item);
    }
    // A temp name that could not be removed right after its file was placed, a virus scanner reading it, goes now.
    for item in &items {
        if let Err(e) = copy::remove_left_over(&job.library.path, run_id, item) {
            tracing::warn!(run_id, path = %item.rel_path, error = %e, "unfinished import copy could not be removed");
        }
    }
    Ok(CopyEnd::Finished)
}

fn copy_one(job: &mut Job<'_>, item: &ImportItem, meter: &mut Meter<'_>) -> Result<(), CopyError> {
    if item.copy_status == ImportCopyStatus::Verified && copy::finish_verified(job, item)?.is_some() {
        return Ok(());
    }
    if job.cancel.load(Ordering::SeqCst) {
        return Err(CopyError::Cancelled);
    }
    let unread = |error| CopyError::Io { side: Side::Source, doing: "The source folder cannot be read", error };
    fault!(BetweenFiles, Path::new(&item.source_path)).map_err(unread)?;
    job.source.check().map_err(unread)?;
    let placed = copy::copy_item(job, item, &mut |bytes| meter.bytes(bytes))?;
    tracing::debug!(run_id = job.run_id, path = %item.rel_path, adopted = placed.adopted, "import file placed");
    Ok(())
}

fn fail(conn: &Connection, run_id: i64, item: &ImportItem, why: &str) -> Result<()> {
    tracing::warn!(run_id, path = %item.source_path, error = why, "import file failed");
    db::set_failed(conn, item.id, why)
}

/// Lights first, and of those what lies together: should the card die half-way, the frames that can be taken again are
/// the ones left on it. A frame of no known type may be a light.
fn precedence(item: &ImportItem) -> (u8, &str) {
    let rank = match item.effective_type() {
        None | Some(ImageType::Light) => 0,
        Some(ImageType::Flat) => 1,
        Some(ImageType::DarkFlat) => 2,
        Some(ImageType::Dark) => 3,
        Some(ImageType::Bias) => 4,
        Some(_) => 5,
    };
    (rank, &item.rel_path)
}

/// Bring the items and the library to where a copy can go on: temp files an earlier start left are deleted, except the
/// proven ones, and files that are no longer where they were placed are copied again. `Some`: the library is not the
/// one the run copied into.
fn tidy_up(conn: &Connection, run_id: i64, library: &Root, items: &mut [ImportItem]) -> Result<Option<String>> {
    use ImportCopyStatus::*;
    let stopped = |e: &io::Error| gone("library", &library.path, &e.to_string());
    if items.iter().any(|i| matches!(i.copy_status, Placed | Cataloged)) {
        // An unmounted drive leaves an empty folder behind, which must not be filled on the system disk.
        match std::fs::read_dir(&library.path).map(|mut entries| entries.next().is_none()) {
            Ok(false) => {}
            Ok(true) => return Ok(Some(gone("library", &library.path, "it is empty, and files were copied into it"))),
            Err(e) => return Ok(Some(stopped(&e))),
        }
    }
    for item in items {
        if item.copy_status == Verified {
            continue;
        }
        if let Err(e) = copy::remove_left_over(&library.path, run_id, item) {
            if library.check().is_err() {
                return Ok(Some(stopped(&e)));
            }
            tracing::warn!(run_id, path = %item.rel_path, error = %e, "unfinished import copy could not be removed");
        }
        let again = match item.copy_status {
            Copying => true,
            Placed => {
                let path = copy::library_path(&library.path, item);
                match path.map(std::fs::metadata) {
                    Some(Ok(meta)) => !meta.is_file() || meta.len() as i64 != item.size,
                    Some(Err(e)) if e.kind() != io::ErrorKind::NotFound => {
                        tracing::warn!(run_id, path = %item.rel_path, error = %e, "placed import file could not be checked");
                        false
                    }
                    _ => true,
                }
            }
            _ => false,
        };
        if again {
            if item.copy_status == Placed {
                tracing::warn!(run_id, path = %item.rel_path, "a placed import file is gone, copying it again");
            }
            db::set_unproven(conn, item.id, Pending)?;
            item.copy_status = Pending;
        }
    }
    Ok(None)
}

enum Verdict {
    File(String),
    Stop(String),
}

/// Whether an I/O error is one bad file or the end of the run.
fn judge(job: &Job<'_>, items: &[ImportItem], item: &ImportItem, side: Side, doing: &str, error: &io::Error) -> Verdict {
    if side == Side::Library && device::is_full(error) {
        let free = plan::free_at(&job.library.path);
        if item.size >= FAT32_LIMIT && free.is_some_and(|f| f > item.size) {
            return Verdict::File("The library's drive cannot hold a file of this size.".into());
        }
        let free = free.map_or("an unknown amount is".into(), |f| format!("{} are", plan::human_bytes(f)));
        return Verdict::Stop(format!(
            "The library's drive is full: {free} free. Make room and resume; what was copied stays."
        ));
    }
    let text = error.to_string();
    let (source, library) = (("source", &job.source), ("library", &job.library));
    let (own, other) = if side == Side::Source { (source, library) } else { (library, source) };
    for (what, root) in [own, other] {
        if let Err(e) = root.check() {
            return Verdict::Stop(gone(what, &root.path, &e.to_string()));
        }
    }
    if device::is_drive_failure(error) {
        return Verdict::Stop(gone(own.0, &own.1.path, &text));
    }
    // The folder is there and holds none of these frames: another card, or the empty folder a card was mounted on.
    if side == Side::Source
        && error.kind() == io::ErrorKind::NotFound
        && !items.iter().any(|i| Path::new(&i.source_path).exists())
    {
        return Verdict::Stop(gone("source", &job.source.path, "it holds none of this import's files"));
    }
    Verdict::File(format!("{doing}: {text}"))
}

fn gone(what: &str, path: &Path, why: &str) -> String {
    format!("The {what} folder {} is not available ({why}). Connect it again and resume; what was copied stays.", path.display())
}

/// Counts files and bytes and passes them on, not too often.
struct Meter<'a> {
    now: ImportProgressEvent,
    /// Bytes of the files before the current one.
    before: i64,
    last: Option<Instant>,
    out: OnCopyProgress<'a>,
}

impl<'a> Meter<'a> {
    fn new(run_id: i64, items: &[ImportItem], out: OnCopyProgress<'a>) -> Self {
        use ImportCopyStatus::*;
        let done = |i: &&ImportItem| matches!(i.copy_status, Placed | Cataloged | Failed);
        let before = items.iter().filter(done).map(|i| i.size).sum();
        let now = ImportProgressEvent {
            run_id,
            phase: ImportRunStatus::Copying,
            step: None,
            current: items.iter().filter(done).count() as i64,
            total: items.len() as i64,
            bytes_done: before,
            bytes_total: items.iter().map(|i| i.size).sum(),
            current_file: None,
        };
        Self { now, before, last: None, out }
    }

    fn begin(&mut self, item: &ImportItem) {
        self.now.current_file = Some(item.rel_path.clone());
        self.tell(false);
    }

    /// `read` bytes of the current file. A second attempt does not count back.
    fn bytes(&mut self, read: u64) {
        self.now.bytes_done = self.now.bytes_done.max(self.before + read as i64);
        self.tell(false);
    }

    fn end(&mut self, item: &ImportItem) {
        self.before += item.size;
        self.now.bytes_done = self.before;
        self.now.current += 1;
        self.tell(self.now.current == self.now.total);
    }

    fn tell(&mut self, always: bool) {
        if always || self.last.is_none_or(|at| at.elapsed() >= PROGRESS_EVERY) {
            self.last = Some(Instant::now());
            (self.out)(self.now.clone());
        }
    }
}
