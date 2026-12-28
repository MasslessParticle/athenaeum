//! Which frames the app has seen before: in the catalog, in an earlier import, or twice in this source.
//!
//! A header match alone proves nothing (two short bias frames can share a header), so the image is compared before a
//! frame is called known. Where it cannot be, the frame stays `new` and is asked about.

use super::models::*;
use super::source::{modified_text, OnProgress, SourcePhase, SourceProgress};
use crate::db::json_list;
use crate::zip_store::presence::markers_say_zip_resident;
use anyhow::Result;
use athenaeum_transfer::content_hash::compute_xxhash;
use rayon::prelude::*;
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// A catalog row with the header of a source frame.
#[derive(Clone)]
struct CatalogRow {
    file_id: i64,
    path: String,
    size: i64,
    modified_at: String,
    content_hash: Option<String>,
    zip: Option<(String, String)>,
    rejected: bool,
}

/// An item an earlier import copied, whose catalog row is gone.
#[derive(Clone)]
struct EarlierItem {
    size: i64,
    sample_hash: Option<String>,
    full_hash: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Comparison {
    Same,
    Different,
    /// One side could not be read.
    Unknown,
}

/// What a row or an earlier copy is compared by.
type Sample = Option<String>;

/// Set `known`, `known_file_id`, `sample_hash` and the `possible_duplicate` reason. `Ok(false)` = cancelled.
pub fn mark(
    conn: &Connection,
    run_id: i64,
    items: &mut [ImportItem],
    cancel: &AtomicBool,
    progress: OnProgress<'_>,
) -> Result<bool> {
    let fingerprints: Vec<&str> = items
        .iter()
        .filter(|i| i.can_be_ticked())
        .filter_map(|i| i.header_fingerprint.as_deref())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let catalog = catalog_rows(conn, &fingerprints)?;
    let earlier = earlier_items(conn, run_id, &fingerprints)?;

    // How many source frames share a header and a size: only those can be the same frame twice.
    let mut twins: HashMap<(String, i64), usize> = HashMap::new();
    for i in items.iter().filter(|i| i.can_be_ticked()) {
        if let Some(fp) = &i.header_fingerprint {
            *twins.entry((fp.clone(), i.size)).or_default() += 1;
        }
    }

    // Read both sides in parallel first; the decisions below then run in scan order.
    let wanted: Vec<usize> = (0..items.len())
        .filter(|&n| {
            let i = &items[n];
            let Some(fp) = i.header_fingerprint.as_ref().filter(|_| i.can_be_ticked()) else {
                return false;
            };
            catalog.get(fp).is_some_and(|rows| rows.iter().any(|r| r.zip.is_none() && r.size == i.size))
                || earlier.get(fp).is_some_and(|e| e.iter().any(|e| e.size == i.size && e.sample_hash.is_some()))
                || twins.get(&(fp.clone(), i.size)).is_some_and(|n| *n > 1)
        })
        .collect();
    let total = wanted.len();
    let done = AtomicUsize::new(0);
    let samples: Vec<(usize, Sample)> = wanted
        .par_iter()
        .filter_map(|&n| {
            if cancel.load(Ordering::SeqCst) {
                return None;
            }
            let sample = sample_of(Path::new(&items[n].source_path));
            let current = done.fetch_add(1, Ordering::SeqCst) + 1;
            progress(SourceProgress { phase: SourcePhase::Comparing, current, total, file: &items[n].rel_path });
            Some((n, sample))
        })
        .collect();
    for (n, sample) in samples {
        items[n].sample_hash = sample;
    }
    let sizes: HashSet<(&str, i64)> = items
        .iter()
        .filter_map(|i| Some((i.header_fingerprint.as_deref()?, i.size)))
        .collect();
    let candidates: Vec<&CatalogRow> = catalog
        .iter()
        .flat_map(|(fp, rows)| rows.iter().filter(|r| r.zip.is_none() && sizes.contains(&(fp.as_str(), r.size))))
        .collect();
    let catalog_samples: HashMap<i64, Sample> = candidates
        .par_iter()
        .filter(|_| !cancel.load(Ordering::SeqCst))
        .map(|r| (r.file_id, catalog_sample(r)))
        .collect();
    if cancel.load(Ordering::SeqCst) {
        return Ok(false);
    }

    let mut zips = ZipDirectories::default();
    // Per header and size, the images already met in this source.
    let mut seen: HashMap<(String, i64), Vec<Sample>> = HashMap::new();
    for item in items.iter_mut().filter(|i| i.can_be_ticked()) {
        if cancel.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let Some(fp) = item.header_fingerprint.clone() else { continue };
        let rows = catalog.get(&fp).map(Vec::as_slice).unwrap_or_default();
        let compared: Vec<(Comparison, &CatalogRow)> =
            rows.iter().map(|r| (compare_with_row(item, r, &catalog_samples, &mut zips), r)).collect();
        // A frame that is both in the catalog and, as another file, in the Black Hole is in the catalog.
        let same = compared
            .iter()
            .filter(|(c, _)| *c == Comparison::Same)
            .map(|(_, r)| *r)
            .min_by_key(|r| (r.rejected, r.file_id));
        let mut unsure = same.is_none() && compared.iter().any(|(c, _)| *c == Comparison::Unknown);
        if let Some(row) = same {
            item.known = if row.rejected { ImportKnown::Rejected } else { ImportKnown::InCatalog };
            item.known_file_id = Some(row.file_id);
        } else if !unsure {
            match compare_with_earlier(item, earlier.get(&fp).map(Vec::as_slice).unwrap_or_default()) {
                Comparison::Same => item.known = ImportKnown::ImportedBefore,
                Comparison::Unknown => unsure = true,
                Comparison::Different => {}
            }
        }

        let twin_key = (fp, item.size);
        if twins.get(&twin_key).is_some_and(|n| *n > 1) {
            let met = seen.entry(twin_key).or_default();
            if item.known == ImportKnown::New {
                if item.sample_hash.is_some() && met.contains(&item.sample_hash) {
                    item.known = ImportKnown::DuplicateInSource;
                    unsure = false;
                } else if !met.is_empty() && (item.sample_hash.is_none() || met.contains(&None)) {
                    unsure = true;
                }
            }
            met.push(item.sample_hash.clone());
        }
        if unsure {
            item.review_reasons.push(ImportReviewReason::PossibleDuplicate);
        }
    }
    Ok(true)
}

fn catalog_rows(conn: &Connection, fingerprints: &[&str]) -> Result<HashMap<String, Vec<CatalogRow>>> {
    let mut out: HashMap<String, Vec<CatalogRow>> = HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT fh.header_fingerprint, f.id, f.path, f.size, f.modified_at, f.content_hash,
                f.archive_zip_path, f.archive_path_in_zip,
                EXISTS(SELECT 1 FROM black_hole b WHERE b.file_id = f.id)
                  OR EXISTS(SELECT 1 FROM black_hole_zips bz JOIN zip_archives z ON z.id = bz.zip_id
                            WHERE z.path = f.archive_zip_path)
         FROM fits_header fh JOIN files f ON f.id = fh.file_id
         WHERE fh.header_fingerprint IN (SELECT value FROM json_each(?1))
         ORDER BY f.id",
    )?;
    let rows = stmt.query_map([json_list(fingerprints)], |r| {
        let (zip, entry): (Option<String>, Option<String>) = (r.get(6)?, r.get(7)?);
        let resident = markers_say_zip_resident(zip.as_deref(), entry.as_deref());
        Ok((
            r.get::<_, String>(0)?,
            CatalogRow {
                file_id: r.get(1)?,
                path: r.get(2)?,
                size: r.get(3)?,
                modified_at: r.get(4)?,
                content_hash: r.get(5)?,
                zip: if resident { zip.zip(entry) } else { None },
                rejected: r.get(8)?,
            },
        ))
    })?;
    for row in rows {
        let (fp, row) = row?;
        out.entry(fp).or_default().push(row);
    }
    Ok(out)
}

