//! Reads the source folder: what is there, and what each frame's header says. Opens files for reading only.

use super::classify::classify;
use super::models::*;
use super::night::parse_date_loc;
use crate::fits_parser::stored_header::parse_stored_header_keys;
use crate::fits_parser::{
    calibrated_light_identity, extract_xisf_header, parse_date_obs, parse_fits_with_header, parse_xisf,
};
use crate::header_fallbacks::HeaderFallbackConfig;
use crate::models::{FileFormat, Frame};
use crate::scanner::{is_app_metadata_dir, is_frame_file, is_starloom_cli_intermediate, path_to_utf8};
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// What a scan is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourcePhase {
    /// Listing the source; the total is not known yet.
    Listing,
    Reading,
    /// Comparing frames with ones the app has seen before.
    Comparing,
}

/// Called from worker threads, once per file: the receiver limits its own rate.
pub struct SourceProgress<'a> {
    pub phase: SourcePhase,
    pub current: usize,
    pub total: usize,
    pub file: &'a str,
}

pub type OnProgress<'a> = &'a (dyn Fn(SourceProgress<'_>) + Sync);

/// What the source holds. `items` have no night, tick or destination yet (`plan`), and `known` is `new` unless the
/// header alone settles it (`known::mark`).
#[derive(Debug, Default)]
pub struct SourceRead {
    pub items: Vec<ImportItem>,
    /// Files that are not frames, by lower-case extension.
    pub other_files: BTreeMap<String, i64>,
    pub errors: Vec<ImportSourceError>,
}

/// The key of files without an extension.
const NO_EXTENSION: &str = "(none)";
/// The key of the companion files macOS leaves on cards (`._Light_0001.fits`): named like frames, holding none.
const APPLE_DOUBLE: &str = "._*";

/// Read everything below `root`. `Ok(None)` = cancelled.
pub fn read_source(
    root: &Path,
    rules: &HeaderFallbackConfig,
    cancel: &AtomicBool,
    progress: OnProgress<'_>,
) -> Result<Option<SourceRead>> {
    let mut out = SourceRead::default();
    let Some(files) = list(root, &mut out, cancel, progress)? else {
        return Ok(None);
    };
    let total = files.len();
    let done = AtomicUsize::new(0);
    out.items = files
        .par_iter()
        .filter_map(|(path, rel)| {
            if cancel.load(Ordering::SeqCst) {
                return None;
            }
            let item = read_item(root, path, rel, rules);
            let current = done.fetch_add(1, Ordering::SeqCst) + 1;
            progress(SourceProgress { phase: SourcePhase::Reading, current, total, file: rel });
            Some(item)
        })
        .collect();
    if cancel.load(Ordering::SeqCst) {
        return Ok(None);
    }
    // A card pulled out half-way would otherwise read as a folder of unreadable frames.
    if !root.is_dir() {
        anyhow::bail!("The source folder {} is no longer there", root.display());
    }
    Ok(Some(out))
}

/// The frame files below `root` as `(path, relative path with /)`, sorted by the latter; everything else goes into
/// `out`. `None` = cancelled.
fn list(
    root: &Path,
    out: &mut SourceRead,
    cancel: &AtomicBool,
    progress: OnProgress<'_>,
) -> Result<Option<Vec<(PathBuf, String)>>> {
    std::fs::read_dir(root).with_context(|| format!("The source folder {} cannot be opened", root.display()))?;
    let mut files = Vec::new();
    let mut skipped_dirs = Vec::new();
    let walk = walkdir::WalkDir::new(root).follow_links(false).into_iter().filter_entry(|e| {
        let own = is_app_metadata_dir(e);
        let system = e.depth() == 1 && e.file_type().is_dir() && is_system_dir(e.file_name());
        if own || system {
            skipped_dirs.push((e.path().to_path_buf(), own));
        }
        !own && !system
    });
    for entry in walk {
        if cancel.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                let path = e.path().unwrap_or(root).display().to_string();
                out.errors.push(source_error(path, e.to_string()));
                continue;
            }
        };
        let path = entry.path();
        if entry.file_type().is_dir() {
            continue;
        }
        if entry.file_type().is_symlink() {
            // A link to a file is that file; a link to a folder is not followed, and says so.
            match std::fs::metadata(path) {
                Ok(m) if m.is_file() => {}
                Ok(_) => {
                    out.errors.push(source_error(path.display(), "a link to another folder; it was not opened"));
                    continue;
                }
                Err(e) => {
                    out.errors.push(source_error(path.display(), e));
                    continue;
                }
            }
        }
        if !is_frame_file(path) {
            let ext = path.extension().map_or(NO_EXTENSION.to_string(), |e| e.to_string_lossy().to_lowercase());
            *out.other_files.entry(ext).or_default() += 1;
            continue;
        }
        if is_apple_double(path) {
            *out.other_files.entry(APPLE_DOUBLE.to_string()).or_default() += 1;
            continue;
        }
        let rel = match relative(root, path) {
            Ok(rel) => rel,
            Err(e) => {
                out.errors.push(source_error(path.display(), format!("{e:#}")));
                continue;
            }
        };
        progress(SourceProgress { phase: SourcePhase::Listing, current: files.len() + 1, total: 0, file: &rel });
        files.push((path.to_path_buf(), rel));
    }
    for (dir, own) in skipped_dirs {
        if own {
            out.errors.push(source_error(dir.display(), "a working folder of Athenaeum; it was not opened"));
        } else {
            tracing::info!(path = %dir.display(), "system folder of the source skipped");
        }
    }
    for e in &out.errors {
        tracing::warn!(path = %e.path, error = %e.error, "import source entry not read");
    }
    files.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(Some(files))
}

