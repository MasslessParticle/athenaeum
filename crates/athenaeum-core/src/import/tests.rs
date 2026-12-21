//! Whole scans over folders of generated frames: scan, plan, edit, read back.

use super::models::*;
use super::plan::{self, EditTarget, ScanEnd};
use super::test_support::{fits, put, snapshot};
use super::{db, source};
use crate::api::ApiError;
use crate::db::Database;
use crate::models::ImageType;
use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

const PACIFIC: &str = "America/Los_Angeles";
const ASI: (&str, &str) = ("INSTRUME", "'ASI2600MM'");

/// A card, a library and a catalog, each in a folder of its own.
struct Bench {
    _tmp: tempfile::TempDir,
    card: PathBuf,
    library: PathBuf,
    db: Database,
}

impl Bench {
    fn new() -> Self {
        Self::with(|path| Database::new(path).unwrap())
    }

    fn with(open: impl Fn(PathBuf) -> Database) -> Self {
        let (tmp, base) = crate::test_support::canonical_tempdir();
        let (card, library) = (base.join("card"), base.join("library"));
        for dir in [&card, &library, &base.join("catalog")] {
            std::fs::create_dir(dir).unwrap();
        }
        let db = open(base.join("catalog").join("catalog.db"));
        Self { _tmp: tmp, card, library, db }
    }

    fn options(&self) -> ImportOptions {
        ImportOptions {
            library_path: Some(self.library.to_string_lossy().into_owned()),
            time_zone: Some(PACIFIC.into()),
            ..Default::default()
        }
    }

    fn scan(&self) -> i64 {
        let conn = self.db.conn();
        let run = plan::create_run(&conn, &self.card, &self.options(), &HashSet::new()).unwrap();
        assert_eq!(plan::scan(&conn, run, &AtomicBool::new(false), &|_| {}).unwrap(), ScanEnd::Ready);
        run
    }

    fn items(&self, run: i64) -> HashMap<String, ImportItem> {
        db::load_items(&self.db.conn(), run).unwrap().into_iter().map(|i| (i.rel_path.clone(), i)).collect()
    }

    fn page(&self, run: i64) -> ImportPlanPage {
        plan::page(&self.db.conn(), run, None, 0, 1000, &HashSet::new()).unwrap()
    }

    fn edit(&self, run: i64, rels: &[&str], edit: ImportEdit) -> Result<(), ApiError> {
        let items = self.items(run);
        let ids: Vec<i64> = rels.iter().map(|r| items[*r].id).collect();
        plan::edit_items(&self.db.conn(), run, EditTarget::Items(&ids), &edit)
    }

    /// Catalog a folder with the app's scanner.
    fn catalog(&self, root: &Path) {
        let conn = self.db.conn();
        let id = crate::db::upsert_scan_root(&conn, root.to_str().unwrap(), "normal").unwrap();
        let result = crate::scanner::scan_directory(root, &conn, None, false, id);
        assert!(result.errors.is_empty(), "{:?}", result.errors);
    }

    fn file_id(&self, path: &Path) -> i64 {
        self.db
            .conn()
            .query_row("SELECT id FROM files WHERE path = ?1", [path.to_str().unwrap()], |r| r.get(0))
            .unwrap()
    }
}

fn dest(i: &ImportItem) -> &str {
    i.dest_rel.as_deref().unwrap_or("-")
}

fn tick(selected: bool) -> ImportEdit {
    ImportEdit { selected: Some(selected), ..Default::default() }
}

