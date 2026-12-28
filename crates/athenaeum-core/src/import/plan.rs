//! The plan of a run: which frames are ticked, what is still to be asked, and where each frame goes. Everything here is
//! recomputed from the detected values, the corrections and the options; the catalog database is all that is written.

use super::models::*;
use super::source::{OnProgress, SourceRead};
use super::template::{fold, numbered, safe_file_name, TemplateSet};
use super::{db, known, night, source};
use crate::api::scan_roots::{normalize_path, resolve_calibration_library_dir, SPECIAL_ROOT_KINDS};
use crate::api::ApiError;
use crate::db::SavepointGuard;
use crate::disk::{free_bytes, nearest_existing_dir};
use crate::models::ImageType;
use rusqlite::Connection;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::SystemTime;

/// The most items one page returns.
const MAX_PAGE: i64 = 2000;

/// Held from reading a run's items to storing them, so two edits never undo each other.
static PLANNING: Mutex<()> = Mutex::new(());

fn planning() -> MutexGuard<'static, ()> {
    PLANNING.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn no_such_import(run_id: i64) -> ApiError {
    ApiError::NotFound(format!("Import {run_id} no longer exists"))
}

// ---- a run and its scan ----

/// Start a run for `source`: earlier runs that never copied anything go, the new one is `scanning`. The caller then
/// runs [`scan`], with the run registered as running.
pub fn create_run(
    conn: &Connection,
    source: &Path,
    options: &ImportOptions,
    running: &HashSet<i64>,
) -> Result<i64, ApiError> {
    if !source.is_dir() {
        return Err(ApiError::Invalid(format!("{} is not a folder that can be opened", source.display())));
    }
    let source = crate::scanner::path_to_utf8(&resolved(source)).map_err(|e| ApiError::Invalid(e.to_string()))?;
    let options = checked_options(options)?;
    let tx = SavepointGuard::new(conn, "import_create_run")?;
    let deleted = db::delete_uncopied_runs(conn, running)?;
    let run_id = db::insert_run(conn, &source, &options)?;
    tx.commit()?;
    tracing::info!(run_id, path = %source, deleted, "import run created");
    Ok(run_id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanEnd {
    Ready,
    Cancelled,
}

/// Read the run's source and store its plan. Whatever happens, the run leaves `scanning`: `ready`, `cancelled`, or
/// `failed` with the error stored.
pub fn scan(conn: &Connection, run_id: i64, cancel: &AtomicBool, progress: OnProgress<'_>) -> Result<ScanEnd, ApiError> {
    match scan_inner(conn, run_id, cancel, progress) {
        Ok(ScanEnd::Ready) => Ok(ScanEnd::Ready),
        Ok(ScanEnd::Cancelled) => {
            db::end_scan(conn, run_id, ImportRunStatus::Cancelled, None)?;
            tracing::info!(run_id, "import scan cancelled");
            Ok(ScanEnd::Cancelled)
        }
        Err(e) => {
            tracing::error!(run_id, error = %e, "import scan failed");
            if let Err(e) = db::end_scan(conn, run_id, ImportRunStatus::Failed, Some(&e.to_string())) {
                tracing::error!(run_id, error = %format!("{e:#}"), "failed import scan could not be recorded");
            }
            Err(e)
        }
    }
}

fn scan_inner(
    conn: &Connection,
    run_id: i64,
    cancel: &AtomicBool,
    progress: OnProgress<'_>,
) -> Result<ScanEnd, ApiError> {
    let run = db::get_run(conn, run_id, &HashSet::from([run_id]))?.ok_or_else(|| no_such_import(run_id))?;
    if run.status != ImportRunStatus::Scanning {
        return Err(ApiError::Conflict("The source of this import has already been read".into()));
    }
    let rules = crate::header_fallbacks::load_for_scan(conn);
    let Some(read) = source::read_source(Path::new(&run.source_path), &rules, cancel, progress)? else {
        return Ok(ScanEnd::Cancelled);
    };
    let SourceRead { mut items, other_files, errors } = read;
    if !known::mark(conn, run_id, &mut items, cancel, progress)? {
        return Ok(ScanEnd::Cancelled);
    }

    let _planning = planning();
    // Read again: the library folder or the zone may have been set while the source was read.
    let options = db::load_options(conn, run_id)?.ok_or_else(|| no_such_import(run_id))?;
    arrange(&mut items, &options, Pass::AfterScan)?;
    if cancel.load(Ordering::SeqCst) {
        return Ok(ScanEnd::Cancelled);
    }
    let tx = SavepointGuard::new(conn, "import_store_scan")?;
    db::set_source_report(conn, run_id, &other_files, &errors)?;
    db::finish_scan(conn, run_id, &items)?;
    tx.commit()?;
    tracing::info!(run_id, count = items.len(), errors = errors.len(), "import source read");
    Ok(ScanEnd::Ready)
}

// ---- edits and options ----

/// Which items an edit is for.
pub enum EditTarget<'a> {
    Items(&'a [i64]),
    Group(&'a str),
}

/// Tick, untick or correct items, then plan again.
pub fn edit_items(conn: &Connection, run_id: i64, target: EditTarget<'_>, edit: &ImportEdit) -> Result<(), ApiError> {
    let _planning = planning();
    let options = editable(conn, run_id)?;
    let ids: HashSet<i64> = match target {
        EditTarget::Items(ids) => ids.iter().copied().collect(),
        EditTarget::Group(id) => db::group_item_ids(conn, run_id, id)?.into_iter().collect(),
    };
    if ids.is_empty() {
        return Err(ApiError::NotFound("These frames are no longer in this group; the plan has changed".into()));
    }
    let mut items = db::load_items(conn, run_id)?;
    let before = items.clone();
    let mut edited: Vec<&mut ImportItem> = items.iter_mut().filter(|i| ids.contains(&i.id)).collect();
    if edited.len() != ids.len() {
        return Err(ApiError::NotFound("Some of these frames are not part of this import".into()));
    }
    if edit.selected == Some(true) && !edited.iter().any(|i| i.can_be_ticked()) {
        return Err(ApiError::Invalid(
            "These files cannot be imported: they cannot be read, or are Athenaeum's own working files".into(),
        ));
    }
    for item in &mut edited {
        apply_corrections(item, edit);
    }
    // The corrections settle the open reasons first; a tick or untick in the same edit has the last word.
    drop(edited);
    review(&mut items, Pass::AfterEdit);
    if let Some(selected) = edit.selected {
        for item in items.iter_mut().filter(|i| ids.contains(&i.id) && i.can_be_ticked()) {
            item.selected = selected;
            if selected {
                item.reviewed = true;
            }
        }
    }
    arrange(&mut items, &options, Pass::AfterEdit)?;
    store_changes(conn, run_id, &before, &items)
}

fn apply_corrections(item: &mut ImportItem, edit: &ImportEdit) {
    // A blank text is no value: the correction goes, like `null`.
    let text = |v: &Option<String>| v.as_deref().map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    if let Some(t) = &edit.frame_type {
        item.edit_type = t.clone();
    }
    if let Some(v) = &edit.target {
        item.edit_object = text(v);
    }
    if let Some(v) = &edit.filter {
        item.edit_filter = text(v);
    }
    if let Some(v) = &edit.camera {
        item.edit_instrume = text(v);
    }
}

/// Change a run's options and plan again. While its source is still being read they are only stored: the scan plans with
/// them at its end.
pub fn set_options(conn: &Connection, run_id: i64, options: &ImportOptions) -> Result<(), ApiError> {
    let options = checked_options(options)?;
    let _planning = planning();
    match db::stored_status(conn, run_id)? {
        None => return Err(no_such_import(run_id)),
        Some(ImportRunStatus::Scanning) => return Ok(db::update_options(conn, run_id, &options)?),
        Some(_) => editable(conn, run_id)?,
    };
    let mut items = db::load_items(conn, run_id)?;
    let before = items.clone();
    arrange(&mut items, &options, Pass::AfterEdit)?;
    let tx = SavepointGuard::new(conn, "import_set_options")?;
    db::update_options(conn, run_id, &options)?;
    store_changes(conn, run_id, &before, &items)?;
    tx.commit()?;
    Ok(())
}

/// Plan a `ready` run again with what is on disk now.
pub fn recompute(conn: &Connection, run_id: i64) -> Result<(), ApiError> {
    let _planning = planning();
    replan(conn, run_id)
}

/// [`recompute`], with the planning lock held by the caller.
fn replan(conn: &Connection, run_id: i64) -> Result<(), ApiError> {
    let options = editable(conn, run_id)?;
    let mut items = db::load_items(conn, run_id)?;
    let before = items.clone();
    arrange(&mut items, &options, Pass::AfterEdit)?;
    store_changes(conn, run_id, &before, &items)
}

/// Take a `ready` run from review to copying: plan it once more with what is on disk now, and refuse with the reasons
/// when something stands in the way. No edit can come between the check and the change of status.
pub(super) fn begin_copy(conn: &Connection, run_id: i64) -> Result<(), ApiError> {
    let _planning = planning();
    replan(conn, run_id)?;
    refuse_blocked(conn, run_id)?;
    if !db::begin_copying(conn, run_id, &[ImportRunStatus::Ready])? {
        return Err(ApiError::Conflict("This import has already started".into()));
    }
    Ok(())
}

/// Take a run that stopped part-way back to copying; with `retry_failed`, also an ended one with failed files or without
/// all of its second copies. Its plan stays the one it started with. The caller has made sure that no worker is on the
/// run.
pub(super) fn resume_copy(conn: &Connection, run_id: i64, retry_failed: bool) -> Result<(), ApiError> {
    use ImportRunStatus::*;
    let _planning = planning();
    let stored = db::stored_status(conn, run_id)?.ok_or_else(|| no_such_import(run_id))?;
    let counts = db::counts(conn, run_id)?;
    let lacks_second = counts.second_failed + counts.second_to_copy > 0;
    match stored {
        Interrupted | Copying | Cataloging | FollowingUp => {}
        Done | Failed if retry_failed && (counts.failed > 0 || lacks_second) => {}
        Cancelled if retry_failed && lacks_second => {}
        Scanning => {
            return Err(ApiError::Conflict("The source was not read to its end. Read it again.".into()));
        }
        Ready => return Err(ApiError::Conflict("This import has not started yet".into())),
        Done | Cancelled | Failed => return Err(ApiError::Conflict("This import has ended".into())),
    }
    let tx = SavepointGuard::new(conn, "import_resume")?;
    let run = db::get_run(conn, run_id, &HashSet::new())?.ok_or_else(|| no_such_import(run_id))?;
    // With every file copied neither the card nor free space is needed any more.
    if db::count_uncopied(conn, run_id)? > 0 {
        refuse(run_id, blocked(conn, &run)?.library)?;
    }
    if retry_failed {
        db::retry_failed_second(conn, run_id)?;
        let retry = SavepointGuard::new(conn, "import_retry")?;
        if db::retry_failed(conn, run_id)? > 0 {
            let reasons = blocked(conn, &run)?.library;
            if reasons.is_empty() {
                retry.commit()?;
            } else if lacks_second {
                // Second copies do not need the card; its failed files stay failed.
                tracing::warn!(run_id, reasons = %reasons.join(" "), "failed import files are not tried again");
            } else {
                refuse(run_id, reasons)?;
            }
        }
    }
    // Missing second copies never keep the rest from going on; where nothing else is left, they are what it is about.
    if lacks_second && !db::needs_library(conn, run_id)? {
        refuse(run_id, blocked(conn, &run)?.second)?;
    }
    db::begin_copying(conn, run_id, &[stored])?;
    tx.commit()?;
    Ok(())
}

/// What keeps a run from copying now, with the space its remaining files need.
fn blocked(conn: &Connection, run: &ImportRun) -> Result<Blockers, ApiError> {
    let (library, second) = roots(run);
    start_blockers(conn, run, &space(&db::selected_destinations(conn, run.id)?, library, second))
}

fn refuse_blocked(conn: &Connection, run_id: i64) -> Result<(), ApiError> {
    let run = db::get_run(conn, run_id, &HashSet::new())?.ok_or_else(|| no_such_import(run_id))?;
    refuse(run_id, blocked(conn, &run)?.all())
}

fn refuse(run_id: i64, blockers: Vec<String>) -> Result<(), ApiError> {
    if blockers.is_empty() {
        return Ok(());
    }
    tracing::warn!(run_id, reasons = %blockers.join(" "), "import cannot start");
    Err(ApiError::Invalid(blockers.join(" ")))
}

/// The library and the second copy of a run.
fn roots(run: &ImportRun) -> (Option<&Path>, Option<&Path>) {
    (run.options.library_path.as_deref().map(Path::new), run.options.second_copy_path.as_deref().map(Path::new))
}

/// Options as they are stored: templates and zone checked, blank paths absent, existing folders in the spelling scan
/// roots are stored in.
pub fn checked_options(options: &ImportOptions) -> Result<ImportOptions, ApiError> {
    let mut out = options.clone();
    TemplateSet::parse(&out.templates).map_err(ApiError::Invalid)?;
    out.time_zone = out.time_zone.map(|z| z.trim().to_string()).filter(|z| !z.is_empty());
    if let Some(zone) = &out.time_zone {
        night::parse_time_zone(zone).map_err(ApiError::Invalid)?;
    }
    for path in [&mut out.library_path, &mut out.second_copy_path] {
        *path = match path.take().filter(|p| !p.trim().is_empty()) {
            None => None,
            Some(p) if !Path::new(&p).is_absolute() => {
                return Err(ApiError::Invalid(format!("{p} is not a full path")));
            }
            Some(p) => Some(resolved(Path::new(&p)).to_string_lossy().into_owned()),
        };
    }
    Ok(out)
}

/// The options of a run that can still be changed.
fn editable(conn: &Connection, run_id: i64) -> Result<ImportOptions, ApiError> {
    ready_or_conflict(conn, run_id)?;
    db::load_options(conn, run_id)?.ok_or_else(|| no_such_import(run_id))
}

fn ready_or_conflict(conn: &Connection, run_id: i64) -> Result<(), ApiError> {
    match db::stored_status(conn, run_id)? {
        None => Err(no_such_import(run_id)),
        Some(ImportRunStatus::Ready) => Ok(()),
        Some(ImportRunStatus::Scanning) => Err(ApiError::Conflict("The source is still being read".into())),
        Some(_) => Err(ApiError::Conflict("This import has already started and can no longer be changed".into())),
    }
}

/// Store what planning changed. The status is asked again inside the transaction: an import that started while the plan
/// was computed keeps the plan it started with.
fn store_changes(conn: &Connection, run_id: i64, before: &[ImportItem], after: &[ImportItem]) -> Result<(), ApiError> {
    let changed: Vec<&ImportItem> = before.iter().zip(after).filter(|(b, a)| b != a).map(|(_, a)| a).collect();
    let tx = SavepointGuard::new(conn, "import_store_plan")?;
    ready_or_conflict(conn, run_id)?;
    db::update_planned(conn, &changed)?;
    tx.commit()?;
    Ok(())
}

// ---- planning ----

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pass {
    /// Nothing has been decided yet: every tick is set to its default.
    AfterScan,
    /// Ticks are the user's, except where a frame's open questions change.
    AfterEdit,
}

fn arrange(items: &mut [ImportItem], options: &ImportOptions, pass: Pass) -> Result<(), ApiError> {
    let templates = TemplateSet::parse(&options.templates).map_err(ApiError::Invalid)?;
    let zone = options.time_zone.clone().or_else(night::computer_time_zone);
    let zone = zone.map(|z| night::parse_time_zone(&z)).transpose().map_err(ApiError::Invalid)?;
    for item in items.iter_mut() {
        item.night = night::night_for(item.date_loc, item.date_obs, zone);
    }
    review(items, pass);
    assign_destinations(items, &templates, options.library_path.as_deref().map(Path::new));
    Ok(())
}

/// The reasons still open for an item. `unreadable` and `possible_duplicate` are facts of the scan and stay.
fn open_reasons(item: &ImportItem) -> Vec<ImportReviewReason> {
    use ImportReviewReason::*;
    if item.known == ImportKnown::AppOutput {
        return Vec::new();
    }
    if item.has_reason(Unreadable) {
        return vec![Unreadable];
    }
    let mut out = Vec::new();
    if item.edit_type.is_none() {
        if item.image_type.is_none() {
            out.push(NoType);
        } else if item.suggested_type.is_some() {
            out.push(TypeConflict);
        }
    }
    if item.effective_type() == Some(&ImageType::Light) && item.effective_object().is_none() {
        out.push(NoTarget);
    }
    if item.night.is_none() {
        out.push(NoDate);
    }
    if item.has_reason(PossibleDuplicate) {
        out.push(PossibleDuplicate);
    }
    out
}

/// Bring reasons, `reviewed` and ticks up to date.
fn review(items: &mut [ImportItem], pass: Pass) {
    for item in items {
        let was_open = item.needs_review();
        let reasons = open_reasons(item);
        let new_question = reasons.iter().any(|r| !item.review_reasons.contains(r));
        item.review_reasons = reasons;
        if pass == Pass::AfterScan {
            item.reviewed = false;
            item.selected = item.known == ImportKnown::New && item.review_reasons.is_empty();
            continue;
        }
        if new_question {
            // A dropped correction, or a frame that became a light without a target: what was settled is open again.
            item.reviewed = false;
            if item.known == ImportKnown::New {
                item.selected = false;
            }
        } else if was_open && item.review_reasons.is_empty() {
            item.reviewed = true;
            item.selected = true;
        }
    }
}

/// Give every importable item its place. Ticked items choose first, so a name is never lost to a frame that stays
/// behind; within each half the scan order decides.
fn assign_destinations(items: &mut [ImportItem], templates: &TemplateSet, library: Option<&Path>) {
    let mut tree = LibraryTree::new(library);
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_key(|&n| !items[n].selected);
    for n in order {
        let item = &mut items[n];
        item.dest_rel = item.can_be_ticked().then(|| {
            let folder = tree.folder(templates.folders(item));
            let name = safe_file_name(&item.file_name);
            let place = tree.place(&folder, &name, item);
            format!("{}/{place}", folder.path)
        });
    }
}

/// A folder of the plan: its spelling and the key it is compared by.
#[derive(Clone)]
struct Folder {
    path: String,
    key: String,
}

/// The library as it will be: what is on disk, read one folder at a time, plus what the plan has put there.
struct LibraryTree<'a> {
    library: Option<&'a Path>,
    /// Folder key → spelling.
    folders: HashMap<String, String>,
    /// Folder key → what is in it on disk.
    listings: HashMap<String, Listing>,
    /// Folder key and folded file name of every destination given out.
    taken: HashSet<(String, String)>,
}

/// Entries of one folder on disk by folded name (two spellings can share one on Linux).
type Listing = HashMap<String, Vec<DiskEntry>>;

#[derive(Clone)]
struct DiskEntry {
    name: String,
    is_dir: bool,
}

/// `Err` only when the folder is there and cannot be listed.
fn list_folder(path: &Path) -> std::io::Result<Listing> {
    let mut out = Listing::new();
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        out.entry(fold(&name)).or_default().push(DiskEntry { name, is_dir: entry.path().is_dir() });
    }
    for same in out.values_mut() {
        same.sort_by(|a, b| a.name.cmp(&b.name));
    }
    Ok(out)
}

impl<'a> LibraryTree<'a> {
    fn new(library: Option<&'a Path>) -> Self {
        Self { library, folders: HashMap::new(), listings: HashMap::new(), taken: HashSet::new() }
    }

    fn listing(&mut self, folder: &Folder) -> &Listing {
        let library = self.library;
        self.listings.entry(folder.key.clone()).or_insert_with(|| {
            let Some(library) = library else { return Listing::new() };
            let path = library.join(&folder.path);
            // The copy itself never replaces a file, so a folder that cannot be listed costs a wrong forecast, no data.
            list_folder(&path).unwrap_or_else(|e| {
                tracing::warn!(path = %path.display(), error = %e, "library folder could not be listed");
                Listing::new()
            })
        })
    }

    /// The folder `segments` name: per level the spelling on disk, else the first one the plan used.
    fn folder(&mut self, segments: Vec<String>) -> Folder {
        let mut at = Folder { path: String::new(), key: String::new() };
        for segment in segments {
            let folded = fold(&segment);
            let key = format!("{}/{folded}", at.key);
            let path = match self.folders.get(&key) {
                Some(path) => path.clone(),
                None => {
                    let on_disk = self.listing(&at).get(&folded).and_then(|same| {
                        let dirs = || same.iter().filter(|e| e.is_dir);
                        dirs().find(|e| e.name == segment).or_else(|| dirs().next()).map(|e| e.name.clone())
                    });
                    let name = on_disk.unwrap_or(segment);
                    let path = if at.path.is_empty() { name } else { format!("{}/{name}", at.path) };
                    self.folders.insert(key.clone(), path.clone());
                    path
                }
            };
            at = Folder { path, key };
        }
        at
    }

    /// The name `item` gets in `folder`: its own, or the first numbered one that is free or already holds its bytes.
    fn place(&mut self, folder: &Folder, name: &str, item: &mut ImportItem) -> String {
        let library = self.library;
        let mut n = 1;
        loop {
            let candidate = numbered(name, n);
            n += 1;
            let folded = fold(&candidate);
            if self.taken.contains(&(folder.key.clone(), folded.clone())) {
                continue;
            }
            let on_disk = self.listing(folder).get(&folded).cloned().unwrap_or_default();
            let place = if on_disk.is_empty() {
                candidate
            } else {
                let dir = library.unwrap_or(Path::new("")).join(&folder.path);
                match on_disk.iter().find(|e| !e.is_dir && holds_item(&dir.join(&e.name), item)) {
                    Some(same) => same.name.clone(),
                    None => continue,
                }
            };
            self.taken.insert((folder.key.clone(), folded));
            return place;
        }
    }
}

/// Whether the library file at `path` looks like `item`: size, then the sampled hash. An unticked item is compared by
/// size alone, its place being a forecast until it is ticked. The copy compares every byte before it adopts a file.
fn holds_item(path: &Path, item: &mut ImportItem) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.len() as i64 != item.size {
        return false;
    }
    if !item.selected {
        return true;
    }
    if item.sample_hash.is_none() {
        item.sample_hash = known::sample_of(Path::new(&item.source_path));
    }
    item.sample_hash.is_some() && item.sample_hash == library_sample(path, &meta)
}