fn earlier_items(conn: &Connection, run_id: i64, fingerprints: &[&str]) -> Result<HashMap<String, Vec<EarlierItem>>> {
    let mut out: HashMap<String, Vec<EarlierItem>> = HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT i.header_fingerprint, i.size, i.sample_hash, i.full_hash FROM import_items i
         WHERE i.header_fingerprint IN (SELECT value FROM json_each(?1)) AND i.run_id != ?2
           AND i.copy_status IN ('placed', 'cataloged')
           AND NOT EXISTS (SELECT 1 FROM files f WHERE f.id = i.file_id)",
    )?;
    let rows = stmt.query_map(rusqlite::params![json_list(fingerprints), run_id], |r| {
        Ok((r.get::<_, String>(0)?, EarlierItem { size: r.get(1)?, sample_hash: r.get(2)?, full_hash: r.get(3)? }))
    })?;
    for row in rows {
        let (fp, item) = row?;
        out.entry(fp).or_default().push(item);
    }
    Ok(out)
}

/// The sampled content hash, `None` (logged) when the file cannot be read.
pub(crate) fn sample_of(path: &Path) -> Sample {
    compute_xxhash(path)
        .map_err(|e| tracing::warn!(path = %path.display(), error = %format!("{e:#}"), "import comparison read failed"))
        .ok()
}

