//! Reads and writes of `import_runs` and `import_items`.

use super::models::*;
use super::night;
use crate::db::{json_list, SavepointGuard};
use crate::models::{FileFormat, ImageType};
use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, Utc};
use rusqlite::{named_params, params, Connection, OptionalExtension, Row};
use std::collections::{BTreeMap, HashSet};

pub fn create_tables(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS import_runs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            source_path TEXT NOT NULL,
            library_path TEXT,
            second_copy_path TEXT,
            options TEXT NOT NULL,
            status TEXT NOT NULL,
            error TEXT,
            summary TEXT,
            other_files TEXT NOT NULL DEFAULT '{}',
            source_errors TEXT NOT NULL DEFAULT '[]',
            created_at TEXT NOT NULL,
            started_at TEXT,
            finished_at TEXT
         );
         -- `known_file_id` and `file_id` name `files` rows without a foreign key: an import remembers what it copied
         -- after the catalog row is gone (`known` = `imported_before`).
         CREATE TABLE IF NOT EXISTS import_items (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            run_id INTEGER NOT NULL REFERENCES import_runs(id) ON DELETE CASCADE,
            source_path TEXT NOT NULL,
            rel_path TEXT NOT NULL,
            file_name TEXT NOT NULL,
            size INTEGER NOT NULL,
            modified_at TEXT NOT NULL,
            format TEXT NOT NULL,
            header_fingerprint TEXT,
            sample_hash TEXT,
            image_type TEXT,
            object TEXT,
            filter TEXT,
            instrume TEXT,
            telescop TEXT,
            exptime REAL,
            gain REAL,
            offset REAL,
            binning TEXT,
            ccd_temp REAL,
            set_temp REAL,
            date_obs TEXT,
            date_loc TEXT,
            night TEXT,
            edit_type TEXT,
            edit_object TEXT,
            edit_filter TEXT,
            edit_instrume TEXT,
            suggested_type TEXT,
            review_reasons TEXT NOT NULL DEFAULT '[]',
            reviewed INTEGER NOT NULL DEFAULT 0,
            known TEXT NOT NULL DEFAULT 'new',
            known_file_id INTEGER,
            selected INTEGER NOT NULL DEFAULT 0,
            dest_rel TEXT,
            copy_status TEXT NOT NULL DEFAULT 'pending',
            full_hash TEXT,
            second_status TEXT,
            file_id INTEGER,
            error TEXT,
            second_error TEXT,
            -- The follow-up of a run that ended took this frame in: a later retry of failed files leaves alone what the
            -- user has done with it since.
            followed_up INTEGER NOT NULL DEFAULT 0,
            updated_at TEXT NOT NULL,
            UNIQUE(run_id, source_path)
         );
         CREATE INDEX IF NOT EXISTS idx_import_items_run_status ON import_items(run_id, copy_status);
         CREATE INDEX IF NOT EXISTS idx_import_items_fingerprint ON import_items(header_fingerprint);
         CREATE INDEX IF NOT EXISTS idx_import_items_full_hash ON import_items(full_hash);",
    )?;
    // A catalog opened by a build between the tables and their first use.
    let has_followed_up: bool = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('import_items') WHERE name = 'followed_up'",
        [],
        |r| r.get(0),
    )?;
    if !has_followed_up {
        conn.execute("ALTER TABLE import_items ADD COLUMN followed_up INTEGER NOT NULL DEFAULT 0", [])?;
    }
    Ok(())
}

pub(crate) fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// An item whose copy reached its real name.
const COPIED: &str = "copy_status IN ('placed', 'cataloged')";

/// `ImportItem::needs_review` and the sections, in SQL.
const SECTION: &str = "CASE WHEN known != 'new' THEN 'known'
     WHEN reviewed = 0 AND review_reasons != '[]' THEN 'review' ELSE 'new' END";

/// `ImportItem::can_be_ticked`, in SQL.
const TICKABLE: &str = r#"(known != 'app_output' AND review_reasons NOT LIKE '%"unreadable"%')"#;

/// The type, target and filter a group shows. A calibration frame's target, and a dark's or bias's filter, are what
/// happened to be set in the capture program: grouping by them would only split one set of frames.
const GROUP_TYPE: &str = "COALESCE(edit_type, image_type)";
const GROUP_TARGET: &str = "CASE WHEN COALESCE(edit_type, image_type, 'Light') IN ('Light', 'MasterLight')
     THEN COALESCE(edit_object, object) END";
const GROUP_FILTER: &str = "CASE WHEN COALESCE(edit_type, image_type, 'Light') IN ('Light', 'Flat', 'MasterLight', 'MasterFlat')
     THEN COALESCE(edit_filter, filter) END";

// ---- runs ----

