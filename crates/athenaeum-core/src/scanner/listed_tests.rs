use super::*;
use crate::db::schema::init_db;
use crate::events::NullEmitter;
use crate::fits_writer::{write_xisf_f32, Card, CardValue};
use crate::zip_store::scan::test_support::{fits_bytes_typed, light, make_zip};
use rusqlite::params;
use tempfile::TempDir;

fn open_db(root: &Path) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    init_db(&conn).unwrap();
    conn.execute("INSERT INTO scan_roots (id, path) VALUES (1, ?1)", params![root.to_str().unwrap()]).unwrap();
    conn
}

/// Writes a frame of `imagetyp` taken at `date`; `seq` makes its header unique.
fn write_frame(root: &Path, rel: &str, imagetyp: &str, date: &str, seq: u32) -> PathBuf {
    let path = rel.split('/').fold(root.to_path_buf(), |p, part| p.join(part));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let cards = [
        format!("DATE-OBS= '{date}'"),
        "EXPTIME =                 60.0".to_string(),
        "GAIN    =                100.0".to_string(),
        "CCD-TEMP=                -10.0".to_string(),
        "FILTER  = 'Ha      '".to_string(),
        format!("SEQNUM  = {seq:>20}"),
    ];
    std::fs::write(&path, fits_bytes_typed(imagetyp, &cards)).unwrap();
    path
}

/// Lights of two nights (one of them XISF), raw calibration frames of every kind and two masters.
fn write_library(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for (i, date) in ["2026-01-10T22:00:00", "2026-01-10T22:05:00", "2026-01-12T23:00:00"].iter().enumerate() {
        files.push(write_frame(root, &format!("Lights/M33/L_{i}.fits"), "Light", date, i as u32));
    }
    let xisf = root.join("Lights").join("M33").join("L_9.xisf");
    let cards = vec![
        Card::new("IMAGETYP", CardValue::Str("Light".into())).unwrap(),
        Card::new("OBJECT", CardValue::Str("M33".into())).unwrap(),
        Card::new("DATE-OBS", CardValue::Str("2026-01-12T23:05:00".into())).unwrap(),
    ];
    write_xisf_f32(&xisf, 2, 2, 1, &[0.0, 0.25, 0.5, 1.0], &cards).unwrap();
    files.push(xisf);
    for (k, (kind, hour)) in [("Flat", 6), ("Dark", 7), ("Bias", 8), ("DarkFlat", 9)].iter().enumerate() {
        for i in 0..3u32 {
            let date = format!("2026-01-11T{hour:02}:0{i}:00");
            files.push(write_frame(root, &format!("Calibration/{kind}/{kind}_{i}.fits"), kind, &date, 100 + 10 * k as u32 + i));
        }
    }
    files.push(write_frame(root, "Masters/MD.fits", "Master Dark", "2026-01-01T12:00:00", 200));
    files.push(write_frame(root, "Masters/MF.fits", "Master Flat", "2026-01-01T13:00:00", 201));
    files
}

fn plain(files: &[PathBuf]) -> Vec<ListedFile> {
    files.iter().map(|p| ListedFile { path: p.clone(), correction: FrameCorrection::default() }).collect()
}

fn corrected(path: &Path, correction: FrameCorrection) -> ListedFile {
    ListedFile { path: path.to_path_buf(), correction }
}

fn to_type(image_type: ImageType) -> FrameCorrection {
    FrameCorrection { image_type: Some(image_type), ..Default::default() }
}

fn scan_list(conn: &Connection, root: &Path, files: &[ListedFile]) -> ListedScan {
    scan_listed_files(conn, &NullEmitter, root, 1, false, files, Arc::new(AtomicBool::new(false)))
}

