//! The catalog step of a run: the library folder is one the catalog scans, no other scan works on it, and the placed
//! files are cataloged with one pass of the app's scanner.

use super::active::ActiveImport;
use super::models::*;
use super::run::Steps;
use super::{copy, db, plan};
use crate::api::scan_roots::add_scan_root;
use crate::api::PathPolicy;
use crate::db::SavepointGuard;
use crate::duplicates::backfill::disk_matches_row;
use crate::scanner::{scan_listed_files, FrameCorrection, ListedFile};
use crate::services::{ScanHandle, ServiceContext};
use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const ASK_AGAIN: Duration = Duration::from_millis(200);

/// The scan root the library folder is, or is inside of.
pub(super) struct Root {
    id: i64,
    path: PathBuf,
    unique_camera: bool,
}

/// Find the library's scan root, or make one. The rules for a library folder are asked again: the roots may have
/// changed since the review. The inner `Err` is why it cannot be the library now, in the user's words.
pub(super) fn cover(ctx: &ServiceContext, run: &ImportRun) -> Result<std::result::Result<Root, String>> {
    let library = run.options.library_path.as_deref().context("the import has no library folder")?;
    {
        let conn = crate::api::db(ctx)?.conn();
        let blockers = plan::library_blockers(&conn, library, Path::new(&run.source_path))?;
        if !blockers.is_empty() {
            tracing::warn!(run_id = run.id, reasons = %blockers.join(" "), "import library cannot be used");
            return Ok(Err(blockers.join(" ")));
        }
        let roots = crate::db::get_scan_roots(&conn)?;
        if let Some(r) = roots.into_iter().find(|r| plan::is_within(Path::new(library), Path::new(&r.path))) {
            let id = r.id.context("a stored scan root has no id")?;
            return Ok(Ok(Root { id, path: r.path.into(), unique_camera: r.unique_camera }));
        }
    }
    match add_scan_root(ctx, library.to_string(), &PathPolicy::AllowAll, None) {
        Ok(r) => {
            let id = r.id.context("a new scan root has no id")?;
            Ok(Ok(Root { id, path: r.path.into(), unique_camera: r.unique_camera }))
        }
        Err(e) => {
            tracing::error!(run_id = run.id, path = library, error = %e, "import library could not be added as a scan root");
            Ok(Err(format!("The library folder {library} could not be added to the folders Athenaeum watches: {e}")))
        }
    }
}

/// The root's place in `active_scans`: while it is held the folder monitor passes the root over and a manual scan is
/// refused, so neither catalogs half an import. Dropping it gives the root back.
pub(super) struct Held<'a> {
    ctx: &'a ServiceContext,
    root_id: i64,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.ctx.active_scans.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.root_id);
    }
}

/// Take the root, after the scan that has it now. `None`: cancelled while waiting. The handle carries the import's own
/// cancel flag: cancelling the scan of the root cancels the import, which still catalogs what it placed.
pub(super) fn hold<'a>(
    ctx: &'a ServiceContext,
    root: &Root,
    active: &ActiveImport,
    waiting: impl Fn(),
) -> Option<Held<'a>> {
    let cancel = active.cancel_handle();
    let mut waited = false;
    loop {
        {
            let mut scans = ctx.active_scans.lock().unwrap_or_else(|e| e.into_inner());
            if let std::collections::hash_map::Entry::Vacant(free) = scans.entry(root.id) {
                free.insert(ScanHandle { root_id: root.id, cancel_flag: cancel });
                return Some(Held { ctx, root_id: root.id });
            }
        }
        if cancel.load(Ordering::SeqCst) {
            return None;
        }
        if !waited {
            tracing::info!(root_id = root.id, "import waits for a scan of its library");
            waited = true;
        }
        waiting();
        std::thread::sleep(ASK_AGAIN);
    }
}