/// Insert a run that is being scanned; returns its id.
pub fn insert_run(conn: &Connection, source_path: &str, options: &ImportOptions) -> Result<i64> {
    conn.execute(
        "INSERT INTO import_runs (source_path, library_path, second_copy_path, options, status, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            source_path,
            options.library_path,
            options.second_copy_path,
            serde_json::to_string(options)?,
            ImportRunStatus::Scanning,
            now(),
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Delete earlier runs that never copied anything, except the ones a worker is on (`running`).
pub fn delete_uncopied_runs(conn: &Connection, running: &HashSet<i64>) -> Result<usize> {
    let running: Vec<i64> = running.iter().copied().collect();
    Ok(conn.execute(
        &format!(
            "DELETE FROM import_runs
             WHERE status IN ('scanning', 'ready', 'failed', 'cancelled')
               AND id NOT IN (SELECT value FROM json_each(?1))
               AND NOT EXISTS (SELECT 1 FROM import_items i WHERE i.run_id = import_runs.id AND i.{COPIED})"
        ),
        [json_list(&running)],
    )?)
}

/// The stored status, not corrected for a worker that is gone.
pub fn stored_status(conn: &Connection, run_id: i64) -> Result<Option<ImportRunStatus>> {
    Ok(conn.query_row("SELECT status FROM import_runs WHERE id = ?1", [run_id], |r| r.get(0)).optional()?)
}

pub fn load_options(conn: &Connection, run_id: i64) -> Result<Option<ImportOptions>> {
    let json: Option<String> =
        conn.query_row("SELECT options FROM import_runs WHERE id = ?1", [run_id], |r| r.get(0)).optional()?;
    json.map(|j| serde_json::from_str(&j).context("the stored options of the import do not decode")).transpose()
}

pub fn update_options(conn: &Connection, run_id: i64, options: &ImportOptions) -> Result<()> {
    conn.execute(
        "UPDATE import_runs SET library_path = ?2, second_copy_path = ?3, options = ?4 WHERE id = ?1",
        params![run_id, options.library_path, options.second_copy_path, serde_json::to_string(options)?],
    )?;
    Ok(())
}

/// Cancel a run no worker is on and that never started copying. `false` when its status is another one by now.
pub fn cancel_unstarted(conn: &Connection, run_id: i64) -> Result<bool> {
    let changed = conn.execute(
        "UPDATE import_runs SET status = 'cancelled', error = NULL, finished_at = ?2
         WHERE id = ?1 AND status IN ('scanning', 'ready')",
        params![run_id, now()],
    )?;
    Ok(changed == 1)
}

/// The worker of a run broke down and left it in an active state: store why. A copy becomes `interrupted`. A source
/// read keeps `scanning`, which reads as interrupted without a worker, cannot be resumed and goes with the next read.
pub fn break_off(conn: &Connection, run_id: i64, error: &str) -> Result<()> {
    conn.execute(
        "UPDATE import_runs SET status = CASE status WHEN 'scanning' THEN status ELSE 'interrupted' END, error = ?2
         WHERE id = ?1 AND status IN ('scanning', 'copying', 'cataloging', 'following_up')",
        params![run_id, error],
    )?;
    Ok(())
}

/// End a scan that did not reach `ready`.
pub fn end_scan(conn: &Connection, run_id: i64, status: ImportRunStatus, error: Option<&str>) -> Result<()> {
    conn.execute(
        "UPDATE import_runs SET status = ?2, error = ?3, finished_at = ?4 WHERE id = ?1",
        params![run_id, status, error, now()],
    )?;
    Ok(())
}

pub fn set_source_report(
    conn: &Connection,
    run_id: i64,
    other_files: &BTreeMap<String, i64>,
    source_errors: &[ImportSourceError],
) -> Result<()> {
    conn.execute(
        "UPDATE import_runs SET other_files = ?2, source_errors = ?3 WHERE id = ?1",
        params![run_id, serde_json::to_string(other_files)?, serde_json::to_string(source_errors)?],
    )?;
    Ok(())
}

pub fn counts(conn: &Connection, run_id: i64) -> Result<ImportCounts> {
    Ok(conn.query_row(
        &format!(
            "SELECT COUNT(*), COALESCE(SUM(selected), 0), COALESCE(SUM(known != 'new'), 0),
                    COALESCE(SUM({SECTION} = 'review'), 0), COALESCE(SUM({COPIED}), 0),
                    COALESCE(SUM(copy_status = 'failed'), 0)
             FROM import_items WHERE run_id = ?1"
        ),
        [run_id],
        |r| {
            Ok(ImportCounts {
                found: r.get(0)?,
                selected: r.get(1)?,
                known: r.get(2)?,
                needs_review: r.get(3)?,
                copied: r.get(4)?,
                failed: r.get(5)?,
            })
        },
    )?)
}

/// A run as the screen sees it. `running` holds the runs a worker is on: an active status without one reads as
/// `interrupted`.
pub fn get_run(conn: &Connection, run_id: i64, running: &HashSet<i64>) -> Result<Option<ImportRun>> {
    let zone = night::computer_time_zone();
    load_run(conn, run_id, running, zone)
}

/// Every run, newest first.
pub fn list_runs(conn: &Connection, running: &HashSet<i64>) -> Result<Vec<ImportRun>> {
    let ids = conn
        .prepare("SELECT id FROM import_runs ORDER BY id DESC")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    let zone = night::computer_time_zone();
    ids.into_iter().filter_map(|id| load_run(conn, id, running, zone.clone()).transpose()).collect()
}

fn load_run(conn: &Connection, run_id: i64, running: &HashSet<i64>, zone: Option<String>) -> Result<Option<ImportRun>> {
    type Raw = (ImportRun, String, Option<String>, String, String);
    let raw: Option<Raw> = conn
        .query_row(
            "SELECT id, source_path, library_path, second_copy_path, status, error, created_at, started_at, finished_at,
                    options, summary, other_files, source_errors
             FROM import_runs WHERE id = ?1",
            [run_id],
            |r| {
                let run = ImportRun {
                    id: r.get(0)?,
                    source_path: r.get(1)?,
                    library_path: r.get(2)?,
                    second_copy_path: r.get(3)?,
                    options: ImportOptions::default(),
                    status: r.get(4)?,
                    error: r.get(5)?,
                    summary: None,
                    other_files: BTreeMap::new(),
                    source_errors: Vec::new(),
                    created_at: r.get(6)?,
                    started_at: r.get(7)?,
                    finished_at: r.get(8)?,
                    computer_time_zone: zone,
                    counts: ImportCounts::default(),
                };
                Ok((run, r.get(9)?, r.get(10)?, r.get(11)?, r.get(12)?))
            },
        )
        .optional()?;
    let Some((mut run, options, summary, other_files, source_errors)) = raw else {
        return Ok(None);
    };
    let decode = |what: &'static str| move || format!("the stored {what} of import {run_id} does not decode");
    run.options = serde_json::from_str(&options).with_context(decode("options"))?;
    run.summary = summary.map(|s| serde_json::from_str(&s)).transpose().with_context(decode("summary"))?;
    run.other_files = serde_json::from_str(&other_files).with_context(decode("file count"))?;
    run.source_errors = serde_json::from_str(&source_errors).with_context(decode("error list"))?;
    run.counts = counts(conn, run_id)?;
    if run.status.is_active() && !running.contains(&run_id) {
        run.status = ImportRunStatus::Interrupted;
    }
    Ok(Some(run))
}

// ---- items ----

const ITEM_COLUMNS: &str = "id, source_path, rel_path, file_name, size, modified_at, format, header_fingerprint,
    sample_hash, image_type, object, filter, instrume, telescop, exptime, gain, offset, binning, ccd_temp, set_temp,
    date_obs, date_loc, night, edit_type, edit_object, edit_filter, edit_instrume, suggested_type, review_reasons,
    reviewed, known, known_file_id, selected, dest_rel, copy_status, full_hash, second_status, file_id, error,
    second_error";

fn type_text(t: Option<&ImageType>) -> Option<String> {
    t.map(|t| format!("{t:?}"))
}

/// A column value that must parse, as a rusqlite error naming the column.
fn parsed<T>(r: &Row<'_>, column: &str, parse: impl Fn(&str) -> Option<T>) -> rusqlite::Result<Option<T>> {
    let text: Option<String> = r.get(column)?;
    text.map(|t| {
        parse(&t).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                r.as_ref().column_index(column).unwrap_or(0),
                rusqlite::types::Type::Text,
                format!("import_items.{column} holds \"{t}\"").into(),
            )
        })
    })
    .transpose()
}

