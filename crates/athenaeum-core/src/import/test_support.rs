//! Frames as the capture programs write them, and proof that nothing touched a folder.

use super::models::ImportItem;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// An item with nothing detected.
pub(crate) fn item(rel_path: &str) -> ImportItem {
    let mut item = super::source::blank_item(Path::new(&format!("/card/{rel_path}")), rel_path);
    item.size = 1;
    item.modified_at = "2026-12-12T22:00:00+00:00".into();
    item
}

fn card(text: &str) -> [u8; 80] {
    assert!(text.len() <= 80, "card too long: {text}");
    let mut out = [b' '; 80];
    out[..text.len()].copy_from_slice(text.as_bytes());
    out
}

/// A FITS file: `cards` as `(keyword, value)`, a value quoted by the caller when it is text; one data block filled
/// from `pixels`.
pub(crate) fn fits(cards: &[(&str, &str)], pixels: u8) -> Vec<u8> {
    let mut out = Vec::new();
    for (k, v) in [("SIMPLE", "T"), ("BITPIX", "8"), ("NAXIS", "2"), ("NAXIS1", "60"), ("NAXIS2", "48")] {
        out.extend(card(&format!("{k:<8}= {v:>20}")));
    }
    for (k, v) in cards {
        out.extend(card(&format!("{k:<8}= {v:<20}")));
    }
    out.extend(card("END"));
    out.resize(out.len().next_multiple_of(2880), b' ');
    out.extend((0..2880u32).map(|i| pixels.wrapping_add((i % 7) as u8)));
    out
}

/// Create the folders and write; the path comes back as a walk spells it.
pub(crate) fn put(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = rel.split('/').fold(root.to_path_buf(), |at, name| at.join(name));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    path
}

/// Every entry below `root` with its bytes and modification time. The time is asked of the entry itself: the one in a
/// Windows directory listing (`DirEntry::metadata`) lags behind.
pub(crate) fn snapshot(root: &Path) -> BTreeMap<PathBuf, (std::time::SystemTime, Option<Vec<u8>>)> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .map(|e| {
            let e = e.unwrap();
            let bytes = e.file_type().is_file().then(|| std::fs::read(e.path()).unwrap());
            (e.path().to_path_buf(), (std::fs::metadata(e.path()).unwrap().modified().unwrap(), bytes))
        })
        .collect()
}
