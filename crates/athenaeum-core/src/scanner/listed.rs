//! The scanner's list entry: catalogs exactly the files it is given, through the file pass and the follow-on work of a
//! normal scan of their root, without walking it. Import catalogs what it copied with it.

use super::*;
use crate::models::FrameMetadataEdits;
use rusqlite::{Transaction, TransactionBehavior};
use std::collections::{HashMap, HashSet};
use std::path::Component;

/// One file to catalog, with what the user corrected about it.
#[derive(Debug, Clone)]
pub(crate) struct ListedFile {
    pub path: PathBuf,
    pub correction: FrameCorrection,
}

/// Values that replace what the header says, in the catalog only. `None` = not corrected.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct FrameCorrection {
    pub image_type: Option<ImageType>,
    pub object: Option<String>,
    pub filter: Option<String>,
    pub instrume: Option<String>,
}

/// The catalog row of a listed file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ListedRow {
    pub file_id: i64,
    pub frame_id: i64,
}

pub(crate) struct ListedScan {
    pub result: ScanResult,
    /// One entry per given file, in the order given. `None` = the file is not in the catalog; `result.errors` says
    /// why, unless the scan was cancelled (then every entry is `None`).
    pub rows: Vec<Option<ListedRow>>,
}

/// Catalogs exactly `files`, all of one scan root. The root's own flags and the catalog's FITS keyword rules apply, the
/// inserts are one transaction, and the calibration sets and the duplicate caches are built once for the whole list.
///
/// Refused with a line in `errors`: a file outside the root or under a folder the walkers prune, a zip, any other
/// non-frame file, a file that is not there, and every file of a Collaboration root (that root is reconciled as a whole,
/// so a partial list would unlist the rest of it).
///
/// Corrections are the app's own metadata edit (`db::bulk_update_frame_metadata`), saved after the inserts and before
/// calibration grouping, so no set is ever built from a type the user corrected. A row that already carries its
/// correction is not edited again: the edit unlinks a frame from its sets. Then every listed calibration frame that is
/// in no set is grouped, which also covers a row the folder monitor cataloged first and a run that died half-way.
///
/// Nothing is registered in `active_scans`, and the root's `last_scan` and stored scan errors stay as they are: the
/// caller holds the root's handle for longer than this call. `scan-progress` and one `scan-complete` go to `emitter`.
pub(crate) fn scan_listed_files(
    conn: &Connection,
    emitter: &dyn ProgressEmitter,
    root_path: &Path,
    root_id: i64,
    unique_camera: bool,
    files: &[ListedFile],
    cancel_flag: Arc<AtomicBool>,
) -> ListedScan {
    let _span = tracing::info_span!("scan", root_id).entered();
    tracing::info!(count = files.len(), "scanning listed files");
    let emitter = ListedEmitter { inner: emitter, hold_complete: false };
    let mut result = ScanResult::default();

    let refusal = match is_collaboration_root(conn, root_id) {
        Ok(false) => None,
        Ok(true) => Some("Files cannot be cataloged one by one in the Collaboration folder".to_string()),
        Err(e) => Some(format!("Failed to read the scan root kind: {e:#}")),
    };
    if let Some(refusal) = refusal {
        tracing::error!(error = %refusal, "listed files not scanned");
        result.errors.push(refusal);
        emit_scan_complete(&emitter, root_id, &result);
        return ListedScan { result, rows: vec![None; files.len()] };
    }

    // `resolved[i]` = the catalog's path of `files[i]`, `None` when it was refused. A file listed twice is one file, with
    // the correction of its first entry.
    let real_root = std::fs::canonicalize(root_path).ok();
    let mut resolved: Vec<Option<String>> = Vec::with_capacity(files.len());
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut corrections: HashMap<String, &FrameCorrection> = HashMap::new();
    for file in files {
        let path = resolve_listed(root_path, real_root.as_deref(), &file.path)
            .and_then(|p| Ok((path_to_utf8(&p).map_err(|e| e.to_string())?, p)));
        match path {
            Ok((key, path)) => {
                if !corrections.contains_key(&key) {
                    corrections.insert(key.clone(), &file.correction);
                    paths.push(path);
                }
                resolved.push(Some(key));
            }
            Err(reason) => {
                tracing::warn!(path = %file.path.display(), reason = %reason, "listed file refused");
                result.errors.push(format!("{}: {reason}", file.path.display()));
                resolved.push(None);
            }
        }
    }
    result.files_found = paths.len();

    // The file pass reports a scan with nothing new as complete; here the corrections and the grouping still follow.
    let rules = crate::header_fallbacks::load_for_scan(conn);
    let file_pass = catalog_found_files(
        root_path,
        root_id,
        conn,
        &ListedEmitter { inner: emitter.inner, hold_complete: true },
        cancel_flag.clone(),
        unique_camera,
        &rules,
        paths,
        Vec::new(),
        result,
    );
    let mut pending = match file_pass {
        ParallelScan::ZipsPending(pending) => *pending,
        ParallelScan::Done(result) if result.cancelled => {
            emit_scan_complete(&emitter, root_id, &result);
            return ListedScan { result, rows: vec![None; files.len()] };
        }
        ParallelScan::Done(result) => PendingZips {
            result,
            zips: Vec::new(),
            root_id,
            unique_camera,
            rules,
            total_new: 0,
            lights_count: 0,
            flat_frame_ids: Vec::new(),
            dark_frame_ids: Vec::new(),
            bias_frame_ids: Vec::new(),
            darkflat_frame_ids: Vec::new(),
            master_dark_ids: Vec::new(),
            master_flat_ids: Vec::new(),
            master_bias_ids: Vec::new(),
            master_darkflat_ids: Vec::new(),
            new_file_ids: Vec::new(),
        },
    };

    let keys: Vec<&str> = resolved.iter().flatten().map(String::as_str).collect();
    let rows = match correct_rows(conn, root_id, unique_camera, &keys, &corrections, &mut pending) {
        Ok(rows) => rows,
        Err(e) => {
            tracing::error!(error = %format!("{e:#}"), "reading the listed files back failed");
            pending.result.errors.push(format!("Failed to read the listed files back: {e:#}"));
            HashMap::new()
        }
    };
    group_by_stored_type(&rows, &mut pending);

    // The file pass drops the app's own products without a word; a listed file is always accounted for.
    let mut reported: HashSet<&str> = HashSet::new();
    for key in keys {
        if !rows.contains_key(key)
            && reported.insert(key)
            && !pending.result.errors.iter().any(|e| e.starts_with(key))
        {
            tracing::warn!(path = %key, "listed file is not in the catalog");
            pending.result.errors.push(format!("{key}: not added to the catalog (a file the app itself makes is skipped)"));
        }
    }

    let result = finish_zip_pass(conn, &emitter, cancel_flag, pending);
    let rows = resolved
        .iter()
        .map(|key| key.as_ref().and_then(|k| rows.get(k)).map(|r| ListedRow { file_id: r.file_id, frame_id: r.frame_id }))
        .collect();
    ListedScan { result, rows }
}