const LOCAL_FORMAT: &str = "%Y-%m-%dT%H:%M:%S%.f";

fn item_from_row(r: &Row<'_>) -> rusqlite::Result<ImportItem> {
    let image_type = |column: &str| parsed(r, column, ImageType::from_str);
    Ok(ImportItem {
        id: r.get("id")?,
        source_path: r.get("source_path")?,
        rel_path: r.get("rel_path")?,
        file_name: r.get("file_name")?,
        size: r.get("size")?,
        modified_at: r.get("modified_at")?,
        format: if r.get::<_, String>("format")? == "XISF" { FileFormat::XISF } else { FileFormat::FITS },
        header_fingerprint: r.get("header_fingerprint")?,
        sample_hash: r.get("sample_hash")?,
        image_type: image_type("image_type")?,
        object: r.get("object")?,
        filter: r.get("filter")?,
        instrume: r.get("instrume")?,
        telescop: r.get("telescop")?,
        exptime: r.get("exptime")?,
        gain: r.get("gain")?,
        offset: r.get("offset")?,
        binning: r.get("binning")?,
        ccd_temp: r.get("ccd_temp")?,
        set_temp: r.get("set_temp")?,
        date_obs: parsed(r, "date_obs", |t| DateTime::parse_from_rfc3339(t).ok().map(|d| d.with_timezone(&Utc)))?,
        date_loc: parsed(r, "date_loc", |t| NaiveDateTime::parse_from_str(t, LOCAL_FORMAT).ok())?,
        night: parsed(r, "night", |t| t.parse::<NaiveDate>().ok())?,
        edit_type: image_type("edit_type")?,
        edit_object: r.get("edit_object")?,
        edit_filter: r.get("edit_filter")?,
        edit_instrume: r.get("edit_instrume")?,
        suggested_type: image_type("suggested_type")?,
        review_reasons: parsed(r, "review_reasons", |t| serde_json::from_str(t).ok())?.unwrap_or_default(),
        reviewed: r.get("reviewed")?,
        known: r.get("known")?,
        known_file_id: r.get("known_file_id")?,
        selected: r.get("selected")?,
        dest_rel: r.get("dest_rel")?,
        copy_status: r.get("copy_status")?,
        full_hash: r.get("full_hash")?,
        second_status: r.get("second_status")?,
        file_id: r.get("file_id")?,
        error: r.get("error")?,
        second_error: r.get("second_error")?,
    })
}