fn scan_folder(conn: &Connection, root: &Path) -> ScanResult {
    scan_directory_parallel(root, 1, conn, &NullEmitter, Arc::new(AtomicBool::new(false)), false)
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

/// Every row of `sql` as text, sorted; row ids, uuids and write times are left out.
fn dump(conn: &Connection, sql: &str) -> Vec<String> {
    const VOLATILE: [&str; 9] =
        ["id", "file_id", "frame_id", "set_id", "group_id", "calibration_set_id", "uuid", "created_at", "updated_at"];
    let mut stmt = conn.prepare(sql).unwrap();
    let names: Vec<String> = stmt.column_names().iter().map(|n| n.to_string()).collect();
    let mut rows: Vec<String> = stmt
        .query_map([], |r| {
            let mut line = String::new();
            for (i, name) in names.iter().enumerate().filter(|(_, n)| !VOLATILE.contains(&n.as_str())) {
                line.push_str(&format!("{name}={:?};", r.get::<_, rusqlite::types::Value>(i)?));
            }
            Ok(line)
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    rows.sort();
    rows
}

/// Table by table, what a scan leaves behind.
fn catalog(conn: &Connection) -> Vec<(&'static str, Vec<String>)> {
    let members = "(SELECT group_concat(p, '|') FROM (SELECT f.path AS p FROM calibration_set_frames csf
                     JOIN frames fr ON fr.id = csf.frame_id JOIN files f ON f.id = fr.file_id
                    WHERE csf.set_id = cs.id ORDER BY f.path)) AS members";
    vec![
        ("files", dump(conn, "SELECT * FROM files")),
        ("frames", dump(conn, "SELECT f.path, fr.* FROM frames fr JOIN files f ON f.id = fr.file_id")),
        ("fits_header", dump(conn, "SELECT f.path, h.* FROM fits_header h JOIN files f ON f.id = h.file_id")),
        ("calibration_set", dump(conn, &format!("SELECT {members}, cs.* FROM calibration_set cs"))),
        (
            "calibration_set_to_frames",
            dump(conn, &format!("SELECT {members}, l.* FROM calibration_set_to_frames l JOIN calibration_set cs ON cs.id = l.calibration_set_id")),
        ),
        (
            "duplicate_groups",
            dump(conn, "SELECT f.path, g.* FROM duplicate_group_files d JOIN duplicate_groups g ON g.id = d.group_id JOIN files f ON f.id = d.file_id"),
        ),
        ("folder_similarity", dump(conn, "SELECT * FROM folder_similarity")),
    ]
}

/// `(imagetyp, members)` of the calibration sets holding the frame at `path`.
fn sets_of(conn: &Connection, path: &Path) -> Vec<(String, i64)> {
    let mut stmt = conn
        .prepare(
            "SELECT cs.imagetyp, (SELECT COUNT(*) FROM calibration_set_frames m WHERE m.set_id = cs.id)
             FROM calibration_set cs JOIN calibration_set_frames csf ON csf.set_id = cs.id
             JOIN frames fr ON fr.id = csf.frame_id JOIN files f ON f.id = fr.file_id
             WHERE f.path = ?1 ORDER BY cs.id",
        )
        .unwrap();
    stmt.query_map([path.to_str().unwrap()], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn frame_of(conn: &Connection, path: &Path) -> (String, bool, bool) {
    conn.query_row(
        "SELECT fr.imagetyp, fr.is_master, fr.override FROM frames fr JOIN files f ON f.id = fr.file_id WHERE f.path = ?1",
        [path.to_str().unwrap()],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .unwrap()
}

struct Recorder(Mutex<Vec<(String, serde_json::Value)>>);
impl ProgressEmitter for Recorder {
    fn emit_json(&self, event_name: &str, payload: serde_json::Value) {
        self.0.lock().unwrap().push((event_name.to_string(), payload));
    }
}
impl Recorder {
    fn new() -> Self {
        Recorder(Mutex::new(Vec::new()))
    }
    fn completes(&self) -> usize {
        self.0.lock().unwrap().iter().filter(|(n, _)| n == "scan-complete").count()
    }
    fn phase(&self, phase: &str) -> usize {
        self.0.lock().unwrap().iter().filter(|(_, p)| p["phase"] == phase).count()
    }
}

#[test]
fn a_list_of_every_file_leaves_the_catalog_a_scan_of_the_folder_leaves() {
    let root = TempDir::new().unwrap();
    let files = write_library(root.path());
    // A second copy, so the duplicate caches have something to hold.
    let copy = root.path().join("Copy").join("L_0.fits");
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    std::fs::copy(&files[0], &copy).unwrap();
    let mut files = files;
    files.push(copy);

    let scanned = open_db(root.path());
    let whole = scan_folder(&scanned, root.path());
    assert!(whole.errors.is_empty(), "{:?}", whole.errors);
    let listed = open_db(root.path());
    let events = Recorder::new();
    let list = scan_listed_files(&listed, &events, root.path(), 1, false, &plain(&files), Arc::new(AtomicBool::new(false)));
    assert!(list.result.errors.is_empty(), "{:?}", list.result.errors);

    for ((table, a), (_, b)) in catalog(&scanned).into_iter().zip(catalog(&listed)) {
        assert_eq!(a, b, "{table}");
        assert!(!a.is_empty() || table == "calibration_set_to_frames" || table == "folder_similarity", "{table} compared nothing");
    }
    assert_eq!(count(&listed, "SELECT COUNT(*) FROM calibration_set"), 6, "four raw sets and two masters");

    let (a, b) = (&whole, &list.result);
    assert_eq!((a.files_found, a.files_processed, a.files_skipped), (b.files_found, b.files_processed, b.files_skipped));
    assert_eq!(
        (a.lights_count, a.flats_count, a.darks_count, a.bias_count, a.darkflats_count, a.calibration_sets_created),
        (b.lights_count, b.flats_count, b.darks_count, b.bias_count, b.darkflats_count, b.calibration_sets_created)
    );
    assert_eq!(b.new_file_ids.len(), files.len());
    assert!(list.rows.iter().all(Option::is_some));
    assert_eq!((events.completes(), events.phase("caching")), (1, 1));
}

#[test]
fn only_the_listed_files_are_cataloged_and_a_second_run_changes_nothing() {
    let root = TempDir::new().unwrap();
    let files = write_library(root.path());
    let conn = open_db(root.path());
    let subset: Vec<PathBuf> = files.iter().step_by(2).cloned().collect();

    let first = scan_list(&conn, root.path(), &plain(&subset));
    assert!(first.result.errors.is_empty(), "{:?}", first.result.errors);
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM files"), subset.len() as i64);
    let after_first = catalog(&conn);

    let events = Recorder::new();
    let second = scan_listed_files(&conn, &events, root.path(), 1, false, &plain(&subset), Arc::new(AtomicBool::new(false)));
    assert_eq!((second.result.files_processed, second.result.files_skipped), (0, subset.len()));
    assert_eq!(second.result.calibration_sets_created, 0);
    assert_eq!(second.rows, first.rows, "the same rows are found by path, new or not");
    assert_eq!(catalog(&conn), after_first);
    assert_eq!((events.completes(), events.phase("caching")), (1, 0));

    // The rest of the folder is ordinary work for the next scan.
    let rest = scan_folder(&conn, root.path());
    assert_eq!(rest.files_processed, files.len() - subset.len());
}

#[test]
fn a_file_that_cannot_be_cataloged_is_named_and_the_others_go_in() {
    let root = TempDir::new().unwrap();
    let elsewhere = TempDir::new().unwrap();
    let good = write_frame(root.path(), "L_1.fits", "Light", "2026-01-10T22:00:00", 1);
    let outside = write_frame(elsewhere.path(), "L_2.fits", "Light", "2026-01-10T22:01:00", 2);
    let missing = root.path().join("gone.fits");
    let broken = root.path().join("broken.fits");
    std::fs::write(&broken, b"not a FITS file").unwrap();
    let notes = root.path().join("notes.txt");
    std::fs::write(&notes, b"x").unwrap();
    let zip = make_zip(root.path(), "n.zip", &[("L_3.fits", light(3))], crate::archive::models::ArchiveCompression::Store);
    let staged = write_frame(root.path(), ".athenaeum_staging/L_4.fits", "Light", "2026-01-10T22:02:00", 4);
    let climbing = root.path().join("sub").join("..").join("L_1.fits");
    let artifact = root.path().join("cal.fits");
    let cards = ["CALSTAT = 'BDF     '".to_string(), "ATH_CSRC= 'x       '".to_string()];
    std::fs::write(&artifact, fits_bytes_typed("Light", &cards)).unwrap();

    let conn = open_db(root.path());
    let files = [good.clone(), outside, missing, broken, notes, zip, staged, climbing, artifact];
    let scan = scan_list(&conn, root.path(), &plain(&files));

    assert_eq!(dump(&conn, "SELECT path FROM files").len(), 1);
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM zip_archives"), 0);
    assert!(scan.rows[0].is_some());
    for (file, row) in files.iter().zip(&scan.rows).skip(1) {
        assert!(row.is_none(), "{}", file.display());
        let named = file.to_str().unwrap();
        assert_eq!(
            scan.result.errors.iter().filter(|e| e.starts_with(named)).count(),
            1,
            "{named}: {:?}",
            scan.result.errors
        );
    }
}

#[test]
fn a_collaboration_root_is_refused_whole() {
    let root = TempDir::new().unwrap();
    let file = write_frame(root.path(), "L_1.fits", "Light", "2026-01-10T22:00:00", 1);
    let conn = open_db(root.path());
    conn.execute("UPDATE scan_roots SET kind = 'collaboration'", []).unwrap();
    let scan = scan_list(&conn, root.path(), &plain(&[file]));
    assert_eq!((scan.result.errors.len(), scan.rows), (1, vec![None]));
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM files"), 0);
}

#[test]
fn a_cancelled_list_catalogs_nothing() {
    let root = TempDir::new().unwrap();
    let files = write_library(root.path());
    let conn = open_db(root.path());
    let events = Recorder::new();
    let scan = scan_listed_files(&conn, &events, root.path(), 1, false, &plain(&files), Arc::new(AtomicBool::new(true)));
    assert!(scan.result.cancelled && scan.rows.iter().all(Option::is_none));
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM files"), 0);
    assert_eq!(events.completes(), 1);
}

/// `files.path` is text: a second spelling of one file would be a second row.
#[test]
#[cfg(windows)]
fn the_stored_path_is_the_one_a_walk_gives() {
    let root = TempDir::new().unwrap();
    write_frame(root.path(), "Lights/M33/L_1.fits", "Light", "2026-01-10T22:00:00", 1);
    let conn = open_db(root.path());
    let odd = root.path().join("lights/m33/l_1.FITS");
    let scan = scan_list(&conn, root.path(), &plain(&[odd.clone(), root.path().join("Lights/M33/L_1.fits")]));
    assert!(scan.result.errors.is_empty(), "{:?}", scan.result.errors);
    assert!(scan.rows[0].is_some() && scan.rows[0] == scan.rows[1]);
    let after = scan_folder(&conn, root.path());
    assert_eq!((after.files_processed, after.files_skipped), (0, 1));
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM files"), 1);
}

#[test]
fn a_corrected_type_ends_in_its_own_calibration_set_only() {
    let root = TempDir::new().unwrap();
    let dark = write_frame(root.path(), "D_1.fits", "Dark", "2026-01-11T07:00:00", 1);
    let flat = write_frame(root.path(), "F_1.fits", "Flat", "2026-01-11T07:01:00", 2);
    let not_dark = write_frame(root.path(), "F_2.fits", "Dark", "2026-01-11T07:02:00", 3);
    let not_light = write_frame(root.path(), "MB.fits", "Light", "2026-01-11T07:03:00", 4);
    let not_flat = write_frame(root.path(), "L_1.fits", "Flat", "2026-01-11T07:04:00", 5);
    let files = [
        corrected(&dark, FrameCorrection::default()),
        corrected(&flat, FrameCorrection::default()),
        corrected(&not_dark, to_type(ImageType::Flat)),
        corrected(&not_light, to_type(ImageType::MasterBias)),
        corrected(&not_flat, FrameCorrection { object: Some("M31".into()), ..to_type(ImageType::Light) }),
    ];

    // Twice: cataloged by this list, and by a normal scan that grouped everything by its header first (the folder
    // monitor after an interrupted import).
    for monitor_first in [false, true] {
        let conn = open_db(root.path());
        if monitor_first {
            scan_folder(&conn, root.path());
            assert_eq!(sets_of(&conn, &not_dark), [("Dark".to_string(), 2)]);
        }
        let events = Recorder::new();
        let scan = scan_listed_files(&conn, &events, root.path(), 1, false, &files, Arc::new(AtomicBool::new(false)));
        assert!(scan.result.errors.is_empty(), "{:?}", scan.result.errors);
        assert_eq!((events.completes(), events.phase("caching")), (1, 1), "monitor_first={monitor_first}");

        assert_eq!(sets_of(&conn, &dark), [("Dark".to_string(), 1)], "monitor_first={monitor_first}");
        assert_eq!(sets_of(&conn, &flat), [("Flat".to_string(), 2)], "monitor_first={monitor_first}");
        assert_eq!(sets_of(&conn, &not_dark), [("Flat".to_string(), 2)], "monitor_first={monitor_first}");
        assert_eq!(sets_of(&conn, &not_light), [("MasterBias".to_string(), 1)], "monitor_first={monitor_first}");
        assert_eq!(sets_of(&conn, &not_flat), []);
        assert_eq!(frame_of(&conn, &not_dark), ("Flat".to_string(), false, true));
        assert_eq!(frame_of(&conn, &not_light), ("MasterBias".to_string(), true, true));
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM frames WHERE object = 'M31'"), 1);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM calibration_set"), 3, "monitor_first={monitor_first}");
        if !monitor_first {
            assert_eq!((scan.result.lights_count, scan.result.darks_count, scan.result.flats_count), (1, 1, 2));
        }

        let before = catalog(&conn);
        scan_list(&conn, root.path(), &files);
        assert_eq!(catalog(&conn), before, "the same corrections again change nothing");
        scan_folder(&conn, root.path());
        assert_eq!(catalog(&conn), before, "a normal scan keeps the corrections");
    }
}

/// A frame cataloged before, whose old file is gone: the list adopts the row like a scan does, and still corrects it.
#[test]
fn an_adopted_row_is_corrected_and_changes_its_set() {
    let root = TempDir::new().unwrap();
    let old = write_frame(root.path(), "old/F_1.fits", "Dark", "2026-01-11T07:00:00", 1);
    let conn = open_db(root.path());
    scan_folder(&conn, root.path());
    let frame_id = count(&conn, "SELECT id FROM frames");
    let new = root.path().join("F_1.fits");
    std::fs::rename(&old, &new).unwrap();

    let scan = scan_list(&conn, root.path(), &[corrected(&new, to_type(ImageType::Flat))]);
    assert!(scan.result.errors.is_empty(), "{:?}", scan.result.errors);
    assert_eq!(scan.rows[0].map(|r| r.frame_id), Some(frame_id));
    assert!(scan.result.new_file_ids.is_empty(), "an adopted row is not a new file");
    assert_eq!(sets_of(&conn, &new), [("Flat".to_string(), 1)]);
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM calibration_set"), 1);
}

/// The correction is the app's own edit: apart from the calibration set the frame joins, the rows are those of a scan
/// followed by that edit.
#[test]
fn a_correction_stores_what_the_same_edit_in_the_app_stores() {
    let root = TempDir::new().unwrap();
    let file = write_frame(root.path(), "L_1.fits", "Light", "2026-01-11T07:00:00", 1);
    let want = FrameCorrection {
        image_type: None,
        object: Some("NGC 604".into()),
        filter: Some("OIII".into()),
        instrume: Some("ASI2600MM".into()),
    };
    let listed = open_db(root.path());
    scan_list(&listed, root.path(), &[corrected(&file, want)]);

    let edited = open_db(root.path());
    scan_folder(&edited, root.path());
    let id = count(&edited, "SELECT id FROM frames");
    let edits = FrameMetadataEdits {
        object: Some(Some("NGC 604".into())),
        filter: Some(Some("OIII".into())),
        instrume: Some(Some("ASI2600MM".into())),
        ..Default::default()
    };
    crate::db::bulk_update_frame_metadata(&edited, &[id], &edits).unwrap();
    assert_eq!(catalog(&listed), catalog(&edited));
}

/// A camera stored without the root's suffix would be renamed by the next scan, which drops every calibration set of
/// the root on the way.
#[test]
fn a_corrected_camera_keeps_the_suffix_of_a_unique_camera_root() {
    let root = TempDir::new().unwrap();
    let file = write_frame(root.path(), "D_1.fits", "Dark", "2026-01-11T07:00:00", 1);
    let conn = open_db(root.path());
    conn.execute("UPDATE scan_roots SET unique_camera = 1", []).unwrap();
    let files = [corrected(&file, FrameCorrection { instrume: Some("ASI2600MM".into()), ..Default::default() })];
    for _ in 0..2 {
        let scan = scan_listed_files(&conn, &NullEmitter, root.path(), 1, true, &files, Arc::new(AtomicBool::new(false)));
        assert!(scan.result.errors.is_empty(), "{:?}", scan.result.errors);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM frames WHERE instrume = 'ASI2600MM N1'"), 1);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM calibration_set WHERE instrume = 'ASI2600MM N1'"), 1);
    }
    assert_eq!(crate::db::reconcile_unique_camera_instrume(&conn, 1).unwrap().frames_renamed, 0);
}