fn source_error(path: impl std::fmt::Display, error: impl std::fmt::Display) -> ImportSourceError {
    ImportSourceError { path: path.to_string(), error: error.to_string() }
}

/// Folders an operating system keeps at the top of a drive. The recycle bins hold frames the user deleted; the rest
/// refuse to open, on every card, and hold nothing of the user's.
fn is_system_dir(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy().to_lowercase();
    matches!(
        name.as_str(),
        "$recycle.bin" | "system volume information" | ".trashes" | ".spotlight-v100" | ".fseventsd" | "lost+found"
    ) || name.starts_with(".trash-")
}

fn is_apple_double(path: &Path) -> bool {
    use std::io::Read;
    if !path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("._")) {
        return false;
    }
    let mut magic = [0u8; 4];
    let read = std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut magic));
    read.is_ok() && magic == [0x00, 0x05, 0x16, 0x07]
}

/// `path` below `root` with `/` separators.
fn relative(root: &Path, path: &Path) -> Result<String> {
    path_to_utf8(path)?;
    let rel = path.strip_prefix(root)?;
    Ok(rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
}

/// One frame file as an item. A file that cannot be read, or that breaks a parser, is an `unreadable` item.
fn read_item(root: &Path, path: &Path, rel: &str, rules: &HeaderFallbackConfig) -> ImportItem {
    let mut item = blank_item(path, rel);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut read = item.clone();
        read_into(&mut read, root, path, rules).map(|()| read)
    }));
    let error = match outcome {
        Ok(Ok(read)) => return read,
        Ok(Err(e)) => format!("{e:#}"),
        Err(panic) => {
            let text = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&'static str>().copied())
                .unwrap_or("unknown failure");
            format!("the header broke the reader: {text}")
        }
    };
    tracing::warn!(path = %path.display(), error = %error, "import source frame unreadable");
    if let Ok(meta) = std::fs::metadata(path) {
        item.size = meta.len() as i64;
        item.modified_at = modified_text(&meta).unwrap_or_default();
    }
    item.review_reasons = vec![ImportReviewReason::Unreadable];
    item.error = Some(error);
    item
}