fn reasons_json(item: &ImportItem) -> Result<String> {
    Ok(serde_json::to_string(&item.review_reasons)?)
}

/// Store a finished scan: every item, and the run is `ready`. One transaction, refused when the run is no longer
/// being scanned (deleted or ended meanwhile).
pub fn finish_scan(conn: &Connection, run_id: i64, items: &[ImportItem]) -> Result<()> {
    let tx = SavepointGuard::new(conn, "import_finish_scan")?;
    let updated = conn.execute(
        "UPDATE import_runs SET status = 'ready', error = NULL WHERE id = ?1 AND status = 'scanning'",
        [run_id],
    )?;
    anyhow::ensure!(updated == 1, "import {run_id} is not being scanned");
    insert_items(conn, run_id, items)?;
    tx.commit()?;
    Ok(())
}

fn insert_items(conn: &Connection, run_id: i64, items: &[ImportItem]) -> Result<()> {
    let mut stmt = conn.prepare(
        "INSERT INTO import_items (run_id, source_path, rel_path, file_name, size, modified_at, format,
            header_fingerprint, sample_hash, image_type, object, filter, instrume, telescop, exptime, gain, offset,
            binning, ccd_temp, set_temp, date_obs, date_loc, night, suggested_type, review_reasons, reviewed, known,
            known_file_id, selected, dest_rel, copy_status, error, updated_at)
         VALUES (:run_id, :source_path, :rel_path, :file_name, :size, :modified_at, :format,
            :header_fingerprint, :sample_hash, :image_type, :object, :filter, :instrume, :telescop, :exptime, :gain,
            :offset, :binning, :ccd_temp, :set_temp, :date_obs, :date_loc, :night, :suggested_type, :review_reasons,
            :reviewed, :known, :known_file_id, :selected, :dest_rel, :copy_status, :error, :updated_at)",
    )?;
    let updated_at = now();
    for i in items {
        stmt.execute(named_params! {
            ":run_id": run_id,
            ":source_path": i.source_path,
            ":rel_path": i.rel_path,
            ":file_name": i.file_name,
            ":size": i.size,
            ":modified_at": i.modified_at,
            ":format": format!("{:?}", i.format),
            ":header_fingerprint": i.header_fingerprint,
            ":sample_hash": i.sample_hash,
            ":image_type": type_text(i.image_type.as_ref()),
            ":object": i.object,
            ":filter": i.filter,
            ":instrume": i.instrume,
            ":telescop": i.telescop,
            ":exptime": i.exptime,
            ":gain": i.gain,
            ":offset": i.offset,
            ":binning": i.binning,
            ":ccd_temp": i.ccd_temp,
            ":set_temp": i.set_temp,
            ":date_obs": i.date_obs.map(|d| d.to_rfc3339()),
            ":date_loc": i.date_loc.map(|d| d.format(LOCAL_FORMAT).to_string()),
            ":night": i.night.map(|n| n.to_string()),
            ":suggested_type": type_text(i.suggested_type.as_ref()),
            ":review_reasons": reasons_json(i)?,
            ":reviewed": i.reviewed,
            ":known": i.known,
            ":known_file_id": i.known_file_id,
            ":selected": i.selected,
            ":dest_rel": i.dest_rel,
            ":copy_status": i.copy_status,
            ":error": i.error,
            ":updated_at": updated_at,
        })
        .with_context(|| format!("store {}", i.rel_path))?;
    }
    Ok(())
}

/// Store what planning decides about `items`: corrections, night, review state, tick, destination.
pub fn update_planned(conn: &Connection, items: &[&ImportItem]) -> Result<()> {
    let mut stmt = conn.prepare(
        "UPDATE import_items SET night = ?2, edit_type = ?3, edit_object = ?4, edit_filter = ?5, edit_instrume = ?6,
            review_reasons = ?7, reviewed = ?8, selected = ?9, dest_rel = ?10, sample_hash = ?11, updated_at = ?12
         WHERE id = ?1",
    )?;
    let updated_at = now();
    for i in items {
        stmt.execute(params![
            i.id,
            i.night.map(|n| n.to_string()),
            type_text(i.edit_type.as_ref()),
            i.edit_object,
            i.edit_filter,
            i.edit_instrume,
            reasons_json(i)?,
            i.reviewed,
            i.selected,
            i.dest_rel,
            i.sample_hash,
            updated_at,
        ])?;
    }
    Ok(())
}