/// Passes events on, except `scan-complete` while `hold_complete` is set.
struct ListedEmitter<'a> {
    inner: &'a dyn ProgressEmitter,
    hold_complete: bool,
}

impl ProgressEmitter for ListedEmitter<'_> {
    fn emit_json(&self, event_name: &str, payload: serde_json::Value) {
        if !(self.hold_complete && event_name == "scan-complete") {
            self.inner.emit_json(event_name, payload);
        }
    }
}

/// The path a walk of `root_path` would give for `path`, or why the file is refused. `files.path` is compared as text,
/// so another separator or, on a case-insensitive disk, another case would make a second row of the same file.
fn resolve_listed(root_path: &Path, real_root: Option<&Path>, path: &Path) -> Result<PathBuf, String> {
    let rel = path.strip_prefix(root_path).map_err(|_| "not inside the scan folder".to_string())?;
    let mut parts = PathBuf::new();
    for part in rel.components() {
        match part {
            Component::Normal(name) => parts.push(name),
            _ => return Err("not a plain path inside the scan folder".to_string()),
        }
    }
    let pruned = |c: Component<'_>| {
        c.as_os_str() == APP_METADATA_DIR || APP_TEMP_DIRS.iter().any(|d| c.as_os_str() == *d)
    };
    if parts.parent().is_some_and(|dir| dir.components().any(pruned)) {
        return Err("inside one of the app's own folders".to_string());
    }
    if is_zip_file(&parts) {
        return Err("a zip is not a frame file".to_string());
    }
    if !is_frame_file(&parts) {
        return Err("not a FITS or XISF file".to_string());
    }
    let full = root_path.join(&parts);
    let meta = std::fs::metadata(&full).map_err(|e| format!("cannot be read: {e}"))?;
    if !meta.is_file() {
        return Err("not a file".to_string());
    }
    let on_disk = real_root.and_then(|real_root| {
        let real = std::fs::canonicalize(&full).ok()?;
        let real_rel = real.strip_prefix(real_root).ok()?;
        // Anything but a difference of case is a link: a walk keeps the link's own name.
        (real_rel.to_str()?.to_lowercase() == parts.to_str()?.to_lowercase()).then(|| root_path.join(real_rel))
    });
    Ok(on_disk.unwrap_or(full))
}