/// A light with a header of its own per `seq`.
fn light(object: &str, seq: u32) -> Vec<u8> {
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
fn bias(pixels: u8) -> Vec<u8> {
    fits(&[("IMAGETYP", "'BIAS'"), ASI, ("GAIN", "100"), ("DATE-LOC", "'2026-12-12T22:00:00'")], pixels)
}

// ---- what the capture programs write ----

enum Expect {
    /// Ticked as it is: type, night, target, folder.
    Right(ImageType, &'static str, Option<&'static str>, &'static str),
    /// In "Needs review": reasons and suggestion.
    Review(&'static [ImportReviewReason], Option<ImageType>),
}

#[test]
fn every_frame_of_every_capture_program_is_right_or_asked_about() {
    use Expect::*;
    use ImageType::*;
    use ImportReviewReason::*;
    let b = Bench::new();
    let zwo = ("INSTRUME", "'ZWO ASI2600MM Pro'");
    let cold = [("SET-TEMP", "-10.0"), ("CCD-TEMP", "-9.9"), ("GAIN", "100"), ("OFFSET", "50")];
    let with = |extra: &[(&'static str, &'static str)]| -> Vec<(&'static str, &'static str)> {
        [extra, &[zwo], &cold[..]].concat()
    };
    let air = ("INSTRUME", "'ZWO ASI2600MC Pro'");

    let frames: Vec<(&str, Vec<(&str, &str)>, Expect)> = vec![
        // NINA: DATE-LOC present, upper-case types.
        (
            "NINA/2026-12-12/LIGHT/2026-12-12_20-15-00_Ha_-10.00_300.00s_0001.fits",
            with(&[("IMAGETYP", "'LIGHT'"), ("OBJECT", "'M 31'"), ("FILTER", "'Ha'"), ("EXPTIME", "300.0"),
                   ("DATE-OBS", "'2026-12-13T04:15:00.000'"), ("DATE-LOC", "'2026-12-12T20:15:00.0000000'")]),
            Right(Light, "2026-12-12", Some("M 31"), "Lights/M 31/2026-12-12/Ha"),
        ),
        (
            "NINA/2026-12-12/LIGHT/2026-12-13_03-15-00_OIII_-10.00_300.00s_0044.fits",
            with(&[("IMAGETYP", "'LIGHT'"), ("OBJECT", "'M 31'"), ("FILTER", "'OIII'"), ("EXPTIME", "300.0"),
                   ("DATE-OBS", "'2026-12-13T11:15:00.000'"), ("DATE-LOC", "'2026-12-13T03:15:00.000'")]),
            Right(Light, "2026-12-12", Some("M 31"), "Lights/M 31/2026-12-12/OIII"),
        ),
        (
            "NINA/2026-12-13/FLAT/2026-12-13_07-30-00_Ha_-10.00_1.32s_0001.fits",
            with(&[("IMAGETYP", "'FLAT'"), ("OBJECT", "''"), ("FILTER", "'Ha'"), ("EXPTIME", "1.32"),
                   ("DATE-OBS", "'2026-12-13T15:30:00.000'"), ("DATE-LOC", "'2026-12-13T07:30:00.000'")]),
            Right(Flat, "2026-12-12", None, "Flats/ZWO ASI2600MM Pro/2026-12-12/Ha"),
        ),
        (
            "NINA/2026-12-13/DARKFLAT/2026-12-13_07-40-00__-10.00_1.32s_0001.fits",
            with(&[("IMAGETYP", "'DARKFLAT'"), ("EXPTIME", "1.32"), ("DATE-LOC", "'2026-12-13T07:40:00.000'")]),
            Right(DarkFlat, "2026-12-12", None, "Dark flats/ZWO ASI2600MM Pro/2026-12-12"),
        ),
        (
            "NINA/2026-12-13/DARK/2026-12-13_08-00-00__-10.00_300.00s_0001.fits",
            with(&[("IMAGETYP", "'DARK'"), ("EXPTIME", "300.0"), ("DATE-LOC", "'2026-12-13T08:00:00.000'")]),
            Right(Dark, "2026-12-12", None, "Darks/ZWO ASI2600MM Pro/300s_gain100_-10C"),
        ),
        (
            "NINA/2026-12-13/BIAS/2026-12-13_12-00-00__-10.00_0.00s_0001.fits",
            with(&[("IMAGETYP", "'BIAS'"), ("EXPTIME", "0.0"), ("DATE-LOC", "'2026-12-13T12:00:00.000'")]),
            Right(Bias, "2026-12-13", None, "Bias/ZWO ASI2600MM Pro/gain100"),
        ),
        (
            "NINA/2026-12-12/SNAPSHOT/2026-12-12_20-00-00_L_2.00s_0001.fits",
            with(&[("IMAGETYP", "'SNAPSHOT'"), ("EXPTIME", "2.0"), ("DATE-LOC", "'2026-12-12T20:00:00.000'")]),
            Review(&[NoType], None),
        ),
        (
            "NINA/2026-12-12/LIGHT/2026-12-12_19-00-00_Ha_-10.00_10.00s_0001.fits",
            with(&[("IMAGETYP", "'LIGHT'"), ("OBJECT", "''"), ("FILTER", "'Ha'"), ("DATE-LOC", "'2026-12-12T19:00:00.000'")]),
            Review(&[NoTarget], None),
        ),
        // ASIAIR: UTC only, dark flats called Dark.
        (
            "ASIAIR/Autorun/Light/M42/Light_M42_300.0s_Bin1_2600MC_gain100_20261212-203045_-10.0C_0001.fit",
            vec![("IMAGETYP", "'Light'"), ("OBJECT", "'M42'"), air, ("EXPTIME", "300.0"), ("DATE-OBS", "'2026-12-13T04:30:45.123456'")],
            Right(Light, "2026-12-12", Some("M42"), "Lights/M42/2026-12-12/Unknown"),
        ),
        (
            "ASIAIR/Autorun/Flat/Flat_1.0s_Bin1_2600MC_gain100_20261213-073045_-10.0C_0001.fit",
            vec![("IMAGETYP", "'Flat'"), ("OBJECT", "'M42'"), air, ("EXPTIME", "1.0"), ("DATE-OBS", "'2026-12-13T15:30:45.123456'")],
            Right(Flat, "2026-12-12", None, "Flats/ZWO ASI2600MC Pro/2026-12-12/Unknown"),
        ),
        (
            "ASIAIR/Autorun/Dark/Dark_300.0s_Bin1_2600MC_gain100_20261213-083045_-10.0C_0001.fit",
            vec![("IMAGETYP", "'Dark'"), air, ("EXPTIME", "300.0"), ("GAIN", "100"), ("CCD-TEMP", "-10.0"),
                 ("DATE-OBS", "'2026-12-13T16:30:45.123456'")],
            Right(Dark, "2026-12-12", None, "Darks/ZWO ASI2600MC Pro/300s_gain100_-10C"),
        ),
        (
            "ASIAIR/DarkFlat/Dark_1.0s_Bin1_2600MC_gain100_20261213-074045_-10.0C_0001.fit",
            vec![("IMAGETYP", "'Dark'"), air, ("EXPTIME", "1.0"), ("DATE-OBS", "'2026-12-13T15:40:45.123456'")],
            Review(&[TypeConflict], Some(DarkFlat)),
        ),
        (
            "ASIAIR/Flats/Dark_1.0s_Bin1_2600MC_gain100_20261213-074145_-10.0C_0001.fit",
            vec![("IMAGETYP", "'Dark'"), air, ("EXPTIME", "1.0"), ("DATE-OBS", "'2026-12-13T15:41:45.123456'")],
            Review(&[TypeConflict], Some(DarkFlat)),
        ),
        // SGP.
        (
            "SGP/Dark Shark Nebula/Dark Shark Nebula_600sec_1x1_L_frame1.fit",
            vec![("IMAGETYP", "'LIGHT'"), ("OBJECT", "'Dark Shark Nebula'"), ("FILTER", "'L'"), ASI, ("EXPTIME", "600"),
                 ("DATE-OBS", "'2026-12-13T05:00:00.0000000'"), ("DATE-LOC", "'2026-12-12T21:00:00.0000000'")],
            Right(Light, "2026-12-12", Some("Dark Shark Nebula"), "Lights/Dark Shark Nebula/2026-12-12/L"),
        ),
        // SharpCap: older versions write no type; the default type of newer ones is Light, whatever is being shot.
        (
            "SharpCap/2026-12-12/Capture/20_15_00/rawframes/frame_00001.fits",
            vec![ASI, ("EXPTIME", "10.0"), ("DATE-OBS", "'2026-12-13T04:15:00.1234567'")],
            Review(&[NoType], None),
        ),
        (
            "SharpCap/2026-12-12/Darks/20_45_00/rawframes/frame_00001.fits",
            vec![("IMAGETYP", "'Light'"), ("OBJECT", "'M13'"), ASI, ("EXPTIME", "10.0"), ("DATE-OBS", "'2026-12-13T04:45:00.1234567'")],
            Review(&[TypeConflict], Some(Dark)),
        ),
        // MaxIm: "Light Frame", the time in its own card or missing.
        (
            "MaxIm/M13-001Red.fit",
            vec![("IMAGETYP", "'Light Frame'"), ("OBJECT", "'M13'"), ("FILTER", "'Red'"), ASI,
                 ("DATE-OBS", "'2026-12-13'"), ("TIME-OBS", "'04:15:00'")],
            Right(Light, "2026-12-12", Some("M13"), "Lights/M13/2026-12-12/Red"),
        ),
        (
            "MaxIm/AutoFlat-Red-001.fit",
            vec![("IMAGETYP", "'Flat Field'"), ("FILTER", "'Red'"), ASI, ("DATE-OBS", "'2026-12-13T15:15:00'")],
            Right(Flat, "2026-12-12", None, "Flats/ASI2600MM/2026-12-12/Red"),
        ),
        (
            "MaxIm/Bias-001.fit",
            vec![("IMAGETYP", "'Bias Frame'"), ASI, ("DATE-OBS", "'2026-12-13'")],
            Review(&[NoDate], None),
        ),
        // Voyager.
        (
            "Voyager/M101/LIGHT/M101_LIGHT_R_180s_BIN1_-15C_001_20261213_121500_123_E.FIT",
            vec![("IMAGETYP", "'LIGHT'"), ("OBJECT", "'M101'"), ("FILTER", "'R'"), ASI, ("DATE-OBS", "'2026-12-13T12:15:00.123'")],
            Right(Light, "2026-12-12", Some("M101"), "Lights/M101/2026-12-12/R"),
        ),
        // Siril keeps the subs' type on a master.
        (
            "Siril/masters/master-dark_300s.fit",
            vec![("IMAGETYP", "'Dark'"), ASI, ("DATE-OBS", "'2026-12-13T12:15:00.123'")],
            Review(&[TypeConflict], Some(MasterDark)),
        ),
    ];
    for (n, (rel, cards, _)) in frames.iter().enumerate() {
        put(&b.card, rel, &fits(cards, n as u8));
    }

    // XISF from PixInsight.
    let mut xisf: Vec<(&str, Expect)> = Vec::new();
    {
        use crate::fits_writer::{write_xisf_f32, Card, CardValue};
        let mut write = |rel: &'static str, cards: &[(&str, &str)], expect| {
            let path = b.card.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let cards: Vec<Card> = cards.iter().map(|(k, v)| Card::new(k, CardValue::Str(v.to_string())).unwrap()).collect();
            write_xisf_f32(&path, 4, 2, 1, &[0.25; 8], &cards).unwrap();
            xisf.push((rel, expect));
        };
        write(
            "PixInsight/master/masterDark_BIN-1_6248x4176_EXPOSURE-300.00s.xisf",
            &[("IMAGETYP", "Master Dark"), ("INSTRUME", "ASI2600MM"), ("DATE-OBS", "2026-12-13T12:15:00.123")],
            Right(MasterDark, "2026-12-12", None, "Masters/ASI2600MM"),
        );
        write(
            "PixInsight/master/masterFlat_BIN-1_FILTER-Ha.xisf",
            &[("IMAGETYP", "Master Flat"), ("INSTRUME", "ASI2600MM"), ("FILTER", "Ha")],
            Review(&[NoDate], None),
        );
        write(
            "PixInsight/M33/Light_M33_0001.xisf",
            &[("IMAGETYP", "Light Frame"), ("OBJECT", "M33"), ("FILTER", "Ha"), ("DATE-LOC", "2026-12-12T23:15:00.123")],
            Right(Light, "2026-12-12", Some("M33"), "Lights/M33/2026-12-12/Ha"),
        );
    }
    put(&b.card, "NINA/2026-12-12/LIGHT/2026-12-12_23-59-00_Ha_0099.fits", b"SIMPLE  =");
    put(&b.card, "NINA/2026-12-12/session.json", b"{}");
    // The library has something in it already, so "unchanged" means something there too.
    put(&b.library, "lights/m42/keep.txt", b"mine");

    let (card_before, library_before) = (snapshot(&b.card), snapshot(&b.library));
    let run = b.scan();
    let items = b.items(run);
    let expected: Vec<(&str, Expect)> = frames.into_iter().map(|(rel, _, e)| (rel, e)).chain(xisf).collect();
    assert_eq!(items.len(), expected.len() + 1);
    for (rel, expect) in &expected {
        let i = &items[*rel];
        let file = rel.rsplit('/').next().unwrap();
        match expect {
            Right(t, night, target, folder) => {
                assert_eq!(i.review_reasons, [], "{rel}");
                assert!(i.selected, "{rel}");
                assert_eq!(i.image_type.as_ref(), Some(t), "{rel}");
                assert_eq!(i.night.unwrap().to_string(), *night, "{rel}");
                if *t == Light {
                    assert_eq!(i.object.as_deref(), *target, "{rel}");
                }
                // The two folders on disk keep their spelling.
                let folder = folder.replacen("Lights/M42/", "lights/m42/", 1).replacen("Lights/", "lights/", 1);
                assert_eq!(dest(i), format!("{folder}/{file}"), "{rel}");
            }
            Review(reasons, suggested) => {
                assert_eq!(i.review_reasons, *reasons, "{rel}");
                assert_eq!(i.suggested_type, *suggested, "{rel}");
                assert!(!i.selected && i.needs_review(), "{rel}");
            }
        }
    }
    let broken = &items["NINA/2026-12-12/LIGHT/2026-12-12_23-59-00_Ha_0099.fits"];
    assert_eq!(broken.review_reasons, [Unreadable]);
    assert!(broken.dest_rel.is_none());

    // Everything the plan does, and still not a byte or a time changed on either side.
    let page = b.page(run);
    assert_eq!(page.blockers, Vec::<String>::new());
    assert_eq!(page.run.other_files["json"], 1);
    assert_eq!(page.run.counts.found, page.items_total);
    let asked = expected.iter().filter(|(_, e)| matches!(e, Review(..))).count() + 1;
    assert_eq!(page.run.counts.needs_review, asked as i64);
    b.edit(run, &["MaxIm/Bias-001.fit"], tick(true)).unwrap();
    plan::set_options(&b.db.conn(), run, &ImportOptions { time_zone: Some("Asia/Tokyo".into()), ..b.options() }).unwrap();
    plan::recompute(&b.db.conn(), run).unwrap();
    assert!(card_before == snapshot(&b.card), "the source changed");
    assert!(library_before == snapshot(&b.library), "the library changed");
}

// ---- nights ----

#[test]
fn changing_the_zone_moves_the_night_of_frames_without_date_loc() {
    let b = Bench::new();
    let utc = ("DATE-OBS", "'2026-12-13T04:30:00'");
    put(&b.card, "utc.fits", &fits(&[("IMAGETYP", "'FLAT'"), ASI, ("FILTER", "'Ha'"), utc], 1));
    put(&b.card, "loc.fits", &fits(&[("IMAGETYP", "'FLAT'"), ASI, ("FILTER", "'Ha'"), utc, ("DATE-LOC", "'2026-12-12T20:30:00'")], 2));
    let run = b.scan();
    let nights = |b: &Bench| {
        let i = b.items(run);
        [dest(&i["utc.fits"]).to_string(), dest(&i["loc.fits"]).to_string()]
    };
    assert_eq!(nights(&b), ["Flats/ASI2600MM/2026-12-12/Ha/utc.fits", "Flats/ASI2600MM/2026-12-12/Ha/loc.fits"]);
    plan::set_options(&b.db.conn(), run, &ImportOptions { time_zone: Some("Australia/Sydney".into()), ..b.options() }).unwrap();
    assert_eq!(nights(&b), ["Flats/ASI2600MM/2026-12-13/Ha/utc.fits", "Flats/ASI2600MM/2026-12-12/Ha/loc.fits"]);
    assert_eq!(b.page(run).run.options.time_zone.as_deref(), Some("Australia/Sydney"));
}

// ---- destinations ----

#[test]
fn names_that_clash_get_numbers_and_folders_that_differ_in_case_are_one() {
    let b = Bench::new();
    put(&b.card, "a/L_001.fits", &light("M31", 1));
    put(&b.card, "b/l_001.FITS", &light("m31", 22));
    put(&b.card, "c/L_001.fits", &light("M31", 333));
    put(&b.card, "d/L_001_2.fits", &light("M31", 4444));
    let i = b.items(b.scan());
    assert_eq!(dest(&i["a/L_001.fits"]), "Lights/M31/2026-12-12/Ha/L_001.fits");
    assert_eq!(dest(&i["b/l_001.FITS"]), "Lights/M31/2026-12-12/Ha/l_001_2.FITS");
    assert_eq!(dest(&i["c/L_001.fits"]), "Lights/M31/2026-12-12/Ha/L_001_3.fits");
    assert_eq!(dest(&i["d/L_001_2.fits"]), "Lights/M31/2026-12-12/Ha/L_001_2_2.fits");
}

#[test]
fn files_already_in_the_library_are_adopted_or_stepped_around() {
    let b = Bench::new();
    let (one, two) = (light("M31", 1), light("M31", 2));
    put(&b.card, "same.fits", &one);
    put(&b.card, "other.fits", &two);
    put(&b.library, "LIGHTS/M31/2026-12-12/ha/SAME.fits", &one);
    // The same size, other bytes.
    put(&b.library, "LIGHTS/M31/2026-12-12/ha/other.fits", &light("M31", 3));
    // A folder with a file's name is in the way too.
    std::fs::create_dir_all(b.library.join("LIGHTS/M31/2026-12-12/ha/other_2.fits")).unwrap();
    let run = b.scan();
    let i = b.items(run);
    assert_eq!(dest(&i["same.fits"]), "LIGHTS/M31/2026-12-12/ha/SAME.fits");
    assert_eq!(dest(&i["other.fits"]), "LIGHTS/M31/2026-12-12/ha/other_3.fits");

    // Only what must be written counts against the free space.
    let page = b.page(run);
    let margin = 64 * 1024 * 1024;
    assert_eq!(page.space.required_bytes, two.len() as i64 + margin);
    assert!(page.space.free_bytes.is_some());
    let folder = ImportFolder {
        path: "LIGHTS/M31/2026-12-12/ha".into(),
        count: 2,
        bytes: (one.len() + two.len()) as i64,
        exists: true,
    };
    assert_eq!(page.folders, [folder]);
}

#[test]
fn an_unticked_frame_does_not_take_a_name_from_a_ticked_one() {
    let b = Bench::new();
    put(&b.card, "a/L_001.fits", &light("M31", 1));
    put(&b.card, "b/L_001.fits", &light("M31", 2));
    let run = b.scan();
    b.edit(run, &["a/L_001.fits"], tick(false)).unwrap();
    let i = b.items(run);
    assert_eq!(dest(&i["b/L_001.fits"]), "Lights/M31/2026-12-12/Ha/L_001.fits");
    assert_eq!(b.page(run).folders[0].count, 1);
}

// ---- already imported ----

#[test]
fn a_frame_in_the_catalog_is_known_whatever_its_name() {
    let b = Bench::new();
    put(&b.library, "old/L_1.fits", &light("M31", 1));
    let rejected = put(&b.library, "old/L_2.fits", &light("M31", 2));
    put(&b.library, "old/B_1.fits", &bias(1));
    b.catalog(&b.library);
    crate::db::add_to_black_hole(&b.db.conn(), b.file_id(&rejected), "test", rejected.to_str().unwrap()).unwrap();

    put(&b.card, "renamed.fits", &light("M31", 1));
    put(&b.card, "rejected.fits", &light("M31", 2));
    put(&b.card, "B_1.fits", &bias(1));
    put(&b.card, "B_2.fits", &bias(2)); // the header of B_1, another image
    put(&b.card, "new.fits", &light("M31", 3));
    let run = b.scan();
    let i = b.items(run);
    for (rel, known, selected) in [
        ("renamed.fits", ImportKnown::InCatalog, false),
        ("rejected.fits", ImportKnown::Rejected, false),
        ("B_1.fits", ImportKnown::InCatalog, false),
        ("B_2.fits", ImportKnown::New, true),
        ("new.fits", ImportKnown::New, true),
    ] {
        assert_eq!((i[rel].known, i[rel].selected), (known, selected), "{rel}");
        assert_eq!(i[rel].review_reasons, [], "{rel}");
        assert_eq!(i[rel].known_file_id.is_some(), known != ImportKnown::New, "{rel}");
    }
    assert_eq!(i["B_1.fits"].header_fingerprint, i["B_2.fits"].header_fingerprint);
    assert_eq!(b.page(run).run.counts.known, 3);
    // The user may still tick one.
    b.edit(run, &["renamed.fits"], tick(true)).unwrap();
    assert!(b.items(run)["renamed.fits"].selected);
}

#[test]
fn a_catalog_file_that_cannot_be_read_leaves_the_question_open() {
    let b = Bench::new();
    let kept = put(&b.library, "old/L_1.fits", &light("M31", 1));
    b.catalog(&b.library);
    std::fs::remove_file(&kept).unwrap();
    put(&b.card, "L_1.fits", &light("M31", 1));
    let run = b.scan();
    let i = &b.items(run)["L_1.fits"];
    assert_eq!((i.known, i.selected), (ImportKnown::New, false));
    assert_eq!(i.review_reasons, [ImportReviewReason::PossibleDuplicate]);
    // A correction does not answer it, a tick does.
    b.edit(run, &["L_1.fits"], ImportEdit { filter: Some(Some("OIII".into())), ..Default::default() }).unwrap();
    assert!(b.items(run)["L_1.fits"].needs_review());
    b.edit(run, &["L_1.fits"], tick(true)).unwrap();
    let i = &b.items(run)["L_1.fits"];
    assert!(i.selected && i.reviewed && !i.needs_review());
}

#[test]
fn a_frame_inside_a_catalogued_zip_is_compared_through_the_zips_directory() {
    use crate::archive::models::ArchiveCompression;
    use crate::zip_store::scan::test_support::make_zip;
    let b = Bench::new();
    let entries = [("night/L_1.fits", light("M31", 1)), ("night/B_1.fits", bias(1))];
    let zip = make_zip(&b.library, "night.zip", &entries, ArchiveCompression::Deflate);
    b.catalog(&b.library);
    put(&b.card, "L_1.fits", &light("M31", 1));
    put(&b.card, "B_2.fits", &bias(2));
    let i = b.items(b.scan());
    assert_eq!(i["L_1.fits"].known, ImportKnown::InCatalog);
    assert_eq!((i["B_2.fits"].known, i["B_2.fits"].selected), (ImportKnown::New, true));
    std::fs::remove_file(zip).unwrap();
    let i = b.items(b.scan());
    assert_eq!(i["L_1.fits"].review_reasons, [ImportReviewReason::PossibleDuplicate]);
}

#[test]
fn an_earlier_import_is_remembered_after_its_catalog_row_is_gone() {
    let b = Bench::new();
    put(&b.card, "L_1.fits", &light("M31", 1));
    let two = put(&b.card, "L_2.fits", &light("M31", 2));
    put(&b.card, "B_1.fits", &bias(1));
    let first = b.scan();
    // What the copy and the catalog step leave behind; L_1 with the full hash alone.
    let conn = b.db.conn();
    let set = |rel: &str, sample: Option<String>, file_id: Option<i64>| {
        let full = crate::package::xxh3_full_file(&b.card.join(rel)).unwrap();
        conn.execute(
            "UPDATE import_items SET copy_status = 'cataloged', full_hash = ?1, sample_hash = ?2, file_id = ?3
             WHERE run_id = ?4 AND rel_path = ?5",
            params![full, sample, file_id, first, rel],
        )
        .unwrap();
    };
    set("L_1.fits", None, Some(999));
    set("L_2.fits", Some(crate::duplicates::compute_xxhash(&two).unwrap()), None);
    set("B_1.fits", None, None);
    conn.execute("UPDATE import_runs SET status = 'done' WHERE id = ?1", [first]).unwrap();

    put(&b.card, "B_1.fits", &bias(9));
    let i = b.items(b.scan());
    assert_eq!(i["L_1.fits"].known, ImportKnown::ImportedBefore);
    assert_eq!(i["L_2.fits"].known, ImportKnown::ImportedBefore);
    assert!(!i["L_1.fits"].selected && i["L_1.fits"].known_file_id.is_none());
    assert_eq!((i["B_1.fits"].known, i["B_1.fits"].selected), (ImportKnown::New, true));
}

#[test]
fn the_same_frame_twice_in_the_source_is_imported_once() {
    let b = Bench::new();
    put(&b.card, "a/L_1.fits", &light("M31", 1));
    put(&b.card, "backup/copy of L_1.fits", &light("M31", 1));
    put(&b.card, "a/B_1.fits", &bias(1));
    put(&b.card, "a/B_2.fits", &bias(2));
    let i = b.items(b.scan());
    assert_eq!((i["a/L_1.fits"].known, i["a/L_1.fits"].selected), (ImportKnown::New, true));
    let copy = &i["backup/copy of L_1.fits"];
    assert_eq!((copy.known, copy.selected), (ImportKnown::DuplicateInSource, false));
    assert!(i["a/B_1.fits"].selected && i["a/B_2.fits"].selected);
}

#[test]
fn the_apps_own_products_are_listed_and_cannot_be_ticked() {
    let b = Bench::new();
    let base = [("IMAGETYP", "'Light'"), ("OBJECT", "'M31'"), ("DATE-LOC", "'2026-12-12T22:00:00'")];
    let cards = |extra: &[(&'static str, &'static str)]| fits(&[&base[..], extra].concat(), 1);
    put(&b.card, "calibrated.fits", &cards(&[("CALSTAT", "'BDF'"), ("ATH_CSRC", "'uuid'")]));
    put(&b.card, "registered.fits", &cards(&[("ATH_REG", "T")]));
    put(&b.card, "stack.fits", &cards(&[("ATH_STK", "T")]));
    put(&b.card, "starloom.fits", &cards(&[("SLM_PLV", "3")]));
    put(&b.card, "starloom master.fits", &cards(&[("SLM_PLV", "3"), ("SLM_MSV", "1")]));
    let run = b.scan();
    let i = b.items(run);
    for rel in ["calibrated.fits", "registered.fits", "stack.fits", "starloom.fits"] {
        assert_eq!((i[rel].known, i[rel].selected), (ImportKnown::AppOutput, false), "{rel}");
        assert!(i[rel].dest_rel.is_none(), "{rel}");
        assert!(matches!(b.edit(run, &[rel], tick(true)), Err(ApiError::Invalid(_))), "{rel}");
    }
    assert_ne!(i["starloom master.fits"].known, ImportKnown::AppOutput);
}

// ---- edits ----

#[test]
fn ticks_and_corrections_by_item_and_by_group() {
    let b = Bench::new();
    for n in 1..=3 {
        put(&b.card, &format!("Flats/x_{n}.fits"), &light("M31", n));
        put(&b.card, &format!("ok/L_{n}.fits"), &light("M33", n + 10));
    }
    put(&b.card, "Flats/broken.fits", b"nothing");
    let run = b.scan();
    let page = b.page(run);
    let sections: Vec<(ImportSection, i64, i64)> =
        page.groups.iter().map(|g| (g.section, g.count, g.selected_count)).collect();
    // The three conflicts, the broken file (undated, so last of its section), then what is ready.
    assert_eq!(sections, [(ImportSection::Review, 3, 0), (ImportSection::Review, 1, 0), (ImportSection::New, 3, 3)]);
    assert_eq!(page.groups[0].target.as_deref(), Some("M31"));

    let group = |edit: &ImportEdit, id: &str| plan::edit_items(&b.db.conn(), run, EditTarget::Group(id), edit);
    let flat = ImportEdit { frame_type: Some(Some(ImageType::Flat)), ..Default::default() };
    group(&flat, &page.groups[0].id).unwrap();
    let i = &b.items(run)["Flats/x_1.fits"];
    assert_eq!((i.selected, i.reviewed, i.review_reasons.len()), (true, true, 0));
    assert_eq!(dest(i), "Flats/ASI2600MM/2026-12-12/Ha/x_1.fits");
    assert_eq!(i.image_type, Some(ImageType::Light), "the detected value stays");
    // The group is gone under its old id.
    assert!(matches!(group(&flat, &page.groups[0].id), Err(ApiError::NotFound(_))));

    // Untick, and no other edit ticks it again.
    b.edit(run, &["Flats/x_1.fits"], tick(false)).unwrap();
    b.edit(run, &["Flats/x_1.fits"], ImportEdit { filter: Some(Some("OIII".into())), ..Default::default() }).unwrap();
    assert!(!b.items(run)["Flats/x_1.fits"].selected);
    b.edit(run, &["Flats/x_1.fits"], tick(true)).unwrap();
    assert_eq!(dest(&b.items(run)["Flats/x_1.fits"]), "Flats/ASI2600MM/2026-12-12/OIII/x_1.fits");

    // `null` drops the correction, and with it the answer.
    let back = ImportEdit { frame_type: Some(None), ..Default::default() };
    b.edit(run, &["Flats/x_1.fits"], back).unwrap();
    let i = &b.items(run)["Flats/x_1.fits"];
    assert_eq!(i.review_reasons, [ImportReviewReason::TypeConflict]);
    assert!(!i.selected && i.needs_review() && i.edit_type.is_none());
    assert_eq!(i.edit_filter.as_deref(), Some("OIII"));

    // A correction and an untick in one edit: the untick stands.
    let both = ImportEdit { selected: Some(false), ..flat.clone() };
    b.edit(run, &["Flats/x_1.fits"], both).unwrap();
    let i = &b.items(run)["Flats/x_1.fits"];
    assert!(!i.selected && i.reviewed);
}

#[test]
fn a_new_question_opens_a_settled_frame_again() {
    let b = Bench::new();
    let flat = fits(&[("IMAGETYP", "'FLAT'"), ASI, ("FILTER", "'Ha'"), ("DATE-LOC", "'2026-12-12T22:00:00'")], 1);
    put(&b.card, "x.fits", &flat);
    let run = b.scan();
    assert!(b.items(run)["x.fits"].selected);
    b.edit(run, &["x.fits"], ImportEdit { frame_type: Some(Some(ImageType::Light)), ..Default::default() }).unwrap();
    let i = &b.items(run)["x.fits"];
    assert_eq!((i.selected, &i.review_reasons[..]), (false, &[ImportReviewReason::NoTarget][..]));
    // Blank is no answer; a name is.
    b.edit(run, &["x.fits"], ImportEdit { target: Some(Some("  ".into())), ..Default::default() }).unwrap();
    assert!(b.items(run)["x.fits"].needs_review());
    let edit = ImportEdit { target: Some(Some(" M81 ".into())), camera: Some(Some("QHY600".into())), ..Default::default() };
    b.edit(run, &["x.fits"], edit).unwrap();
    let i = &b.items(run)["x.fits"];
    assert!(i.selected);
    assert_eq!(dest(i), "Lights/M81/2026-12-12/Ha/x.fits");
}

#[test]
fn an_unreadable_file_refuses_a_tick() {
    let b = Bench::new();
    put(&b.card, "broken.fits", b"nothing");
    put(&b.card, "L_1.fits", &light("M31", 1));
    let run = b.scan();
    assert!(matches!(b.edit(run, &["broken.fits"], tick(true)), Err(ApiError::Invalid(_))));
    // Among others it is passed over.
    b.edit(run, &["L_1.fits"], tick(false)).unwrap();
    b.edit(run, &["broken.fits", "L_1.fits"], tick(true)).unwrap();
    let i = b.items(run);
    assert!(i["L_1.fits"].selected && !i["broken.fits"].selected);
    // Correcting it does not make it readable.
    b.edit(run, &["broken.fits"], ImportEdit { frame_type: Some(Some(ImageType::Dark)), ..Default::default() }).unwrap();
    assert_eq!(b.items(run)["broken.fits"].review_reasons, [ImportReviewReason::Unreadable]);
}

#[test]
fn edits_that_cannot_be_made_are_refused() {
    let b = Bench::new();
    put(&b.card, "L_1.fits", &light("M31", 1));
    let run = b.scan();
    let conn = b.db.conn();
    let edit = |target| plan::edit_items(&conn, run, target, &tick(false));
    assert!(matches!(edit(EditTarget::Items(&[123_456])), Err(ApiError::NotFound(_))));
    assert!(matches!(edit(EditTarget::Items(&[])), Err(ApiError::NotFound(_))));
    assert!(matches!(edit(EditTarget::Group("nonsense")), Err(ApiError::NotFound(_))));
    let mut options = b.options();
    options.templates.flat = "Flats/{colour}".into();
    let refused = plan::set_options(&conn, run, &options);
    assert!(matches!(refused, Err(ApiError::Invalid(m)) if m.contains("{colour}")));
    let zone = ImportOptions { time_zone: Some("Mars/Olympus".into()), ..b.options() };
    assert!(matches!(plan::set_options(&conn, run, &zone), Err(ApiError::Invalid(_))));
    let relative = ImportOptions { library_path: Some("Astro".into()), ..b.options() };
    assert!(matches!(plan::set_options(&conn, run, &relative), Err(ApiError::Invalid(_))));

    conn.execute("UPDATE import_runs SET status = 'copying' WHERE id = ?1", [run]).unwrap();
    assert!(matches!(edit(EditTarget::Items(&[1])), Err(ApiError::Conflict(_))));
    assert!(matches!(plan::set_options(&conn, run, &b.options()), Err(ApiError::Conflict(_))));
}

#[test]
fn an_edit_tells_absent_from_null() {
    let e: ImportEdit = serde_json::from_str(r#"{"frameType": null, "target": "M31"}"#).unwrap();
    assert_eq!(e.frame_type, Some(None));
    assert_eq!(e.target, Some(Some("M31".into())));
    assert!(e.filter.is_none() && e.camera.is_none() && e.selected.is_none());
    let e: ImportEdit = serde_json::from_str(r#"{"selected": true, "frameType": "DarkFlat"}"#).unwrap();
    assert_eq!((e.selected, e.frame_type), (Some(true), Some(Some(ImageType::DarkFlat))));
}

// ---- pages and what stands in the way ----

#[test]
fn groups_are_ordered_and_page_their_own_items() {
    let b = Bench::new();
    let dated = |t: &str, object: &str, filter: &str, date: &str, seq: u32| {
        let q = |s: &str| format!("'{s}'");
        let (t, object, filter, date, seq) = (q(t), q(object), q(filter), q(date), seq.to_string());
        fits(
            &[("IMAGETYP", &t), ("OBJECT", &object), ("FILTER", &filter), ("DATE-LOC", &date), ("EXPTIME", "60.0"), ("SEQNUM", &seq)],
            0,
        )
    };
    let (n1, n2) = ("2026-12-11T22:00:00", "2026-12-12T22:00:00");
    put(&b.card, "1.fits", &dated("LIGHT", "M33", "Ha", n2, 1));
    put(&b.card, "2.fits", &dated("LIGHT", "M31", "OIII", n2, 2));
    put(&b.card, "3.fits", &dated("LIGHT", "M31", "Ha", n2, 3));
    put(&b.card, "4.fits", &dated("LIGHT", "M31", "Ha", n2, 4));
    put(&b.card, "5.fits", &dated("LIGHT", "M33", "Ha", n1, 5));
    // One set of darks, whatever target and filter were left in the capture program.
    put(&b.card, "6.fits", &dated("DARK", "M31", "Ha", n2, 6));
    put(&b.card, "7.fits", &dated("DARK", "M33", "L", n2, 7));
    put(&b.card, "8.fits", &dated("LIGHT", "O'Neil | \"x\"", "Ha", "nonsense", 8));
    let run = b.scan();
    let page = b.page(run);
    let shown: Vec<String> = page
        .groups
        .iter()
        .map(|g| {
            let night = g.night.map(|n| n.to_string()).unwrap_or("-".into());
            let or = |v: &Option<String>| v.clone().unwrap_or("-".into());
            format!("{} {night} {} {:?} {} {}", g.section.as_str(), or(&g.target), g.frame_type.clone().unwrap(), or(&g.filter), g.count)
        })
        .collect();
    assert_eq!(shown[1..], [
        "new 2026-12-11 M33 Light Ha 1",
        "new 2026-12-12 M31 Light Ha 2",
        "new 2026-12-12 M31 Light OIII 1",
        "new 2026-12-12 M33 Light Ha 1",
        "new 2026-12-12 - Dark - 2",
    ]);
    assert!(shown[0].starts_with("review - O"), "{}", shown[0]);
    let m31 = &page.groups[2];
    assert_eq!((m31.total_exposure, m31.selected_count), (120.0, 2));

    let conn = b.db.conn();
    let items = |group: &str, offset, limit| {
        let p = plan::page(&conn, run, Some(group), offset, limit, &HashSet::new()).unwrap();
        (p.items.into_iter().map(|i| i.rel_path).collect::<Vec<_>>(), p.items_total)
    };
    assert_eq!(items(&m31.id, 0, 10), (vec!["3.fits".into(), "4.fits".into()], 2));
    assert_eq!(items(&m31.id, 1, 1), (vec!["4.fits".into()], 2));
    assert_eq!(items(&page.groups[0].id, 0, 10).0, ["8.fits"]);
    assert_eq!(items(&page.groups[5].id, 0, 0), (vec![], 2));
    assert_eq!(items("nonsense", 0, 10), (vec![], 0));
}

#[test]
fn what_stands_in_the_way_is_said() {
    let b = Bench::new();
    put(&b.card, "deep/L_1.fits", &light("M31", 1));
    let run = b.scan();
    let conn = b.db.conn();
    let text = |p: &Path| Some(p.to_string_lossy().into_owned());
    let blockers = |options: ImportOptions| {
        plan::set_options(&conn, run, &options).unwrap();
        plan::page(&conn, run, None, 0, 0, &HashSet::new()).unwrap().blockers.join(" ")
    };
    assert_eq!(blockers(b.options()), "");
    assert!(blockers(ImportOptions { library_path: None, ..b.options() }).contains("Choose a library folder"));
    let base = b.card.parent().unwrap();
    for inside in [b.card.join("deep"), b.card.clone(), base.to_path_buf()] {
        let said = blockers(ImportOptions { library_path: text(&inside), ..b.options() });
        assert!(said.contains("source and the library"), "{}: {said}", inside.display());
    }
    assert!(blockers(ImportOptions { library_path: text(&b.library.join("gone")), ..b.options() }).contains("is not there"));
    let second = |p: &Path| ImportOptions { second_copy_path: text(p), ..b.options() };
    assert!(blockers(second(&b.card)).contains("second copy and the source"));
    assert!(blockers(second(&b.library)).contains("second copy and the library"));
    let elsewhere = base.join("second");
    std::fs::create_dir(&elsewhere).unwrap();
    assert_eq!(blockers(second(&elsewhere)), "");
    let space = b.page(run).space;
    assert_eq!(space.second_required_bytes, Some(space.required_bytes));

    // A folder with its own use, and a folder that holds a monitored one.
    crate::db::upsert_scan_root(&conn, base.join("library").to_str().unwrap(), "sync_incoming").unwrap();
    assert!(blockers(b.options()).contains("has its own use"));
    conn.execute("DELETE FROM scan_roots", []).unwrap();
    let inner = b.library.join("2025");
    std::fs::create_dir(&inner).unwrap();
    crate::db::upsert_scan_root(&conn, inner.to_str().unwrap(), "normal").unwrap();
    assert!(blockers(b.options()).contains("monitored folder"));
    assert_eq!(blockers(ImportOptions { library_path: text(&inner), ..b.options() }), "");

    b.edit(run, &["deep/L_1.fits"], tick(false)).unwrap();
    assert!(b.page(run).blockers.contains(&"No frames are ticked.".to_string()));
}

// ---- runs ----

#[test]
fn a_new_scan_deletes_runs_that_copied_nothing_and_no_other() {
    let b = Bench::new();
    put(&b.card, "L_1.fits", &light("M31", 1));
    let conn = b.db.conn();
    let run = |status: &str, copied: bool| {
        let id = db::insert_run(&conn, "/gone", &ImportOptions::default()).unwrap();
        conn.execute("UPDATE import_runs SET status = ?2 WHERE id = ?1", params![id, status]).unwrap();
        conn.execute(
            "INSERT INTO import_items (run_id, source_path, rel_path, file_name, size, modified_at, format, copy_status, updated_at)
             VALUES (?1, 'x', 'x', 'x', 1, '', 'FITS', ?2, '')",
            params![id, if copied { "placed" } else { "pending" }],
        )
        .unwrap();
        id
    };
    let gone = [run("scanning", false), run("ready", false), run("failed", false), run("cancelled", false)];
    let kept = [run("cancelled", true), run("copying", false), run("interrupted", false), run("done", true)];
    let busy = run("scanning", false);
    let running = HashSet::from([busy]);
    let new = plan::create_run(&conn, &b.card, &b.options(), &running).unwrap();

    let left: Vec<i64> = db::list_runs(&conn, &running).unwrap().iter().map(|r| r.id).collect();
    assert_eq!(left, [new, busy, kept[3], kept[2], kept[1], kept[0]]);
    let orphans: i64 = conn
        .query_row("SELECT COUNT(*) FROM import_items WHERE run_id NOT IN (SELECT id FROM import_runs)", [], |r| r.get(0))
        .unwrap();
    assert_eq!(orphans, 0, "{gone:?}");

    // An active status is believed only while a worker is on the run.
    let status = |id, running: &HashSet<i64>| db::get_run(&conn, id, running).unwrap().unwrap().status;
    assert_eq!(status(busy, &running), ImportRunStatus::Scanning);
    assert_eq!(status(busy, &HashSet::new()), ImportRunStatus::Interrupted);
    assert_eq!(status(kept[1], &running), ImportRunStatus::Interrupted);
    assert_eq!(status(kept[3], &running), ImportRunStatus::Done);
}

#[test]
fn a_scan_that_ends_early_says_how() {
    let b = Bench::new();
    put(&b.card, "L_1.fits", &light("M31", 1));
    let conn = b.db.conn();
    let run = plan::create_run(&conn, &b.card, &b.options(), &HashSet::new()).unwrap();
    assert_eq!(plan::scan(&conn, run, &AtomicBool::new(true), &|_| {}).unwrap(), ScanEnd::Cancelled);
    assert_eq!(b.page(run).run.status, ImportRunStatus::Cancelled);
    assert_eq!(b.page(run).items_total, 0);

    let run = plan::create_run(&conn, &b.card, &b.options(), &HashSet::new()).unwrap();
    std::fs::remove_dir_all(&b.card).unwrap();
    assert!(plan::scan(&conn, run, &AtomicBool::new(false), &|_| {}).is_err());
    let failed = b.page(run).run;
    assert_eq!(failed.status, ImportRunStatus::Failed);
    assert!(failed.error.unwrap().contains("cannot be opened"));
    assert!(matches!(plan::create_run(&conn, &b.card, &b.options(), &HashSet::new()), Err(ApiError::Invalid(_))));
}

/// Options set while the source is being read are the ones the plan is made with.
#[test]
fn options_can_change_during_the_scan() {
    let b = Bench::new();
    put(&b.card, "L_1.fits", &light("M31", 1));
    let conn = b.db.conn();
    let run = plan::create_run(&conn, &b.card, &ImportOptions::default(), &HashSet::new()).unwrap();
    let mut options = b.options();
    options.templates.light = "{target}".into();
    let change = |p: source::SourceProgress<'_>| {
        if p.phase == source::SourcePhase::Reading {
            plan::set_options(&b.db.conn(), run, &options).unwrap();
        }
    };
    plan::scan(&conn, run, &AtomicBool::new(false), &change).unwrap();
    assert_eq!(dest(&b.items(run)["L_1.fits"]), "M31/L_1.fits");
}

// ---- schema ----

#[test]
fn the_tables_appear_on_a_new_and_on_an_older_database() {
    let tables = |conn: &Connection| -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('import_runs', 'import_items',
                'idx_import_items_run_status', 'idx_import_items_fingerprint', 'idx_import_items_full_hash')",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    let conn = Connection::open_in_memory().unwrap();
    crate::db::init_db(&conn).unwrap();
    assert_eq!(tables(&conn), 5);
    let run = db::insert_run(&conn, "/card", &ImportOptions::default()).unwrap();
    crate::db::init_db(&conn).unwrap();
    assert_eq!(tables(&conn), 5);
    assert!(db::get_run(&conn, run, &HashSet::new()).unwrap().is_some(), "a second init keeps the rows");

    // A database of the release before import, with a frame in it.
    conn.execute_batch("DROP TABLE import_items; DROP TABLE import_runs;").unwrap();
    crate::db::test_support::seed_frames(&conn, "/old/", 1);
    crate::db::init_db(&conn).unwrap();
    assert_eq!(tables(&conn), 5);
    let files: i64 = conn.query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0)).unwrap();
    assert_eq!(files, 1);
}

/// 1 500 frames on connections that bind at most 999 values: scan, comparison, edits by id and by group, pages.
#[test]
fn more_frames_than_a_statement_can_bind() {
    const N: u32 = 1500;
    let b = Bench::with(|path| Database::new_for_test_with_lowered_variable_limit(path).unwrap());
    for n in 0..N {
        put(&b.card, &format!("L_{n:04}.fits"), &light("M31", n));
    }
    let run = b.scan();
    let ids: Vec<i64> = b.items(run).values().map(|i| i.id).collect();
    assert_eq!(ids.len(), N as usize);
    let conn = b.db.conn();
    plan::edit_items(&conn, run, EditTarget::Items(&ids), &tick(false)).unwrap();
    assert_eq!(b.page(run).run.counts.selected, 0);
    let group = b.page(run).groups[0].id.clone();
    plan::edit_items(&conn, run, EditTarget::Group(&group), &tick(true)).unwrap();
    let page = b.page(run);
    assert_eq!((page.run.counts.selected, page.items_total, page.items.len()), (N as i64, N as i64, 1000));

    conn.execute("UPDATE import_items SET copy_status = 'placed', full_hash = 'x', sample_hash = 'x'", []).unwrap();
    conn.execute("UPDATE import_runs SET status = 'done'", []).unwrap();
    assert_eq!(b.page(b.scan()).run.counts.known, 0);
}