/// Sampled hashes of library files, kept while size and time stand: every edit plans the whole run again.
fn library_sample(path: &Path, meta: &std::fs::Metadata) -> Option<String> {
    type Entry = (u64, SystemTime, String);
    static SAMPLES: LazyLock<Mutex<HashMap<PathBuf, Entry>>> = LazyLock::new(Default::default);
    const MAX_ENTRIES: usize = 200_000;
    let samples = || SAMPLES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    let modified = meta.modified().ok()?;
    if let Some((size, time, sample)) = samples().get(path) {
        if *size == meta.len() && *time == modified {
            return Some(sample.clone());
        }
    }
    let sample = known::sample_of(path)?;
    let mut samples = samples();
    if samples.len() >= MAX_ENTRIES {
        samples.clear();
    }
    samples.insert(path.to_path_buf(), (meta.len(), modified, sample.clone()));
    Some(sample)
}

// ---- the overview ----

/// The plan with one page of its items: of `group_id`, or of the whole run, all or the failed ones. `limit` 0 gives the
/// overview alone.
pub fn page(
    conn: &Connection,
    run_id: i64,
    group_id: Option<&str>,
    failed_only: bool,
    offset: i64,
    limit: i64,
    running: &HashSet<i64>,
) -> Result<ImportPlanPage, ApiError> {
    let run = db::get_run(conn, run_id, running)?.ok_or_else(|| no_such_import(run_id))?;
    let (items, items_total) = db::page_items(conn, run_id, group_id, failed_only, offset, limit.min(MAX_PAGE))?;
    let destinations = db::selected_destinations(conn, run_id)?;
    let (library, second) = roots(&run);
    let folders = folder_tree(&destinations, library);
    let space = space(&destinations, library, second);
    let blockers = blockers(conn, &run, &space)?;
    let second_blockers = blockers.second.clone();
    let blockers = blockers.all();
    Ok(ImportPlanPage { groups: db::groups(conn, run_id)?, run, folders, space, blockers, second_blockers, items, items_total })
}