/// The sample of a disk row's file: the banked one while size and time say the file is the one it was read from.
/// `None` when the file is missing, offline or not the size the catalog knows.
fn catalog_sample(row: &CatalogRow) -> Sample {
    let path = Path::new(&row.path);
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) => {
            tracing::debug!(file_id = row.file_id, error = %e, "catalog file not there to compare");
            return None;
        }
    };
    if meta.len() as i64 != row.size {
        return None;
    }
    let unchanged = modified_text(&meta).is_ok_and(|m| m == row.modified_at);
    row.content_hash.clone().filter(|_| unchanged).or_else(|| sample_of(path))
}

fn compare_samples(a: &Sample, b: &Sample) -> Comparison {
    match (a, b) {
        (Some(a), Some(b)) if a == b => Comparison::Same,
        (Some(_), Some(_)) => Comparison::Different,
        _ => Comparison::Unknown,
    }
}

fn compare_with_row(
    item: &ImportItem,
    row: &CatalogRow,
    samples: &HashMap<i64, Sample>,
    zips: &mut ZipDirectories,
) -> Comparison {
    if row.size != item.size {
        return Comparison::Different;
    }
    match &row.zip {
        None => compare_samples(&item.sample_hash, samples.get(&row.file_id).unwrap_or(&None)),
        // The zip's directory holds a CRC of the whole frame, so nothing is extracted to compare.
        Some((zip, entry)) => {
            let Some(in_zip) = zips.crc(zip, entry) else { return Comparison::Unknown };
            match crate::zip_store::scan::file_crc32(Path::new(&item.source_path)) {
                Ok(crc) if crc == in_zip => Comparison::Same,
                Ok(_) => Comparison::Different,
                Err(e) => {
                    tracing::warn!(path = %item.source_path, error = %format!("{e:#}"), "import comparison read failed");
                    Comparison::Unknown
                }
            }
        }
    }
}

fn compare_with_earlier(item: &ImportItem, earlier: &[EarlierItem]) -> Comparison {
    let mut full: Option<Option<String>> = None;
    let mut verdict = Comparison::Different;
    for e in earlier.iter().filter(|e| e.size == item.size) {
        let one = if e.sample_hash.is_some() {
            compare_samples(&item.sample_hash, &e.sample_hash)
        } else {
            let own = full.get_or_insert_with(|| {
                crate::package::xxh3_full_file(Path::new(&item.source_path))
                    .map_err(|err| {
                        tracing::warn!(path = %item.source_path, error = %format!("{err:#}"), "import comparison read failed")
                    })
                    .ok()
            });
            compare_samples(own, &e.full_hash)
        };
        match one {
            Comparison::Same => return Comparison::Same,
            Comparison::Unknown => verdict = Comparison::Unknown,
            Comparison::Different => {}
        }
    }
    verdict
}

/// Zip directories read once each; `None` = the zip cannot be reached.
#[derive(Default)]
struct ZipDirectories(HashMap<String, Option<HashMap<String, u32>>>);

impl ZipDirectories {
    fn crc(&mut self, zip: &str, entry: &str) -> Option<u32> {
        self.0
            .entry(zip.to_string())
            .or_insert_with(|| {
                crate::zip_store::reader::entry_crc32_map(Path::new(zip))
                    .map_err(|e| tracing::warn!(zip_path = zip, error = %format!("{e:#}"), "zip not there to compare"))
                    .ok()
            })
            .as_ref()?
            .get(entry)
            .copied()
    }
}