/// Catalog every placed file of the run that is not cataloged yet: one list scan, then each item learns its row. Runs
/// to its end whatever is cancelled meanwhile. The outer `Ok(Err(why))`: nothing could be cataloged now. The strings of
/// `Ok(Ok(…))` are scan errors that belong to no item; those of an item are stored with it.
pub(super) fn catalog(
    ctx: &ServiceContext,
    run: &ImportRun,
    held: Option<Held<'_>>,
    active: &ActiveImport,
    steps: &Steps<'_>,
) -> Result<std::result::Result<Vec<String>, String>> {
    let database = crate::api::db(ctx)?;
    let items: Vec<ImportItem> = db::load_items(&database.conn(), run.id)?
        .into_iter()
        .filter(|i| i.copy_status == ImportCopyStatus::Placed)
        .collect();
    if items.is_empty() {
        return Ok(Ok(Vec::new()));
    }
    // Asked again: the root may have been removed while the files were copied.
    let root = match cover(ctx, run)? {
        Ok(root) => root,
        Err(why) => return Ok(Err(why)),
    };
    let held = match held.filter(|h| h.root_id == root.id) {
        Some(held) => Some(held),
        None => hold(ctx, &root, active, || steps.tell(0, 0, WAITING)),
    };
    let Some(_held) = held else {
        return Ok(Err("Another scan of the library folder was running.".into()));
    };

    let conn = database.conn();
    db::set_phase(&conn, run.id, ImportRunStatus::Cataloging)?;
    steps.tell(0, items.len() as i64, "");
    let library = inside(&root.path, Path::new(run.options.library_path.as_deref().unwrap_or_default()));
    let files: Vec<ListedFile> = items
        .iter()
        .map(|i| {
            let path = copy::library_path(&library, i).context("a placed file has no destination")?;
            Ok(ListedFile { path, correction: correction(i) })
        })
        .collect::<Result<_>>()?;
    // A flag of its own: neither a cancelled import nor `cancel_scan` on the root leaves a placed file out.
    let never = Arc::new(AtomicBool::new(false));
    let passes = &["processing", "inserting"];
    let relay = steps.relay("scan-progress", "scan-complete", "").in_passes(passes, items.len() as i64);
    let scan = scan_listed_files(&conn, &relay, &root.path, root.id, root.unique_camera, &files, never);
    fault!(ListScanned, &root.path)?;

    let mut errors: Vec<Option<String>> = scan.result.errors.into_iter().map(Some).collect();
    let mut stored = Vec::with_capacity(items.len());
    for ((item, file), row) in items.iter().zip(&files).zip(&scan.rows) {
        let remark = take_errors_of(&file.path, &mut errors);
        let known_time = match row {
            Some(row) => stored_time(&conn, row.file_id)?.filter(|t| disk_matches_row(&file.path, item.size, t)),
            None => None,
        };
        stored.push((item, row, remark, known_time));
    }
    let tx = SavepointGuard::new(&conn, "import_store_catalog")?;
    let mut refused = 0;
    for (item, row, remark, known_time) in stored {
        match row {
            Some(row) => {
                db::set_cataloged(&conn, item.id, row.file_id, remark.as_deref())?;
                if known_time.is_some() {
                    describe(&conn, row.file_id, item)?;
                }
            }
            None => {
                refused += 1;
                let why = remark.unwrap_or_else(|| "the scan gave no reason".into());
                tracing::warn!(run_id = run.id, path = %item.rel_path, error = %why, "import copy is not in the catalog");
                db::set_refused(&conn, item.id, &why)?;
            }
        }
    }
    tx.commit()?;
    tracing::info!(run_id = run.id, count = items.len() - refused, refused, "import cataloged");
    fault!(CatalogStored, &root.path)?;
    Ok(Ok(errors.into_iter().flatten().collect()))
}

pub(super) const WAITING: &str = "Waiting for a scan of the library folder to finish";

/// The library as the scan of `root` spells it: `files.path` is compared as text.
fn inside(root: &Path, library: &Path) -> PathBuf {
    let depth = plan::resolved(root).components().count();
    let below: PathBuf = plan::resolved(library).components().skip(depth).collect();
    if below.as_os_str().is_empty() { root.to_path_buf() } else { root.join(below) }
}

fn correction(item: &ImportItem) -> FrameCorrection {
    FrameCorrection {
        image_type: item.edit_type.clone(),
        object: item.edit_object.clone(),
        filter: item.edit_filter.clone(),
        instrume: item.edit_instrume.clone(),
    }
}

/// Take the scan's lines about this file out of `errors`, without the path they begin with.
fn take_errors_of(path: &Path, errors: &mut [Option<String>]) -> Option<String> {
    let start = format!("{}: ", path.display()).to_lowercase();
    let mine: Vec<String> = errors
        .iter_mut()
        .filter(|e| e.as_deref().is_some_and(|e| e.to_lowercase().starts_with(&start)))
        .filter_map(|e| e.take().map(|line| line.chars().skip(start.chars().count()).collect()))
        .collect();
    (!mine.is_empty()).then(|| mine.join("; "))
}

fn stored_time(conn: &Connection, file_id: i64) -> Result<Option<String>> {
    Ok(conn.query_row("SELECT modified_at FROM files WHERE id = ?1", [file_id], |r| r.get(0))?)
}

/// What the copy knows about the file for certain, on a row whose time is the file's. The scanner's move rule gives a
/// new file the row of a frame with the same header whose file is gone, and leaves that row's name, size and hashes as
/// they were; two bias frames can share a header, so those may be another image's.
fn describe(conn: &Connection, file_id: i64, item: &ImportItem) -> Result<()> {
    let name = item.dest_rel.as_deref().and_then(|d| d.rsplit('/').next()).context("a placed file has no name")?;
    conn.execute(
        "UPDATE files SET filename = ?2, size = ?3, content_hash = ?4 WHERE id = ?1",
        params![file_id, name, item.size, item.sample_hash],
    )?;
    if let Some(hash) = &item.full_hash {
        crate::db::bank_strong_hash(conn, file_id, hash)?;
    }
    Ok(())
}