fn split_dest(dest_rel: &str) -> (&str, &str) {
    dest_rel.rsplit_once('/').unwrap_or(("", dest_rel))
}

fn folder_tree(destinations: &[db::Destination], library: Option<&Path>) -> Vec<ImportFolder> {
    let mut folders: BTreeMap<&str, (i64, i64)> = BTreeMap::new();
    for d in destinations {
        let (count, bytes) = folders.entry(split_dest(&d.dest_rel).0).or_default();
        *count += 1;
        *bytes += d.size;
    }
    folders
        .into_iter()
        .map(|(path, (count, bytes))| ImportFolder {
            path: path.to_string(),
            count,
            bytes,
            exists: library.is_some_and(|l| l.join(path).is_dir()),
        })
        .collect()
}

/// Bytes still to be written below `root`, of files as `(path below it, size)`. A file of that name and size is taken for
/// the same one, which is adopted, not written.
fn bytes_to_write<'d>(root: &Path, files: impl Iterator<Item = (&'d str, i64)>) -> i64 {
    let mut listings: HashMap<&str, Listing> = HashMap::new();
    files
        .filter(|(rel, size)| {
            let (folder, name) = split_dest(rel);
            let listing = listings.entry(folder).or_insert_with(|| {
                list_folder(&root.join(folder)).unwrap_or_else(|e| {
                    tracing::warn!(path = %root.join(folder).display(), error = %e, "library folder could not be listed");
                    Listing::new()
                })
            });
            let same_size = |e: &DiskEntry| {
                !e.is_dir && std::fs::metadata(root.join(folder).join(&e.name)).is_ok_and(|m| m.len() as i64 == *size)
            };
            !listing.get(&fold(name)).is_some_and(|there| there.iter().any(same_size))
        })
        .map(|(_, size)| size)
        .sum()
}

