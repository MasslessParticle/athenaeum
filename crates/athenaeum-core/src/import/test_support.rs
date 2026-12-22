//! Frames as the capture programs write them, and proof that nothing touched a folder.

use super::models::*;
use super::plan::{self, EditTarget, ScanEnd};
use super::db;
use crate::api::ApiError;
use crate::db::Database;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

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

pub(crate) fn below(root: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(root.to_path_buf(), |at, name| at.join(name))
}

/// Create the folders and write; the path comes back as a walk spells it.
pub(crate) fn put(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = below(root, rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    path
}

/// What a look at a folder can tell about one entry. The time is asked of the entry itself: the one in a Windows
/// directory listing (`DirEntry::metadata`) lags behind.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Seen {
    pub modified: std::time::SystemTime,
    pub read_only: bool,
    /// `None` for a folder.
    pub bytes: Option<Vec<u8>>,
}

/// Every entry below `root`, itself included.
pub(crate) fn snapshot(root: &Path) -> BTreeMap<PathBuf, Seen> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .map(|e| {
            let e = e.unwrap();
            let meta = std::fs::metadata(e.path()).unwrap();
            let seen = Seen {
                modified: meta.modified().unwrap(),
                read_only: meta.permissions().readonly(),
                bytes: meta.is_file().then(|| std::fs::read(e.path()).unwrap()),
            };
            (e.path().to_path_buf(), seen)
        })
        .collect()
}

/// The entries that differ between two snapshots.
pub(crate) fn differing(a: &BTreeMap<PathBuf, Seen>, b: &BTreeMap<PathBuf, Seen>) -> Vec<PathBuf> {
    a.keys().chain(b.keys()).filter(|p| a.get(*p) != b.get(*p)).cloned().collect::<BTreeSet<_>>().into_iter().collect()
}

pub(crate) const PACIFIC: &str = "America/Los_Angeles";
pub(crate) const ASI: (&str, &str) = ("INSTRUME", "'ASI2600MM'");

/// A card, a library and a catalog, each in a folder of its own. From its first scan on the card is watched: a test
/// that ends with anything about it changed, by whatever, fails. A test that changes the card on purpose says so
/// ([`Bench::change_card`]).
pub(crate) struct Bench {
    pub card: PathBuf,
    pub library: PathBuf,
    /// Not there unless a test makes it ([`Bench::with_second`]).
    pub second: PathBuf,
    pub db: Database,
    watched: RefCell<Option<BTreeMap<PathBuf, Seen>>>,
    /// Last: the catalog is closed before its folder goes.
    _tmp: Option<tempfile::TempDir>,
}

impl Bench {
    pub fn new() -> Self {
        Self::with(|path| Database::new(path).unwrap())
    }

    pub fn with(open: impl Fn(PathBuf) -> Database) -> Self {
        let (tmp, base) = crate::test_support::canonical_tempdir();
        let (card, library) = (base.join("card"), base.join("library"));
        for dir in [&card, &library, &base.join("catalog")] {
            std::fs::create_dir(dir).unwrap();
        }
        let db = open(base.join("catalog").join("catalog.db"));
        Self { card, library, second: base.join("second drive"), db, watched: RefCell::new(None), _tmp: Some(tmp) }
    }

    /// The bench of another process, which owns the folders and watches the card.
    pub fn of(base: &Path) -> Self {
        let db = Database::new(base.join("catalog").join("catalog.db")).unwrap();
        Self {
            card: base.join("card"),
            library: base.join("library"),
            second: base.join("second drive"),
            db,
            watched: RefCell::new(None),
            _tmp: None,
        }
    }

    /// With the folder for second copies, which every scan from here on is given.
    pub fn with_second(self) -> Self {
        std::fs::create_dir(&self.second).unwrap();
        self
    }

    pub fn base(&self) -> &Path {
        self.card.parent().unwrap()
    }

    pub fn watch_card(&self) {
        self.assert_card_untouched();
        *self.watched.borrow_mut() = Some(snapshot(&self.card));
    }