#[test]
fn a_correction_that_cannot_be_saved_is_reported_and_the_frame_is_not_grouped() {
    let root = TempDir::new().unwrap();
    let wrong = write_frame(root.path(), "F_1.fits", "Dark", "2026-01-11T07:00:00", 1);
    let dark = write_frame(root.path(), "D_1.fits", "Dark", "2026-01-11T07:01:00", 2);
    let conn = open_db(root.path());
    conn.execute_batch(
        "CREATE TRIGGER refuse BEFORE UPDATE OF imagetyp ON frames BEGIN SELECT RAISE(ABORT, 'refused'); END",
    )
    .unwrap();
    let files = [corrected(&wrong, to_type(ImageType::Flat)), corrected(&dark, FrameCorrection::default())];
    let scan = scan_list(&conn, root.path(), &files);
    assert_eq!(scan.result.errors.len(), 1, "{:?}", scan.result.errors);
    assert!(scan.result.errors[0].contains("F_1.fits") && scan.result.errors[0].contains("refused"));
    assert_eq!((sets_of(&conn, &wrong).len(), sets_of(&conn, &dark).len()), (0, 1));

    conn.execute_batch("DROP TRIGGER refuse").unwrap();
    let again = scan_list(&conn, root.path(), &files);
    assert!(again.result.errors.is_empty(), "{:?}", again.result.errors);
    assert_eq!(sets_of(&conn, &wrong), [("Flat".to_string(), 1)]);
}

#[test]
fn a_list_longer_than_the_variable_limit_is_cataloged() {
    const N: u32 = 1_100;
    let root = TempDir::new().unwrap();
    let files: Vec<ListedFile> = (0..N)
        .map(|i| {
            let date = format!("2026-01-11T07:{:02}:{:02}", i / 60, i % 60);
            corrected(&write_frame(root.path(), &format!("F_{i}.fits"), "Dark", &date, i), to_type(ImageType::Flat))
        })
        .collect();
    let conn = open_db(root.path());
    crate::db::test_support::lower_variable_limit(&conn);
    let scan = scan_list(&conn, root.path(), &files);
    assert!(scan.result.errors.is_empty(), "{:?}", scan.result.errors);
    assert_eq!(sets_of(&conn, &files[0].path), [("Flat".to_string(), i64::from(N))]);
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM calibration_set"), 1);
}