/// 1 %, at least 64 MB; nothing to write needs no room.
fn with_margin(bytes: i64) -> i64 {
    if bytes == 0 { 0 } else { bytes + (bytes / 100).max(64 * 1024 * 1024) }
}

fn space(destinations: &[db::Destination], library: Option<&Path>, second: Option<&Path>) -> ImportSpace {
    let library_bytes = match library {
        Some(l) => bytes_to_write(l, destinations.iter().filter(|d| !d.copied).map(|d| (d.dest_rel.as_str(), d.size))),
        None => destinations.iter().filter(|d| !d.copied).map(|d| d.size).sum(),
    };
    let required = with_margin(library_bytes);
    let free = library.and_then(free_at);
    let without = || destinations.iter().filter(|d| !d.second_copied);
    let second_required =
        second.map(|s| with_margin(bytes_to_write(s, without().map(|d| (d.second_rel.as_str(), d.size)))));
    let second_free = second.and_then(free_at);
    ImportSpace {
        required_bytes: required,
        free_bytes: free,
        second_required_bytes: second_required,
        second_free_bytes: second_free,
        ok: enough_space(
            (required, free),
            second_required.map(|r| (r, second_free)),
            library.zip(second).is_some_and(|(a, b)| same_volume(a, b)),
        ),
    }
}