/// An item with nothing detected yet.
pub(crate) fn blank_item(path: &Path, rel: &str) -> ImportItem {
    ImportItem {
        id: 0,
        source_path: path.to_string_lossy().into_owned(),
        rel_path: rel.to_string(),
        file_name: rel.rsplit('/').next().unwrap_or(rel).to_string(),
        size: 0,
        modified_at: String::new(),
        format: if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("xisf")) {
            FileFormat::XISF
        } else {
            FileFormat::FITS
        },
        header_fingerprint: None,
        sample_hash: None,
        image_type: None,
        object: None,
        filter: None,
        instrume: None,
        telescop: None,
        exptime: None,
        gain: None,
        offset: None,
        binning: None,
        ccd_temp: None,
        set_temp: None,
        date_obs: None,
        date_loc: None,
        night: None,
        edit_type: None,
        edit_object: None,
        edit_filter: None,
        edit_instrume: None,
        suggested_type: None,
        review_reasons: Vec::new(),
        reviewed: false,
        known: ImportKnown::New,
        known_file_id: None,
        selected: false,
        dest_rel: None,
        copy_status: ImportCopyStatus::Pending,
        full_hash: None,
        given_up: false,
        followed_up: false,
        second_status: None,
        second_rel: None,
        file_id: None,
        error: None,
        second_error: None,
    }
}

/// A file's modification time as stored in `import_items.modified_at`.
pub(crate) fn modified_text(meta: &std::fs::Metadata) -> std::io::Result<String> {
    Ok(DateTime::<Utc>::from(meta.modified()?).to_rfc3339())
}

fn read_into(item: &mut ImportItem, root: &Path, path: &Path, rules: &HeaderFallbackConfig) -> Result<()> {
    let meta = std::fs::metadata(path)?;
    item.size = meta.len() as i64;
    item.modified_at = modified_text(&meta)?;

    // The header text is the scanner's own, so its fingerprint equals the one a catalog row of this file carries.
    let (frame, header) = match item.format {
        FileFormat::FITS => parse_fits_with_header(path, 0, rules)?,
        FileFormat::XISF => (parse_xisf(path, 0, rules)?, extract_xisf_header(path)?),
    };
    item.header_fingerprint = Some(crate::fingerprint::compute_header_fingerprint(&header));
    let keys = parse_stored_header_keys(item.format.clone(), &header);
    if is_app_output(&keys) {
        item.known = ImportKnown::AppOutput;
    }

    let folders: Vec<&str> = folders_outward(root, &item.rel_path);
    let stem = item.file_name.rsplit_once('.').map_or(item.file_name.as_str(), |(stem, _)| stem);
    let verdict = classify(frame.imagetyp.as_ref(), frame.object.as_deref(), stem, &folders);
    item.suggested_type = verdict.suggested;

    let Frame { object, date_obs, telescop, instrume, exptime, filter, imagetyp, gain, offset, .. } = frame;
    item.image_type = imagetyp;
    item.object = object.filter(|o| !is_placeholder(o));
    item.filter = filter;
    item.instrume = instrume;
    item.telescop = telescop;
    item.exptime = exptime;
    item.gain = gain;
    item.offset = offset;
    item.binning = frame.binning;
    item.ccd_temp = frame.ccd_temp;
    item.set_temp = frame.set_temp;
    item.date_loc = keys.get("DATE-LOC").and_then(|v| parse_date_loc(v));
    item.date_obs = date_obs.filter(|_| has_time_of_day(&keys));
    Ok(())
}

/// The names the type rule looks at after the file name: the file's own folder first, the source folder last.
fn folders_outward<'a>(root: &'a Path, rel: &'a str) -> Vec<&'a str> {
    let mut folders: Vec<&str> = rel.split('/').collect();
    folders.pop();
    folders.reverse();
    folders.extend(root.file_name().and_then(|n| n.to_str()));
    folders
}

/// Files the scanner never catalogs: calibrated lights, stacking artifacts, `starloom` intermediates.
fn is_app_output(keys: &HashMap<String, String>) -> bool {
    calibrated_light_identity(keys).is_some()
        || keys.contains_key("ATH_REG")
        || keys.contains_key("ATH_STK")
        || is_starloom_cli_intermediate(keys)
}

/// `OBJECT` values that say "no target was set".
fn is_placeholder(object: &str) -> bool {
    matches!(object.trim().to_lowercase().as_str(), "" | "unknown" | "none" | "n/a" | "no target" | "notarget")
}