/// Every item of a run, in scan order.
pub fn load_items(conn: &Connection, run_id: i64) -> Result<Vec<ImportItem>> {
    Ok(conn
        .prepare(&format!("SELECT {ITEM_COLUMNS} FROM import_items WHERE run_id = ?1 ORDER BY id"))?
        .query_map([run_id], item_from_row)?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn get_item(conn: &Connection, run_id: i64, item_id: i64) -> Result<Option<ImportItem>> {
    Ok(conn
        .query_row(
            &format!("SELECT {ITEM_COLUMNS} FROM import_items WHERE run_id = ?1 AND id = ?2"),
            [run_id, item_id],
            item_from_row,
        )
        .optional()?)
}

// ---- the copy: each change is committed as it happens ----

/// The run is being copied from here on. `false` when its status is not one of `from` any more.
pub fn begin_copying(conn: &Connection, run_id: i64, from: &[ImportRunStatus]) -> Result<bool> {
    let from: Vec<&str> = from.iter().map(|s| s.as_str()).collect();
    let changed = conn.execute(
        "UPDATE import_runs SET status = 'copying', error = NULL, started_at = COALESCE(started_at, ?2), finished_at = NULL
         WHERE id = ?1 AND status IN (SELECT value FROM json_each(?3))",
        params![run_id, now(), json_list(&from)],
    )?;
    Ok(changed == 1)
}

/// The run has stopped: `interrupted` (no finish time, it can go on) or one of the ends.
pub fn end_run(conn: &Connection, run_id: i64, status: ImportRunStatus, error: Option<&str>) -> Result<()> {
    let finished = (status != ImportRunStatus::Interrupted).then(now);
    conn.execute(
        "UPDATE import_runs SET status = ?2, error = ?3, finished_at = ?4 WHERE id = ?1",
        params![run_id, status, error, finished],
    )?;
    Ok(())
}

/// Items the source is still needed for.
pub fn count_uncopied(conn: &Connection, run_id: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM import_items
         WHERE run_id = ?1 AND selected = 1 AND copy_status IN ('pending', 'copying')",
        [run_id],
        |r| r.get(0),
    )?)
}

/// Give every failed item another chance.
pub fn retry_failed(conn: &Connection, run_id: i64) -> Result<usize> {
    Ok(conn.execute(
        "UPDATE import_items SET copy_status = 'pending', error = NULL, updated_at = ?2
         WHERE run_id = ?1 AND copy_status = 'failed'",
        params![run_id, now()],
    )?)
}

/// `pending` again or `copying`: nothing about the item is proven.
pub fn set_unproven(conn: &Connection, item_id: i64, status: ImportCopyStatus) -> Result<()> {
    conn.execute(
        "UPDATE import_items SET copy_status = ?2, full_hash = NULL, error = NULL, updated_at = ?3 WHERE id = ?1",
        params![item_id, status, now()],
    )?;
    Ok(())
}

pub fn set_failed(conn: &Connection, item_id: i64, error: &str) -> Result<()> {
    conn.execute(
        "UPDATE import_items SET copy_status = 'failed', full_hash = NULL, error = ?2, updated_at = ?3 WHERE id = ?1",
        params![item_id, error, now()],
    )?;
    Ok(())
}

/// The temp file holds the source's bytes. `dest_rel` is the name it will ask for.
pub fn set_verified(
    conn: &Connection,
    item_id: i64,
    full_hash: &str,
    sample_hash: Option<&str>,
    dest_rel: &str,
) -> Result<()> {
    conn.execute(
        "UPDATE import_items SET copy_status = 'verified', full_hash = ?2, sample_hash = COALESCE(?3, sample_hash),
            dest_rel = ?4, updated_at = ?5 WHERE id = ?1",
        params![item_id, full_hash, sample_hash, dest_rel, now()],
    )?;
    Ok(())
}

/// The name was taken; the next one asked for. Stored before it is used, so that a crash leaves no file whose name
/// nobody knows.
pub fn set_destination(conn: &Connection, item_id: i64, dest_rel: &str) -> Result<()> {
    conn.execute(
        "UPDATE import_items SET dest_rel = ?2, updated_at = ?3 WHERE id = ?1",
        params![item_id, dest_rel, now()],
    )?;
    Ok(())
}