/// `(required, free)` per destination; an unknown free space never says no.
fn enough_space(library: (i64, Option<i64>), second: Option<(i64, Option<i64>)>, one_volume: bool) -> bool {
    let fits = |required: i64, free: Option<i64>| free.is_none_or(|f| required <= f);
    match second {
        None => fits(library.0, library.1),
        Some((required, free)) if one_volume => fits(library.0 + required, library.1.or(free)),
        Some((required, free)) => fits(library.0, library.1) && fits(required, free),
    }
}

/// The nearest folder of `path` that exists, up to the top of its volume.
fn existing_part(path: &Path) -> Option<&Path> {
    nearest_existing_dir(path, path.ancestors().last()?)
}

pub(super) fn free_at(path: &Path) -> Option<i64> {
    #[cfg(test)]
    if let Some(told) = tests::FREE.with(|f| f.get()) {
        return told;
    }
    free_bytes(existing_part(path)?).map(|b| i64::try_from(b).unwrap_or(i64::MAX))
}

/// Whether two folders share one volume's free space. Not told apart = no.
#[cfg(unix)]
fn same_volume(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let device = |p: &Path| existing_part(p).and_then(|p| std::fs::metadata(p).ok()).map(|m| m.dev());
    device(a).is_some_and(|d| Some(d) == device(b))
}

