//! A run from its start to its end: the library's copies, the second copies, then the catalog ([`super::catalog`]) and
//! the follow-up ([`super::follow_up`]).
//!
//! Each copy phase takes every file it is for, one after the other, until all are done or something stops it. One file
//! at a time, reading and writing overlapped: a card or a hard disk that has to serve two files at once spends the time
//! on finding them. What stops the second copies stops nothing else.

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
use std::path::{Path, PathBuf};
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
/// failed files another chance, and an ended run the second copies it lacks.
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
    /// The library has its files; why no more second copies can be made now. The rest of the import goes on.
    SecondInterrupted(String),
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

    // Held from before the first copy, so that no scan catalogs half an import. Second copies alone do not need it.
    let held = if cancel.load(Ordering::SeqCst) || !db::needs_library(&database.conn(), run_id)? {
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
    let (mut end, summary) = copies(&database.conn(), run_id, cancel, &mut |p| send(emitter, &p))?;
    if matches!(end, CopyEnd::Interrupted(_)) || summary.copied == 0 {
        return finish(&database.conn(), run_id, end, &summary);
    }
    // This cancel has done its work, also where nothing was left to copy. One that comes from here on is about the wait
    // for a scan and the follow-up.
    let cancelled = cancel.swap(false, Ordering::SeqCst);
    // The run was taken up again for its second copies alone.
    if db::counts(&database.conn(), run_id)?.to_catalog == 0 {
        return finish(&database.conn(), run_id, end, &summary);
    }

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

/// Both copy phases, and what they add to the summary. Nothing is copied to the second folder before the library has all
/// it can get.
fn copies(
    conn: &Connection,
    run_id: i64,
    cancel: &AtomicBool,
    progress: OnCopyProgress<'_>,
) -> Result<(CopyEnd, ImportSummary)> {
    let run = db::get_run(conn, run_id, &HashSet::from([run_id]))?.context("the import no longer exists")?;
    // Which drive is there now: another one in its place later is not the one the user chose.
    let second = run.options.second_copy_path.as_deref().map(|p| Root::at(Path::new(p)));
    let mut end = if db::needs_library(conn, run_id)? {
        copy_phase(conn, &run, cancel, progress)?
    } else {
        CopyEnd::Finished
    };
    let mut summary = db::store_copy_summary(conn, run_id)?;
    if let (CopyEnd::Finished, Some(second)) = (&end, second) {
        fault!(LibraryDone, &second.path)?;
        end = second_phase(conn, &run, second, cancel, progress)?;
        summary = db::store_copy_summary(conn, run_id)?;
        fault!(SecondDone, Path::new(&run.source_path))?;
    }
    Ok((end, summary))
}

/// The copy phases alone, and the run ends with them: what the tests of the copy look at.
#[cfg(test)]
pub fn run(
    conn: &Connection,
    run_id: i64,
    cancel: &AtomicBool,
    progress: OnCopyProgress<'_>,
) -> Result<ImportRunStatus, ApiError> {
    refuse_unstarted(conn, run_id)?;
    copies(conn, run_id, cancel, progress)
        .and_then(|(end, summary)| finish(conn, run_id, end, &summary))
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
        CopyEnd::Interrupted(why) | CopyEnd::SecondInterrupted(why) => (ImportRunStatus::Interrupted, Some(why)),
        CopyEnd::Cancelled => (ImportRunStatus::Cancelled, None),
        // It got its second copies after it was cancelled; what it left on the card it still left.
        CopyEnd::Finished if db::has_given_up(conn, run_id)? => (ImportRunStatus::Cancelled, None),
        CopyEnd::Finished if summary.copied == 0 && summary.failed > 0 => {
            (ImportRunStatus::Failed, Some("None of the files could be copied.".to_string()))
        }
        CopyEnd::Finished => (ImportRunStatus::Done, None),
    };
    if status == ImportRunStatus::Cancelled {
        db::give_up_uncopied(conn, run_id)?;
    }
    db::end_run(conn, run_id, status, error.as_deref())?;
    tracing::info!(
        run_id,
        status = status.as_str(),
        copied = summary.copied,
        adopted = summary.adopted,
        failed = summary.failed,
        second_copied = summary.second_copied,
        second_failed = summary.second_failed,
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
            place: (self.phase == ImportRunStatus::Copying).then_some(ImportPlace::Library),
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

/// The files a run that goes on is about.
fn chosen(conn: &Connection, run_id: i64) -> Result<Vec<ImportItem>> {
    Ok(db::load_items(conn, run_id)?.into_iter().filter(|i| i.selected && !i.given_up && i.can_be_ticked()).collect())
}

fn copy_phase(conn: &Connection, run: &ImportRun, cancel: &AtomicBool, progress: OnCopyProgress<'_>) -> Result<CopyEnd> {
    let run_id = run.id;
    let library = run.options.library_path.as_deref().context("the import has no library folder")?;
    let mut items = chosen(conn, run_id)?;
    // A run that is cancelled ends, whatever cannot be reached any more.
    let stopped = |why: String| {
        Ok(if cancel.load(Ordering::SeqCst) { CopyEnd::Cancelled } else { CopyEnd::Interrupted(why) })
    };
    let library = Root::at(Path::new(library));
    if let Err(e) = library.check() {
        return stopped(gone(Side::Library, &library.path, &e.to_string()));
    }
    if let Some(why) = tidy_up(conn, run_id, &library, &mut items)? {
        return stopped(why);
    }

    let mut meter = Meter::new(run, &items, ImportPlace::Library, progress);
    let mut todo: Vec<&ImportItem> = items
        .iter()
        .filter(|i| matches!(i.copy_status, ImportCopyStatus::Pending | ImportCopyStatus::Verified))
        .collect();
    if todo.is_empty() {
        return Ok(CopyEnd::Finished);
    }
    todo.sort_by_key(|i| (i.copy_status != ImportCopyStatus::Verified, precedence(i)));

    let names = items.iter().filter_map(|i| i.dest_rel.as_deref()).map(fold).collect();
    let source = Root::at(Path::new(&run.source_path));
    let mut job = Job { conn, run_id, source, library, second: None, cancel, names };

    for item in todo {
        meter.begin(item);
        let mut placed = false;
        match copy_one(&mut job, item, &mut meter) {
            Ok(()) => placed = true,
            Err(CopyError::Store(e)) => return Err(e.context(format!("the state of {} was not stored", item.rel_path))),
            Err(CopyError::Cancelled) => {
                db::set_unproven(conn, item.id, ImportCopyStatus::Pending)?;
                return Ok(CopyEnd::Cancelled);
            }
            Err(CopyError::File(why) | CopyError::Origin(why)) => fail(conn, run_id, item, &why)?,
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
        meter.end(item, placed);
    }
    remove_left_overs(&job.library.path, run_id, &items);
    Ok(CopyEnd::Finished)
}

/// A temp name that could not be removed right after its file was placed, a virus scanner reading it, goes now.
fn remove_left_overs(root: &Path, run_id: i64, items: &[ImportItem]) {
    for item in items {
        if let Err(e) = copy::remove_left_over(root, run_id, item) {
            tracing::warn!(run_id, path = %item.rel_path, error = %e, "unfinished import copy could not be removed");
        }
    }
}

/// Copy what the library has to the second folder. Needs neither the source nor, for a file the source still has, the
/// library.
fn second_phase(
    conn: &Connection,
    run: &ImportRun,
    second: Root,
    cancel: &AtomicBool,
    progress: OnCopyProgress<'_>,
) -> Result<CopyEnd> {
    let run_id = run.id;
    let library = run.options.library_path.as_deref().context("the import has no library folder")?;
    let all = chosen(conn, run_id)?;
    let mut items: Vec<ImportItem> = all.iter().filter(|i| i.is_copied()).cloned().collect();
    let pending = |i: &ImportItem| i.second_status == Some(ImportSecondStatus::Pending);
    if !items.iter().any(pending) {
        return Ok(CopyEnd::Finished);
    }
    let library_failed = all.iter().any(|i| i.copy_status == ImportCopyStatus::Failed);
    let stopped = |why: String| {
        if cancel.load(Ordering::SeqCst) {
            return Ok(CopyEnd::Cancelled);
        }
        tracing::warn!(run_id, reason = %why, "second copies stopped");
        let library = if library_failed { "The library has every file that could be copied" } else { "The library is complete" };
        Ok(CopyEnd::SecondInterrupted(format!("{library}; second copies are missing. {why}")))
    };
    // It may have been connected since the run began.
    let second = if second.was_missing() { Root::at(&second.path) } else { second };
    if let Err(e) = second.check() {
        return stopped(gone(Side::Second, &second.path, &e.to_string()));
    }
    let rules = plan::second_blockers(conn, &second.path, Some(Path::new(library)), Path::new(&run.source_path))?;
    if !rules.is_empty() {
        return stopped(rules.join(" "));
    }
    if let Some(why) = tidy_up_second(conn, run_id, &second, &mut items)? {
        return stopped(why);
    }

    let mut meter = Meter::new(run, &all, ImportPlace::Second, progress);
    let mut todo: Vec<&ImportItem> = items.iter().filter(|i| pending(i)).collect();
    todo.sort_by_key(|i| precedence(i));
    let names = items.iter().filter_map(copy::second_rel).map(fold).collect();
    let (source, library) = (Root::at(Path::new(&run.source_path)), Root::at(Path::new(library)));
    let mut job = Job { conn, run_id, source, library, second: Some(second), cancel, names };

    for item in todo {
        meter.begin(item);
        let mut placed = false;
        match second_one(&mut job, item, &mut meter) {
            Ok(()) => placed = true,
            Err(CopyError::Store(e)) => return Err(e.context(format!("the state of {} was not stored", item.rel_path))),
            Err(CopyError::Cancelled) => return Ok(CopyEnd::Cancelled),
            Err(CopyError::File(why) | CopyError::Origin(why)) => fail_second(conn, run_id, item, &why)?,
            Err(CopyError::Io { side, doing, error }) => {
                tracing::warn!(run_id, path = %item.rel_path, error = %error, "second copy: {doing}");
                match judge(&job, &items, item, side, doing, &error) {
                    Verdict::File(why) => fail_second(conn, run_id, item, &why)?,
                    Verdict::Stop(why) => return stopped(why),
                }
            }
        }
        meter.end(item, placed);
    }
    if let Some(second) = &job.second {
        remove_left_overs(&second.path, run_id, &items);
    }
    Ok(CopyEnd::Finished)
}

fn second_one(job: &mut Job<'_>, item: &ImportItem, meter: &mut Meter<'_>) -> Result<(), CopyError> {
    if job.cancel.load(Ordering::SeqCst) {
        return Err(CopyError::Cancelled);
    }
    let from = copy::library_path(&job.library.path, item).unwrap_or_default();
    fault!(BetweenFiles, &from).map_err(|error| CopyError::Io {
        side: Side::Second,
        doing: "The folder cannot be read",
        error,
    })?;
    let placed = copy::copy_second(job, item, &mut |bytes| meter.bytes(bytes))?;
    tracing::debug!(run_id = job.run_id, path = %item.rel_path, adopted = placed.adopted, "second copy placed");
    Ok(())
}

fn fail_second(conn: &Connection, run_id: i64, item: &ImportItem, why: &str) -> Result<()> {
    tracing::warn!(run_id, path = %item.rel_path, error = why, "second copy failed");
    db::set_second_failed(conn, item.id, why)
}

/// [`tidy_up`] for the second folder.
fn tidy_up_second(conn: &Connection, run_id: i64, second: &Root, items: &mut [ImportItem]) -> Result<Option<String>> {
    if items.iter().any(|i| i.second_status == Some(ImportSecondStatus::Placed)) {
        if let Some(why) = emptied(second) {
            return Ok(Some(gone(Side::Second, &second.path, &why)));
        }
    }
    for item in items {
        match item.second_status {
            Some(ImportSecondStatus::Placed) => {
                if !still_there(copy::second_path(&second.path, item), run_id, item) {
                    tracing::warn!(run_id, path = %item.rel_path, "a second copy is gone, making it again");
                    db::set_second_pending(conn, item.id)?;
                    item.second_status = Some(ImportSecondStatus::Pending);
                }
            }
            _ => {
                if let Err(e) = copy::remove_left_over(&second.path, run_id, item) {
                    if second.check().is_err() {
                        return Ok(Some(gone(Side::Second, &second.path, &e.to_string())));
                    }
                    tracing::warn!(run_id, path = %item.rel_path, error = %e, "unfinished second copy could not be removed");
                }
            }
        }
    }
    Ok(None)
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
/// proven ones, and files that are no longer where they were placed are copied again, unless the import was through with
/// them: what is gone since then, the user took away. `Some`: the library is not the one the run copied into.
fn tidy_up(conn: &Connection, run_id: i64, library: &Root, items: &mut [ImportItem]) -> Result<Option<String>> {
    use ImportCopyStatus::*;
    if items.iter().any(ImportItem::is_copied) {
        if let Some(why) = emptied(library) {
            return Ok(Some(gone(Side::Library, &library.path, &why)));
        }
    }
    for item in items {
        if item.copy_status == Verified {
            continue;
        }
        if let Err(e) = copy::remove_left_over(&library.path, run_id, item) {
            if library.check().is_err() {
                return Ok(Some(gone(Side::Library, &library.path, &e.to_string())));
            }
            tracing::warn!(run_id, path = %item.rel_path, error = %e, "unfinished import copy could not be removed");
        }
        let again = match item.copy_status {
            Copying => true,
            Placed => !item.followed_up && !still_there(copy::library_path(&library.path, item), run_id, item),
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

/// Why a folder that files were copied into cannot be the same one: an unmounted drive leaves an empty folder behind,
/// which must not be filled on the system disk.
fn emptied(root: &Root) -> Option<String> {
    match std::fs::read_dir(&root.path).map(|mut entries| entries.next().is_none()) {
        Ok(false) => None,
        Ok(true) => Some("it is empty, and files were copied into it".into()),
        Err(e) => Some(e.to_string()),
    }
}

/// The item's copy is where it was placed, with its size. One that cannot be asked about counts as there.
fn still_there(path: Option<PathBuf>, run_id: i64, item: &ImportItem) -> bool {
    match path.map(std::fs::metadata) {
        Some(Ok(meta)) => meta.is_file() && meta.len() as i64 == item.size,
        Some(Err(e)) if e.kind() != io::ErrorKind::NotFound => {
            tracing::warn!(run_id, path = %item.rel_path, error = %e, "placed import file could not be checked");
            true
        }
        _ => false,
    }
}

enum Verdict {
    File(String),
    Stop(String),
}

/// Whether an I/O error is one bad file or the end of the run.
fn judge(job: &Job<'_>, items: &[ImportItem], item: &ImportItem, side: Side, doing: &str, error: &io::Error) -> Verdict {
    let library = (Side::Library, &job.library);
    // The two places at work: the source has no part in the second copies.
    let (to, from) = match &job.second {
        Some(second) => ((Side::Second, second), library),
        None => (library, (Side::Source, &job.source)),
    };
    if side == to.0 && device::is_full(error) {
        let drive = if side == Side::Second { "The second copy's drive" } else { "The library's drive" };
        let free = plan::free_at(&to.1.path);
        if item.size >= FAT32_LIMIT && free.is_some_and(|f| f > item.size) {
            return Verdict::File(format!("{drive} cannot hold a file of this size."));
        }
        let free = free.map_or("an unknown amount is".into(), |f| format!("{} are", plan::human_bytes(f)));
        return Verdict::Stop(format!("{drive} is full: {free} free. Make room and resume; what was copied stays."));
    }
    let text = error.to_string();
    let (own, other) = if side == from.0 { (from, to) } else { (to, from) };
    for (what, root) in [own, other] {
        if let Err(e) = root.check() {
            return Verdict::Stop(gone(what, &root.path, &e.to_string()));
        }
    }
    if side == to.0
        && (error.kind() == io::ErrorKind::ReadOnlyFilesystem
            || (error.kind() == io::ErrorKind::PermissionDenied && !copy::can_write(&own.1.path, job.run_id)))
    {
        return Verdict::Stop(format!(
            "Nothing can be written to {} ({text}). Make it writable and resume; what was copied stays.",
            own.1.path.display()
        ));
    }
    if device::is_drive_failure(error) {
        return Verdict::Stop(gone(own.0, &own.1.path, &text));
    }
    // The folder is there and holds none of these frames: another card, or the empty folder a card was mounted on.
    if side == Side::Source
        && error.kind() == io::ErrorKind::NotFound
        && !items.iter().any(|i| Path::new(&i.source_path).exists())
    {
        return Verdict::Stop(gone(Side::Source, &job.source.path, "it holds none of this import's files"));
    }
    Verdict::File(format!("{doing}: {text}"))
}

fn gone(side: Side, path: &Path, why: &str) -> String {
    let what = match side {
        Side::Source => "source folder",
        Side::Library => "library folder",
        Side::Second => "folder for the second copies",
    };
    format!("The {what} {} is not available ({why}). Connect it again and resume; what was copied stays.", path.display())
}

/// Counts files and bytes and passes them on, not too often. The files are those of one place; the bytes are those of
/// both copies, so that they and the time left run through both phases.
struct Meter<'a> {
    now: ImportProgressEvent,
    /// Bytes of the files before the current one.
    before: i64,
    /// How often a file's bytes count when its copy failed: it gets no second one either.
    copies: i64,
    last: Option<Instant>,
    out: OnCopyProgress<'a>,
}

impl<'a> Meter<'a> {
    /// `items`: all the run is about.
    fn new(run: &ImportRun, items: &[ImportItem], place: ImportPlace, out: OnCopyProgress<'a>) -> Self {
        use ImportCopyStatus::Failed;
        let second = |i: &&ImportItem| matches!(i.second_status, Some(ImportSecondStatus::Placed | ImportSecondStatus::Failed));
        let first = |i: &&ImportItem| i.is_copied() || i.copy_status == Failed;
        let bytes = |of: &dyn Fn(&&ImportItem) -> bool| items.iter().filter(of).map(|i| i.size).sum::<i64>();
        let count = |of: &dyn Fn(&&ImportItem) -> bool| items.iter().filter(of).count() as i64;
        let copies = if run.options.second_copy_path.is_some() { 2 } else { 1 };
        let before = match copies {
            1 => bytes(&first),
            _ => bytes(&first) + bytes(&|i| i.copy_status == Failed || (i.is_copied() && second(i))),
        };
        let (current, total) = match place {
            ImportPlace::Library => (count(&first), items.len() as i64),
            ImportPlace::Second => (count(&|i| i.is_copied() && second(i)), count(&|i| i.is_copied())),
        };
        let now = ImportProgressEvent {
            run_id: run.id,
            phase: ImportRunStatus::Copying,
            step: None,
            place: Some(place),
            current,
            total,
            bytes_done: before,
            bytes_total: copies * items.iter().map(|i| i.size).sum::<i64>(),
            current_file: None,
        };
        Self { now, before, copies, last: None, out }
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

    /// `placed`: this copy was made.
    fn end(&mut self, item: &ImportItem, placed: bool) {
        let done = if !placed && self.now.place == Some(ImportPlace::Library) { self.copies } else { 1 };
        self.before += done * item.size;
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