/// The library holds the item's bytes at `dest_rel`. An adopted file, one that was there already, is counted in the
/// run's summary at once: no column of the item tells the two apart.
pub fn set_placed(
    conn: &Connection,
    run_id: i64,
    item_id: i64,
    full_hash: &str,
    sample_hash: Option<&str>,
    dest_rel: &str,
    adopted: bool,
) -> Result<()> {
    let tx = SavepointGuard::new(conn, "import_set_placed")?;
    conn.execute(
        "UPDATE import_items SET copy_status = 'placed', full_hash = ?2, sample_hash = COALESCE(?3, sample_hash),
            dest_rel = ?4, error = NULL, updated_at = ?5 WHERE id = ?1",
        params![item_id, full_hash, sample_hash, dest_rel, now()],
    )?;
    if adopted {
        conn.execute(
            "UPDATE import_runs SET summary = json_set(COALESCE(summary, '{}'), '$.adopted',
                COALESCE(json_extract(summary, '$.adopted'), 0) + 1) WHERE id = ?1",
            [run_id],
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn stored_summary(conn: &Connection, run_id: i64) -> Result<ImportSummary> {
    let stored: Option<String> =
        conn.query_row("SELECT summary FROM import_runs WHERE id = ?1", [run_id], |r| r.get(0))?;
    match stored {
        Some(json) => serde_json::from_str(&json).context("the stored summary of the import does not decode"),
        None => Ok(ImportSummary::default()),
    }
}

/// Bring the copy's half of the run's summary up to date; the rest of it is left as it is.
pub fn store_copy_summary(conn: &Connection, run_id: i64) -> Result<ImportSummary> {
    let second_copy: bool =
        conn.query_row("SELECT second_copy_path IS NOT NULL FROM import_runs WHERE id = ?1", [run_id], |r| r.get(0))?;
    let mut summary = stored_summary(conn, run_id)?;
    let selected: i64 = conn.query_row(
        &format!(
            "SELECT COALESCE(SUM(selected), 0), COALESCE(SUM({COPIED}), 0), COALESCE(SUM(CASE WHEN {COPIED} THEN size END), 0),
                    COALESCE(SUM(copy_status = 'failed'), 0),
                    COALESCE(SUM(selected = 0 AND {SECTION} = 'known'), 0),
                    COALESCE(SUM(selected = 0 AND {SECTION} = 'review'), 0),
                    COALESCE(SUM(selected = 0 AND {SECTION} = 'new'), 0),
                    COALESCE(SUM(second_status = 'placed'), 0), COALESCE(SUM(second_status = 'failed'), 0)
             FROM import_items WHERE run_id = ?1"
        ),
        [run_id],
        |r| {
            summary.copied = r.get(1)?;
            summary.bytes = r.get(2)?;
            summary.failed = r.get(3)?;
            summary.skipped_known = r.get(4)?;
            summary.skipped_review = r.get(5)?;
            summary.skipped_unticked = r.get(6)?;
            summary.second_copied = r.get(7)?;
            summary.second_failed = r.get(8)?;
            r.get(0)
        },
    )?;
    summary.adopted = summary.adopted.min(summary.copied);
    summary.all_verified = summary.copied == selected && (!second_copy || summary.second_copied == selected);
    conn.execute(
        "UPDATE import_runs SET summary = ?2 WHERE id = ?1",
        params![run_id, serde_json::to_string(&summary)?],
    )?;
    Ok(summary)
}

// ---- the catalog and the follow-up ----

/// Take a running import on to its next phase.
pub fn set_phase(conn: &Connection, run_id: i64, status: ImportRunStatus) -> Result<()> {
    conn.execute("UPDATE import_runs SET status = ?2 WHERE id = ?1", params![run_id, status])?;
    Ok(())
}

/// The catalog holds the item's copy as `file_id`. `remark`: what did not work about it all the same.
pub fn set_cataloged(conn: &Connection, item_id: i64, file_id: i64, remark: Option<&str>) -> Result<()> {
    conn.execute(
        "UPDATE import_items SET copy_status = 'cataloged', file_id = ?2, error = ?3, updated_at = ?4 WHERE id = ?1",
        params![item_id, file_id, remark, now()],
    )?;
    Ok(())
}

/// The scanner did not take the item's copy. It stays a verified copy, so it stays `placed`.
pub fn set_refused(conn: &Connection, item_id: i64, why: &str) -> Result<()> {
    conn.execute("UPDATE import_items SET error = ?2, updated_at = ?3 WHERE id = ?1", params![item_id, why, now()])?;
    Ok(())
}

/// Copies with a remark of the catalog step, as `(file name, remark, is in the catalog)`.
pub fn catalog_remarks(conn: &Connection, run_id: i64) -> Result<Vec<(String, String, bool)>> {
    Ok(conn
        .prepare(&format!(
            "SELECT file_name, error, copy_status = 'cataloged' FROM import_items
             WHERE run_id = ?1 AND {COPIED} AND error IS NOT NULL ORDER BY id"
        ))?
        .query_map([run_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

/// A frame this run cataloged and whose follow-up is still to come, as the catalog holds it now.
pub struct NewFrame {
    pub frame_id: i64,
    /// `None` is a light to the grouping and to nothing else.
    pub image_type: Option<ImageType>,
    pub instrume: Option<String>,
    pub dated: bool,
}

pub fn new_frames(conn: &Connection, run_id: i64) -> Result<Vec<NewFrame>> {
    Ok(conn
        .prepare(
            "SELECT f.id, f.imagetyp, f.instrume, f.date_obs IS NOT NULL
             FROM import_items i JOIN frames f ON f.file_id = i.file_id
             WHERE i.run_id = ?1 AND i.copy_status = 'cataloged' AND i.followed_up = 0 ORDER BY f.id",
        )?
        .query_map([run_id], |r| {
            Ok(NewFrame {
                frame_id: r.get(0)?,
                image_type: r.get::<_, Option<String>>(1)?.as_deref().and_then(ImageType::from_str),
                instrume: r.get(2)?,
                dated: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// This run's lights that sit in a frame set without a flat or a dark, by set and filter. A set whose lights the user
/// declared calibrated elsewhere needs neither; an archived one is parked.
pub fn lights_without_calibration(conn: &Connection, run_id: i64) -> Result<Vec<ImportUncalibratedLights>> {
    let unlinked = |kind: &str| {
        format!(
            "NOT EXISTS (SELECT 1 FROM calibration_set_to_frames l
              WHERE l.source_type = 'frame' AND l.source_id = f.id AND l.calibration_type = '{kind}')"
        )
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT set_id, name, filter, COUNT(*), no_flat, no_dark
         FROM (SELECT DISTINCT f.id, fs.id AS set_id, COALESCE(fs.name, 'Frame set ' || fs.id) AS name, f.filter AS filter,
                      {no_flat} AS no_flat, {no_dark} AS no_dark
               FROM import_items i
               JOIN frames f ON f.file_id = i.file_id
               JOIN session_members sm ON sm.frame_id = f.id
               JOIN sessions s ON s.id = sm.session_id
               JOIN imaging_nights n ON n.id = s.imaging_night_id
               JOIN frames_set fs ON fs.id = n.frames_set_id
               WHERE i.run_id = ?1 AND i.copy_status = 'cataloged' AND f.imagetyp = 'Light'
                 AND fs.is_archived = 0 AND fs.calibrated_externally = 0 AND {not_rejected})
         WHERE no_flat OR no_dark
         GROUP BY set_id, filter, no_flat, no_dark
         ORDER BY name COLLATE NOCASE, set_id, filter IS NULL, filter, no_flat DESC, no_dark DESC",
        no_flat = unlinked("Flat"),
        no_dark = unlinked("Dark"),
        not_rejected = crate::db::FRAME_NOT_IN_BLACK_HOLE_SQL,
    ))?;
    let rows = stmt.query_map([run_id], |r| {
        let mut missing = Vec::new();
        if r.get(4)? {
            missing.push(ImportMissingCalibration::Flat);
        }
        if r.get(5)? {
            missing.push(ImportMissingCalibration::Dark);
        }
        Ok(ImportUncalibratedLights {
            frame_set_id: r.get(0)?,
            name: r.get(1)?,
            filter: r.get(2)?,
            lights: r.get(3)?,
            missing,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The follow-up is over: store its half of the summary. The frames it was for are not followed up again.
pub fn end_follow_up(
    conn: &Connection,
    run_id: i64,
    lights_without_calibration: Vec<ImportUncalibratedLights>,
    follow_up_errors: Vec<String>,
) -> Result<()> {
    let tx = SavepointGuard::new(conn, "import_end_follow_up")?;
    let summary = ImportSummary { lights_without_calibration, follow_up_errors, ..stored_summary(conn, run_id)? };
    conn.execute(
        "UPDATE import_runs SET summary = ?2 WHERE id = ?1",
        params![run_id, serde_json::to_string(&summary)?],
    )?;
    conn.execute(
        "UPDATE import_items SET followed_up = 1 WHERE run_id = ?1 AND copy_status = 'cataloged'",
        [run_id],
    )?;
    tx.commit()?;
    Ok(())
}

// ---- groups and pages ----

/// What an [`ImportGroup`] is keyed by. Its id is this as JSON: any target name survives the round trip, and an id stays
/// good while the frames keep these values.
type GroupKey = (ImportSection, Option<String>, Option<String>, Option<String>, Option<String>);

fn group_condition() -> String {
    format!("{SECTION} = ?2 AND night IS ?3 AND {GROUP_TARGET} IS ?4 AND {GROUP_TYPE} IS ?5 AND {GROUP_FILTER} IS ?6")
}

/// `None` when `group_id` was never one of ours.
fn parse_group_id(group_id: &str) -> Option<GroupKey> {
    serde_json::from_str(group_id).ok()
}

/// The groups of a run: review first, then what is new, then what is known; in each by night (undated last), target,
/// type and filter.
pub fn groups(conn: &Connection, run_id: i64) -> Result<Vec<ImportGroup>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT section, night, target, type, flt, COUNT(*), SUM(selected), COALESCE(SUM(exptime), 0.0), SUM(size),
                SUM(tickable), json_group_array(DISTINCT known)
         FROM (SELECT {SECTION} AS section, night, {GROUP_TARGET} AS target, {GROUP_TYPE} AS type,
                      {GROUP_FILTER} AS flt, selected, exptime, size, {TICKABLE} AS tickable, known
               FROM import_items WHERE run_id = ?1)
         GROUP BY section, night, target, type, flt
         ORDER BY CASE section WHEN 'review' THEN 0 WHEN 'new' THEN 1 ELSE 2 END,
                  night IS NULL, night, target IS NULL, target COLLATE NOCASE, target,
                  CASE type WHEN 'Light' THEN 0 WHEN 'Flat' THEN 1 WHEN 'DarkFlat' THEN 2 WHEN 'Dark' THEN 3
                            WHEN 'Bias' THEN 4 ELSE 5 END, type,
                  flt IS NULL, flt COLLATE NOCASE, flt"
    ))?;
    let rows = stmt.query_map([run_id], |r| {
        let key: GroupKey = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
        Ok((key, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get::<_, String>(10)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (key, count, selected_count, total_exposure, total_bytes, tickable_count, known) = row?;
        let mut known_kinds: Vec<ImportKnown> = serde_json::from_str(&known).context("a stored `known` is unknown")?;
        known_kinds.sort_by_key(|k| *k as u8);
        out.push(ImportGroup {
            id: serde_json::to_string(&key)?,
            section: key.0,
            night: key.1.as_deref().map(str::parse).transpose().context("a stored night is not a date")?,
            target: key.2,
            frame_type: key.3.as_deref().and_then(ImageType::from_str),
            filter: key.4,
            count,
            selected_count,
            tickable_count,
            known_kinds,
            total_exposure,
            total_bytes,
        });
    }
    Ok(out)
}

/// The ids of a group's items; empty when the group is gone or `group_id` is not one.
pub fn group_item_ids(conn: &Connection, run_id: i64, group_id: &str) -> Result<Vec<i64>> {
    let Some((section, night, target, frame_type, filter)) = parse_group_id(group_id) else {
        return Ok(Vec::new());
    };
    Ok(conn
        .prepare(&format!("SELECT id FROM import_items WHERE run_id = ?1 AND {} ORDER BY id", group_condition()))?
        .query_map(params![run_id, section, night, target, frame_type, filter], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// One page of a run's items, or of one group's, in the order they were taken, and how many there are in all.
/// `failed_only`: those whose copy or second copy failed.
pub fn page_items(
    conn: &Connection,
    run_id: i64,
    group_id: Option<&str>,
    failed_only: bool,
    offset: i64,
    limit: i64,
) -> Result<(Vec<ImportItem>, i64)> {
    const ORDER: &str = "COALESCE(date_obs, date_loc) IS NULL, COALESCE(date_obs, date_loc), rel_path, id";
    let key = match group_id {
        None => None,
        Some(id) => match parse_group_id(id) {
            Some(key) => Some(key),
            None => return Ok((Vec::new(), 0)),
        },
    };
    let mut args: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(run_id)];
    let mut condition = "run_id = ?1".to_string();
    if let Some((section, night, target, frame_type, filter)) = key {
        condition = format!("{condition} AND {}", group_condition());
        args.extend([
            Box::new(section) as Box<dyn rusqlite::ToSql>,
            Box::new(night),
            Box::new(target),
            Box::new(frame_type),
            Box::new(filter),
        ]);
    }
    if failed_only {
        condition.push_str(" AND (copy_status = 'failed' OR second_status IS 'failed')");
    }
    let total = conn.query_row(
        &format!("SELECT COUNT(*) FROM import_items WHERE {condition}"),
        rusqlite::params_from_iter(args.iter()),
        |r| r.get(0),
    )?;
    let (limit_at, offset_at) = (args.len() + 1, args.len() + 2);
    args.push(Box::new(limit.max(0)));
    args.push(Box::new(offset.max(0)));
    let items = conn
        .prepare(&format!(
            "SELECT {ITEM_COLUMNS} FROM import_items WHERE {condition} ORDER BY {ORDER} LIMIT ?{limit_at} OFFSET ?{offset_at}"
        ))?
        .query_map(rusqlite::params_from_iter(args.iter()), item_from_row)?
        .collect::<rusqlite::Result<_>>()?;
    Ok((items, total))
}

/// Where a ticked item goes, and which of its copies are already there.
pub struct Destination {
    pub dest_rel: String,
    pub size: i64,
    pub copied: bool,
    pub second_copied: bool,
}

/// The ticked items that have a destination.
pub fn selected_destinations(conn: &Connection, run_id: i64) -> Result<Vec<Destination>> {
    Ok(conn
        .prepare(&format!(
            "SELECT dest_rel, size, {COPIED}, second_status IS 'placed' FROM import_items
             WHERE run_id = ?1 AND selected = 1 AND dest_rel IS NOT NULL ORDER BY id"
        ))?
        .query_map([run_id], |r| {
            Ok(Destination { dest_rel: r.get(0)?, size: r.get(1)?, copied: r.get(2)?, second_copied: r.get(3)? })
        })?
        .collect::<rusqlite::Result<_>>()?)
}