/// Whether two folders share one volume's free space, by the volume's mount point: a drive letter does not tell (a
/// volume can be mounted in a folder).
#[cfg(windows)]
fn same_volume(a: &Path, b: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
    let mount_point = |p: &Path| -> Option<String> {
        let wide: Vec<u16> = existing_part(p)?.as_os_str().encode_wide().chain([0]).collect();
        let mut out = vec![0u16; wide.len().max(260)];
        // SAFETY: `wide` is a NUL-terminated UTF-16 string and `out` a buffer of the length passed, both alive across
        // the call.
        let ok = unsafe { GetVolumePathNameW(wide.as_ptr(), out.as_mut_ptr(), out.len() as u32) };
        if ok == 0 {
            tracing::warn!(path = %p.display(), error = %std::io::Error::last_os_error(), "volume of a folder unknown");
            return None;
        }
        let end = out.iter().position(|c| *c == 0)?;
        Some(String::from_utf16_lossy(&out[..end]).to_lowercase())
    };
    mount_point(a).is_some_and(|m| Some(m) == mount_point(b))
}

#[cfg(not(any(unix, windows)))]
fn same_volume(_a: &Path, _b: &Path) -> bool {
    false
}

// ---- what stands in the way ----

/// The folder without links and `\\?\`, as scan roots are stored; as given when it cannot be resolved.
pub(super) fn resolved(path: &Path) -> PathBuf {
    path.canonicalize().map(|c| normalize_path(&c)).unwrap_or_else(|_| path.to_path_buf())
}