    pub fn assert_card_untouched(&self) {
        if let Some(before) = &*self.watched.borrow() {
            let changed = differing(before, &snapshot(&self.card));
            assert!(changed.is_empty(), "the source changed: {changed:?}");
        }
    }

    /// Change the card as its owner would.
    pub fn change_card<T>(&self, change: impl FnOnce(&Path) -> T) -> T {
        self.assert_card_untouched();
        let out = change(&self.card);
        *self.watched.borrow_mut() = self.card.is_dir().then(|| snapshot(&self.card));
        out
    }

    /// A test's hook changed these files of the card during a copy, and nothing else may have.
    pub fn card_was_changed(&self, rels: &[&str]) {
        let now = snapshot(&self.card);
        let before = self.watched.replace(Some(now.clone())).unwrap();
        let expected: Vec<PathBuf> = rels.iter().map(|rel| below(&self.card, rel)).collect();
        assert_eq!(differing(&before, &now), expected);
    }

    pub fn options(&self) -> ImportOptions {
        ImportOptions {
            library_path: Some(self.library.to_string_lossy().into_owned()),
            second_copy_path: self.second.is_dir().then(|| self.second.to_string_lossy().into_owned()),
            time_zone: Some(PACIFIC.into()),
            ..Default::default()
        }
    }

    pub fn scan(&self) -> i64 {
        self.watch_card();
        let conn = self.db.conn();
        let run = plan::create_run(&conn, &self.card, &self.options(), &HashSet::new()).unwrap();
        assert_eq!(plan::scan(&conn, run, &AtomicBool::new(false), &|_| {}).unwrap(), ScanEnd::Ready);
        run
    }

    pub fn items(&self, run: i64) -> HashMap<String, ImportItem> {
        db::load_items(&self.db.conn(), run).unwrap().into_iter().map(|i| (i.rel_path.clone(), i)).collect()
    }

    pub fn page(&self, run: i64) -> ImportPlanPage {
        plan::page(&self.db.conn(), run, None, false, 0, 1000, &HashSet::new()).unwrap()
    }

    pub fn edit(&self, run: i64, rels: &[&str], edit: ImportEdit) -> Result<(), ApiError> {
        let items = self.items(run);
        let ids: Vec<i64> = rels.iter().map(|r| items[*r].id).collect();
        plan::edit_items(&self.db.conn(), run, EditTarget::Items(&ids), &edit)
    }

    /// Catalog a folder with the app's scanner.
    pub fn catalog(&self, root: &Path) {
        let conn = self.db.conn();
        let id = crate::db::upsert_scan_root(&conn, root.to_str().unwrap(), "normal").unwrap();
        let result = crate::scanner::scan_directory(root, &conn, None, false, id);
        assert!(result.errors.is_empty(), "{:?}", result.errors);
    }

    pub fn file_id(&self, path: &Path) -> i64 {
        self.db
            .conn()
            .query_row("SELECT id FROM files WHERE path = ?1", [path.to_str().unwrap()], |r| r.get(0))
            .unwrap()
    }
}

pub(crate) fn dest(i: &ImportItem) -> &str {
    i.dest_rel.as_deref().unwrap_or("-")
}

pub(crate) fn tick(selected: bool) -> ImportEdit {
    ImportEdit { selected: Some(selected), ..Default::default() }
}

/// A light with a header of its own per `seq`.
pub(crate) fn light(object: &str, seq: u32) -> Vec<u8> {
    let (object, seq) = (format!("'{object}'"), seq.to_string());
    fits(
        &[
            ("IMAGETYP", "'LIGHT'"), ("OBJECT", &object), ("FILTER", "'Ha'"), ASI, ("SEQNUM", &seq),
            ("DATE-LOC", "'2026-12-12T22:00:00'"),
        ],
        seq.len() as u8,
    )
}

/// Two bias frames can carry one header: a camera's short exposures inside one second.
pub(crate) fn bias(pixels: u8) -> Vec<u8> {
    fits(&[("IMAGETYP", "'BIAS'"), ASI, ("GAIN", "100"), ("DATE-LOC", "'2026-12-12T22:00:00'")], pixels)
}

impl Drop for Bench {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            self.assert_card_untouched();
        }
    }
}