/// The parser reads a `DATE-OBS` without a time as midnight UTC. Midnight picks a night, and half the world's would be
/// wrong: such a frame is undated here.
fn has_time_of_day(keys: &HashMap<String, String>) -> bool {
    let Some(date) = keys.get("DATE-OBS") else {
        return false;
    };
    date.contains('T')
        || keys.get("TIME-OBS").is_some_and(|time| parse_date_obs(&format!("{date}T{time}"), None).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::test_support::{fits, put};

    fn read(root: &Path) -> SourceRead {
        read_source(root, &HeaderFallbackConfig::default(), &AtomicBool::new(false), &|_| {}).unwrap().unwrap()
    }

    #[test]
    fn walks_everything_and_accounts_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let light = fits(&[("IMAGETYP", "'LIGHT'")], 1);
        put(root, "b/L_2.FITS", &light);
        put(root, "a/L_1.fit", &light);
        put(root, "a/deep/er/L_3.fts", &light);
        put(root, "a/log.TXT", b"x");
        put(root, "a/log2.txt", b"x");
        put(root, "README", b"x");
        put(root, "old.zip", b"x");
        put(root, "a/._L_1.fit", &[0, 5, 0x16, 7, 0, 2, 0, 0]);
        put(root, "$RECYCLE.BIN/S-1/L_9.fits", &light);
        put(root, "sub/.athenaeum/blobs/L_8.fits", &light);

        let out = read(root);
        let rels: Vec<&str> = out.items.iter().map(|i| i.rel_path.as_str()).collect();
        assert_eq!(rels, ["a/L_1.fit", "a/deep/er/L_3.fts", "b/L_2.FITS"]);
        let other: Vec<(&str, i64)> = out.other_files.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        assert_eq!(other, [("(none)", 1), ("._*", 1), ("txt", 2), ("zip", 1)]);
        assert_eq!(out.errors.len(), 1, "{:?}", out.errors);
        assert!(out.errors[0].path.ends_with(".athenaeum"));
    }

    #[test]
    fn a_file_the_reader_cannot_read_is_an_item() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "empty.fits", b"");
        put(dir.path(), "noise.xisf", &[7u8; 5000]);
        put(dir.path(), "cut.fits", &fits(&[("IMAGETYP", "'LIGHT'")], 1)[..400]);
        let out = read(dir.path());
        assert_eq!(out.items.len(), 3);
        for i in &out.items {
            assert_eq!(i.review_reasons, [ImportReviewReason::Unreadable], "{}", i.rel_path);
            assert!(i.error.as_deref().is_some_and(|e| !e.is_empty()));
            assert!(!i.modified_at.is_empty());
        }
        assert_eq!(out.items[1].size, 0);
    }

    #[cfg(unix)]
    #[test]
    fn links_to_folders_are_reported_and_links_to_files_read() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let file = put(elsewhere.path(), "L_1.fits", &fits(&[], 1));
        std::os::unix::fs::symlink(elsewhere.path(), dir.path().join("linked")).unwrap();
        std::os::unix::fs::symlink(&file, dir.path().join("L_link.fits")).unwrap();
        let out = read(dir.path());
        assert_eq!(out.items.len(), 1);
        assert_eq!(out.errors.len(), 1);
    }

    #[test]
    fn a_date_without_a_time_is_no_date() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "a.fits", &fits(&[("DATE-OBS", "'2026-12-12'")], 1));
        put(dir.path(), "b.fits", &fits(&[("DATE-OBS", "'2026-12-12'"), ("TIME-OBS", "'20:15:00'")], 1));
        put(dir.path(), "c.fits", &fits(&[("DATE-OBS", "'2026-12-12'"), ("DATE-LOC", "'2026-12-12T21:15:00'")], 1));
        let out = read(dir.path());
        assert_eq!((out.items[0].date_obs, out.items[0].date_loc), (None, None));
        assert_eq!(out.items[1].date_obs.unwrap().to_rfc3339(), "2026-12-12T20:15:00+00:00");
        assert!(out.items[2].date_obs.is_none() && out.items[2].date_loc.is_some());
    }

    #[test]
    fn cancel_and_a_missing_source() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "a.fits", &fits(&[], 1));
        let rules = HeaderFallbackConfig::default();
        let cancelled = read_source(dir.path(), &rules, &AtomicBool::new(true), &|_| {}).unwrap();
        assert!(cancelled.is_none());
        assert!(read_source(&dir.path().join("gone"), &rules, &AtomicBool::new(false), &|_| {}).is_err());
    }
}