/// `inner` is `outer` or below it, compared without case where the file system does.
pub(super) fn is_within(inner: &Path, outer: &Path) -> bool {
    let spelled = |p: &Path| {
        let p = resolved(p);
        if cfg!(any(windows, target_os = "macos")) {
            PathBuf::from(p.to_string_lossy().to_lowercase())
        } else {
            p
        }
    };
    spelled(inner).starts_with(spelled(outer))
}

fn overlap(a: &Path, b: &Path) -> bool {
    is_within(a, b) || is_within(b, a)
}

/// Why Import cannot start, in the user's words. Empty for a run that is past its review.
fn blockers(conn: &Connection, run: &ImportRun, space: &ImportSpace) -> Result<Blockers, ApiError> {
    match run.status {
        ImportRunStatus::Ready => start_blockers(conn, run, space),
        ImportRunStatus::Scanning => {
            Ok(Blockers { library: vec!["The source is still being read.".into()], second: Vec::new() })
        }
        _ => Ok(Blockers::default()),
    }
}

/// Reasons not to copy. Those of `second` are gone when no second copy is asked for.
#[derive(Default)]
struct Blockers {
    library: Vec<String>,
    second: Vec<String>,
}

impl Blockers {
    fn all(self) -> Vec<String> {
        self.library.into_iter().chain(self.second).collect()
    }
}

fn start_blockers(conn: &Connection, run: &ImportRun, space: &ImportSpace) -> Result<Blockers, ApiError> {
    let mut out = Vec::new();
    let source = Path::new(&run.source_path);
    if !source.is_dir() {
        out.push(format!("The source folder {} is not there.", run.source_path));
    }
    if run.counts.selected == 0 {
        out.push("No frames are ticked.".into());
    }
    match &run.options.library_path {
        None => out.push("Choose a library folder.".into()),
        Some(library) => out.extend(library_blockers(conn, library, source)?),
    }
    let (library, second) = roots(run);
    let mut for_second = match second {
        Some(second) => second_blockers(conn, second, library, source)?,
        None => Vec::new(),
    };
    if !space.ok {
        let library_fits = space.free_bytes.is_none_or(|free| space.required_bytes <= free);
        if library_fits { &mut for_second } else { &mut out }.push(no_room(space));
    }
    Ok(Blockers { library: out, second: for_second })
}