/// A listed file's row as the catalog holds it now.
struct StoredFrame {
    file_id: i64,
    frame_id: i64,
    imagetyp: Option<String>,
    object: Option<String>,
    filter: Option<String>,
    instrume: Option<String>,
    in_calibration_set: bool,
    /// The user's correction could not be saved: the frame must not be grouped by the values it still has.
    uncorrected: bool,
}

impl StoredFrame {
    fn carries(&self, want: &FrameCorrection) -> bool {
        let same = |want: &Option<String>, have: &Option<String>| want.is_none() || want == have;
        want.image_type.as_ref().is_none_or(|t| self.imagetyp.as_deref() == Some(format!("{t:?}").as_str()))
            && same(&want.object, &self.object)
            && same(&want.filter, &self.filter)
            && same(&want.instrume, &self.instrume)
    }

    fn is_light(&self) -> bool {
        self.imagetyp.as_deref() == Some("Light")
    }
}

fn read_rows(conn: &Connection, paths: &[&str]) -> anyhow::Result<HashMap<String, StoredFrame>> {
    let mut rows = HashMap::with_capacity(paths.len());
    for chunk in paths.chunks(crate::db::MAX_BIND_PARAMS) {
        let mut stmt = conn.prepare(&format!(
            "SELECT f.path, f.id, fr.id, fr.imagetyp, fr.object, fr.filter, fr.instrume,
                    EXISTS(SELECT 1 FROM calibration_set_frames csf WHERE csf.frame_id = fr.id)
             FROM files f INNER JOIN frames fr ON fr.file_id = f.id
             WHERE f.path IN ({})",
            crate::db::bind_placeholders(chunk.len())
        ))?;
        let found = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), |r| {
            Ok((
                r.get::<_, String>(0)?,
                StoredFrame {
                    file_id: r.get(1)?,
                    frame_id: r.get(2)?,
                    imagetyp: r.get(3)?,
                    object: r.get(4)?,
                    filter: r.get(5)?,
                    instrume: r.get(6)?,
                    in_calibration_set: r.get(7)?,
                    uncorrected: false,
                },
            ))
        })?;
        for row in found {
            let (path, row) = row?;
            rows.insert(path, row);
        }
    }
    Ok(rows)
}