/// Why `second` cannot take the second copies, but for the space.
pub(super) fn second_blockers(
    conn: &Connection,
    second: &Path,
    library: Option<&Path>,
    source: &Path,
) -> Result<Vec<String>, ApiError> {
    let mut out = Vec::new();
    if !second.is_dir() {
        out.push(format!("The folder for the second copy, {}, is not there.", second.display()));
    }
    if overlap(second, source) {
        out.push("The second copy and the source cannot be inside each other.".into());
    }
    if library.is_some_and(|l| overlap(second, l)) {
        // The library is, or becomes, a monitored folder: one sentence is enough.
        out.push("The second copy and the library cannot be inside each other.".into());
        return Ok(out);
    }
    let watched = crate::db::get_scan_roots(conn)?.into_iter().map(|r| r.path).chain(resolve_calibration_library_dir(conn)?);
    for root in watched {
        if is_within(second, Path::new(&root)) {
            out.push(format!(
                "The second copy cannot be inside {root}, which Athenaeum watches: every frame would be in the catalog twice."
            ));
        } else if is_within(Path::new(&root), second) {
            out.push(format!(
                "The folder for the second copy contains {root}, which Athenaeum watches. Choose a folder beside it."
            ));
        } else {
            continue;
        }
        break;
    }
    Ok(out)
}

fn no_room(space: &ImportSpace) -> String {
    let side = |place: &str, required: i64, free: Option<i64>| {
        let free = free.map_or("an unknown amount".into(), human_bytes);
        format!("the {place} needs {} and has {free}", human_bytes(required))
    };
    let mut sides = vec![side("library", space.required_bytes, space.free_bytes)];
    if let Some(required) = space.second_required_bytes {
        sides.push(side("second copy", required, space.second_free_bytes));
    }
    format!("There is not enough free space for the ticked frames: {}.", sides.join(", "))
}

pub(super) fn human_bytes(bytes: i64) -> String {
    crate::export::data_collector::format_bytes_human(bytes.max(0) as u64)
}

pub(super) fn library_blockers(conn: &Connection, library: &str, source: &Path) -> Result<Vec<String>, ApiError> {
    let path = Path::new(library);
    let mut out = Vec::new();
    if !path.is_dir() {
        out.push(format!("The library folder {library} is not there."));
    }
    if overlap(path, source) {
        out.push("The source and the library cannot be inside each other.".into());
    }
    let roots = crate::db::get_scan_roots(conn)?;
    let special = roots
        .iter()
        .filter(|r| SPECIAL_ROOT_KINDS.contains(&r.kind.as_str()))
        .map(|r| r.path.clone())
        .chain(resolve_calibration_library_dir(conn)?)
        .find(|root| is_within(path, Path::new(root)));
    if let Some(root) = special {
        out.push(format!("{root} has its own use in Athenaeum and cannot be the library."));
    } else if !roots.iter().any(|r| is_within(path, Path::new(&r.path))) {
        // It would be added as a monitored folder, and those cannot nest.
        if let Some(inner) = roots.iter().find(|r| is_within(Path::new(&r.path), path)) {
            out.push(format!("The library contains the monitored folder {}. Choose that folder or one inside it.", inner.path));
        }
    }
    Ok(out)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    thread_local! {
        /// What [`free_at`] answers on this thread instead of asking the drive.
        pub(in crate::import) static FREE: std::cell::Cell<Option<Option<i64>>> = const { std::cell::Cell::new(None) };
    }

    #[test]
    fn free_space_is_judged_per_volume() {
        assert!(enough_space((10, Some(10)), None, false));
        assert!(!enough_space((11, Some(10)), None, false));
        // Two copies on one volume must fit together; on two, each on its own.
        assert!(!enough_space((6, Some(10)), Some((6, Some(10))), true));
        assert!(enough_space((6, Some(10)), Some((6, Some(10))), false));
        assert!(!enough_space((6, Some(10)), Some((6, Some(5))), false));
        // Unknown does not block, and does not hide the side that is known.
        assert!(enough_space((6, None), Some((6, None)), true));
        assert!(!enough_space((6, None), Some((6, Some(5))), false));
    }

    #[test]
    fn the_margin_is_a_hundredth_and_at_least_64_mb() {
        const MB: i64 = 1024 * 1024;
        assert_eq!(with_margin(0), 0);
        assert_eq!(with_margin(MB), 65 * MB);
        assert_eq!(with_margin(100_000 * MB), 101_000 * MB);
    }

    #[test]
    fn folders_of_one_temp_dir_share_a_volume_even_before_they_exist() {
        let dir = tempfile::tempdir().unwrap();
        assert!(same_volume(&dir.path().join("a/b"), dir.path()));
        assert!(free_at(&dir.path().join("a/b")).is_some());
    }
}