/// Saves the corrections the listed rows do not carry yet, all or none, and returns the rows as stored afterwards.
fn correct_rows(
    conn: &Connection,
    root_id: i64,
    unique_camera: bool,
    paths: &[&str],
    corrections: &HashMap<String, &FrameCorrection>,
    pending: &mut PendingZips,
) -> anyhow::Result<HashMap<String, StoredFrame>> {
    let mut before = read_rows(conn, paths)?;
    // Few distinct corrections, each on many frames.
    let mut edits: Vec<(FrameCorrection, Vec<i64>)> = Vec::new();
    let mut edited: Vec<String> = Vec::new();
    for (path, row) in &before {
        let Some(want) = corrections.get(path) else { continue };
        // With the root's suffix: a camera stored without it is renamed by the next scan, which then deletes every
        // calibration set of the root (`reconcile_unique_camera_instrume`).
        let want = FrameCorrection {
            instrume: instrume_for_scan(want.instrume.clone(), unique_camera, root_id),
            ..(*want).clone()
        };
        if row.carries(&want) {
            continue;
        }
        edited.push(path.clone());
        match edits.iter_mut().find(|(e, _)| *e == want) {
            Some((_, ids)) => ids.push(row.frame_id),
            None => edits.push((want, vec![row.frame_id])),
        }
    }
    if edits.is_empty() {
        return Ok(before);
    }

    if let Err(e) = save_corrections(conn, &edits) {
        tracing::error!(count = edited.len(), error = %format!("{e:#}"), "saving corrections failed");
        for path in edited {
            pending.result.errors.push(format!("{path}: the correction could not be saved: {e:#}"));
            if let Some(row) = before.get_mut(&path) {
                row.uncorrected = true;
            }
        }
        return Ok(before);
    }
    tracing::info!(count = edited.len(), "corrections saved");

    let after = read_rows(conn, paths)?;
    let new_files: HashSet<i64> = pending.new_file_ids.iter().copied().collect();
    for path in &edited {
        let (Some(was), Some(is)) = (before.get(path), after.get(path)) else { continue };
        if new_files.contains(&is.file_id) {
            pending.lights_count = pending.lights_count + usize::from(is.is_light()) - usize::from(was.is_light());
        }
    }
    // The type decides which duplicate key a frame is grouped under.
    pending.total_new = pending.total_new.max(edited.len());
    Ok(after)
}

fn save_corrections(conn: &Connection, edits: &[(FrameCorrection, Vec<i64>)]) -> anyhow::Result<()> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    for (want, frame_ids) in edits {
        let edit = FrameMetadataEdits {
            imagetyp: want.image_type.as_ref().map(|t| Some(format!("{t:?}"))),
            object: want.object.clone().map(Some),
            filter: want.filter.clone().map(Some),
            instrume: want.instrume.clone().map(Some),
            ..Default::default()
        };
        crate::db::bulk_update_frame_metadata(&tx, frame_ids, &edit)?;
    }
    tx.commit()?;
    Ok(())
}

/// Replaces the header-typed id lists of the file pass by the listed calibration frames that are in no set, under the
/// type the catalog holds. Ids ascending, as the inserts give them.
fn group_by_stored_type(rows: &HashMap<String, StoredFrame>, pending: &mut PendingZips) {
    let of = |image_type: ImageType| {
        let name = format!("{image_type:?}");
        let mut ids: Vec<i64> = rows
            .values()
            .filter(|r| !r.in_calibration_set && !r.uncorrected && r.imagetyp.as_deref() == Some(name.as_str()))
            .map(|r| r.frame_id)
            .collect();
        ids.sort_unstable();
        ids
    };
    pending.flat_frame_ids = of(ImageType::Flat);
    pending.dark_frame_ids = of(ImageType::Dark);
    pending.bias_frame_ids = of(ImageType::Bias);
    pending.darkflat_frame_ids = of(ImageType::DarkFlat);
    pending.master_dark_ids = of(ImageType::MasterDark);
    pending.master_flat_ids = of(ImageType::MasterFlat);
    pending.master_bias_ids = of(ImageType::MasterBias);
    pending.master_darkflat_ids = of(ImageType::MasterDarkFlat);
}

#[cfg(test)]
#[path = "listed_tests.rs"]
mod tests;
