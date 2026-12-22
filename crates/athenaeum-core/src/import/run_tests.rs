//! Whole imports, from the card to the frame sets, compared with a scan of the same library and the app's own buttons.

use super::fault::{self, Point};
use super::models::*;
use super::test_support::{below, dest, fits, light, put, tick, Bench};
use super::{active, db, plan, run};
use crate::api::calibration::{
    find_calibration_for_frame_set, manual_assign_calibration, refresh_calibration_library_for_camera,
};
use crate::api::frame_sets::auto_generate_frame_sets;
use crate::api::scan_roots::{cancel_scan, start_scan_with_progress};
use crate::api::ApiError;
use crate::events::{NullEmitter, ProgressEmitter};
use crate::fits_writer::{write_xisf_f32, Card, CardValue};
use crate::models::{FrameMetadataEdits, ImageType};
use crate::services::{ScanHandle, ServiceContext};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

// ---- the night ----

/// One exposure as ASIAIR or N.I.N.A. would write it. `at` is UTC; the header of each is its own by `at`.
struct Shot<'a> {
    kind: &'a str,
    object: Option<(&'a str, f64, f64)>,
    filter: Option<&'a str>,
    exposure: f64,
    at: &'a str,
    camera: &'a str,
}

const M31: (&str, f64, f64) = ("M31", 10.68, 41.27);
const M42: (&str, f64, f64) = ("M42", 83.82, -5.39);
const CAMERA: &str = "ASI2600MM";

fn shot(s: &Shot<'_>) -> Vec<u8> {
    let quoted = |t: &str| format!("'{t}'");
    let (kind, at, camera) = (quoted(s.kind), quoted(s.at), quoted(s.camera));
    let exposure = format!("{:.1}", s.exposure);
    let mut cards = vec![
        ("IMAGETYP", kind.as_str()), ("DATE-OBS", &at), ("INSTRUME", &camera), ("EXPTIME", &exposure),
        ("GAIN", "100"), ("OFFSET", "50"), ("XBINNING", "1"), ("YBINNING", "1"), ("CCD-TEMP", "-10.0"),
        ("SET-TEMP", "-10.0"), ("FOCALLEN", "530.0"), ("TELESCOP", "'FRA400'"),
    ];
    let filter = s.filter.map(quoted);
    if let Some(f) = &filter {
        cards.push(("FILTER", f));
    }
    let object = s.object.map(|(name, ra, dec)| (quoted(name), format!("{ra:.4}"), format!("{dec:.4}")));
    if let Some((name, ra, dec)) = &object {
        cards.extend([("OBJECT", name.as_str()), ("RA", ra.as_str()), ("DEC", dec.as_str())]);
    }
    fits(&cards, s.at.len() as u8)
}

fn light_at(object: (&str, f64, f64), filter: &str, at: &str) -> Vec<u8> {
    shot(&Shot { kind: "Light", object: Some(object), filter: Some(filter), exposure: 300.0, at, camera: CAMERA })
}

fn calibration(kind: &str, filter: Option<&str>, exposure: f64, at: &str) -> Vec<u8> {
    shot(&Shot { kind, object: None, filter, exposure, at, camera: CAMERA })
}

fn put_lights(card: &Path) {
    // Evenings of 12 and 13 December in California; M42 only on the second, one of its frames an XISF.
    for (night, day) in [("n1", "2026-12-13"), ("n2", "2026-12-14")] {
        for (f, filter) in ["Ha", "OIII", "L"].iter().enumerate() {
            for n in 0..2 {
                let at = format!("{day}T0{}:{}0:00", 4 + f, n);
                put(card, &format!("{night}/M31_{filter}_{n}.fits"), &light_at(M31, filter, &at));
            }
        }
    }
    for n in 0..3 {
        let at = format!("2026-12-14T08:{n}0:00");
        put(card, &format!("n2/M42_Ha_{n}.fits"), &light_at(M42, "Ha", &at));
    }
    let text = |t: &str| CardValue::Str(t.into());
    let cards: Vec<Card> = [
        ("IMAGETYP", text("Light")), ("OBJECT", text("M42")), ("DATE-OBS", text("2026-12-14T08:40:00")),
        ("INSTRUME", text(CAMERA)), ("FILTER", text("Ha")), ("EXPTIME", CardValue::Real(300.0)),
        ("GAIN", CardValue::Real(100.0)), ("OFFSET", CardValue::Real(50.0)), ("XBINNING", CardValue::Integer(1)),
        ("YBINNING", CardValue::Integer(1)), ("CCD-TEMP", CardValue::Real(-10.0)), ("FOCALLEN", CardValue::Real(530.0)),
        ("RA", CardValue::Real(83.83)), ("DEC", CardValue::Real(-5.40)),
    ]
    .into_iter()
    .map(|(k, v)| Card::new(k, v).unwrap())
    .collect();
    write_xisf_f32(&card.join("n2").join("M42_Ha_3.xisf"), 60, 48, 1, &vec![0.25; 60 * 48], &cards).unwrap();
}

fn put_flats(card: &Path) {
    for (night, day) in [("n1", "2026-12-13"), ("n2", "2026-12-14")] {
        for (f, filter) in ["Ha", "OIII", "L"].iter().enumerate() {
            for n in 0..3 {
                let at = format!("{day}T14:{}{n}:00", f);
                put(card, &format!("{night}/flats/F_{filter}_{n}.fits"), &calibration("Flat", Some(filter), 2.0, &at));
            }
        }
    }
}

fn put_darks(card: &Path) {
    for (exposure, hour) in [(300.0, 16), (60.0, 18)] {
        for n in 0..3 {
            let at = format!("2026-12-14T{hour}:{n}0:00");
            put(card, &format!("darks/D_{exposure}_{n}.fits"), &calibration("Dark", None, exposure, &at));
        }
    }
}

fn put_night(card: &Path) {
    put_lights(card);
    put_flats(card);
    put_darks(card);
    for n in 0..3 {
        put(card, &format!("bias/B_{n}.fits"), &calibration("Bias", None, 0.0, &format!("2026-12-14T20:0{n}:00")));
        put(card, &format!("dark flats/DF_{n}.fits"), &calibration("Dark Flat", None, 2.0, &format!("2026-12-14T21:0{n}:00")));
    }
    put(card, "masters/MF_L.fits", &calibration("Master Flat", Some("L"), 2.0, "2026-12-10T12:00:00"));
}

// ---- running it ----

fn ctx_of(b: &Bench) -> ServiceContext {
    ServiceContext::new_for_tests(b.db.path().to_path_buf())
}

fn follow_up(b: &Bench, id: i64, group: bool, match_calibration: bool, analyze: bool) {
    let options = ImportOptions { follow_up: ImportFollowUp { group, match_calibration, analyze }, ..b.options() };
    plan::set_options(&b.db.conn(), id, &options).unwrap();
}

/// A reviewed run that groups and matches; the analysis has tests of its own.
fn reviewed(b: &Bench) -> i64 {
    let id = b.scan();
    follow_up(b, id, true, true, false);
    id
}

fn go_with(b: &Bench, ctx: &ServiceContext, id: i64, emitter: &dyn ProgressEmitter) -> ImportRunStatus {
    let worker = active::claim_run(b.db.path(), id).unwrap();
    run::run_to_end(ctx, &worker, id, emitter).unwrap()
}

fn import(b: &Bench, ctx: &ServiceContext, id: i64) -> ImportRunStatus {
    run::start(&b.db.conn(), id).unwrap();
    go_with(b, ctx, id, &NullEmitter)
}

fn resume(b: &Bench, ctx: &ServiceContext, id: i64) -> ImportRunStatus {
    run::resume(&b.db.conn(), id, false).unwrap();
    go_with(b, ctx, id, &NullEmitter)
}

fn stored(b: &Bench, id: i64) -> ImportRun {
    db::get_run(&b.db.conn(), id, &Default::default()).unwrap().unwrap()
}

fn summary(b: &Bench, id: i64) -> ImportSummary {
    stored(b, id).summary.unwrap()
}

fn assert_done(b: &Bench, id: i64, when: &str) {
    let run = stored(b, id);
    assert_eq!((run.status, run.error), (ImportRunStatus::Done, None), "{when}");
    assert!(run.started_at.is_some() && run.finished_at.is_some(), "{when}");
    let s = run.summary.unwrap();
    assert!(s.all_verified && s.follow_up_errors.is_empty(), "{when}: {s:?}");
    for (rel, i) in b.items(id).into_iter().filter(|(_, i)| i.selected) {
        assert_eq!((i.copy_status, i.error), (ImportCopyStatus::Cataloged, None), "{when}: {rel}");
        assert_eq!(i.file_id, Some(b.file_id(&below(&b.library, i.dest_rel.as_deref().unwrap()))), "{when}: {rel}");
    }
}

/// Another catalog of the same library, filled the usual way: a scan, then Generate, then Find Calibration per set.
struct Usual {
    ctx: ServiceContext,
}

impl Usual {
    fn new(b: &Bench) -> Self {
        let dir = b.base().join("usual");
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = ServiceContext::new_for_tests(dir.join("catalog.db"));
        crate::db::upsert_scan_root(&conn(&ctx), b.library.to_str().unwrap(), "normal").unwrap();
        Self { ctx }
    }

    fn scan(&self) -> usize {
        let root = crate::db::get_scan_roots(&conn(&self.ctx)).unwrap()[0].id.unwrap();
        let result = start_scan_with_progress(&self.ctx, root, &NullEmitter).unwrap();
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        result.files_processed
    }

    fn generate_and_match(&self) {
        auto_generate_frame_sets(&self.ctx, None, None, &NullEmitter).unwrap();
        for set in set_ids(&conn(&self.ctx)) {
            find_calibration_for_frame_set(&self.ctx, set, None, None, None, None).unwrap();
        }
    }
}

fn conn(ctx: &ServiceContext) -> r2d2::PooledConnection<impl r2d2::ManageConnection<Connection = Connection>> {
    ctx.db.get().unwrap().conn()
}

fn set_ids(conn: &Connection) -> Vec<i64> {
    let mut stmt = conn.prepare("SELECT id FROM frames_set ORDER BY id").unwrap();
    let ids = stmt.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    ids
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap_or_else(|e| panic!("{sql}: {e}"))
}

fn text(conn: &Connection, sql: &str) -> String {
    conn.query_row(sql, [], |r| r.get(0)).unwrap_or_else(|e| panic!("{sql}: {e}"))
}

/// Every row of `sql` as text, sorted; ids and write times are left out.
fn dump(conn: &Connection, sql: &str) -> Vec<String> {
    let mut stmt = conn.prepare(sql).unwrap();
    let names: Vec<String> = stmt.column_names().iter().map(|n| n.to_string()).collect();
    let volatile = |n: &str| n == "id" || n.ends_with("_id") || ["uuid", "created_at", "updated_at", "matched_at"].contains(&n);
    let mut rows: Vec<String> = stmt
        .query_map([], |r| {
            let mut line = String::new();
            for (i, name) in names.iter().enumerate().filter(|(_, n)| !volatile(n)) {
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

/// What the Objects page and the calibration tab are made of, by file name instead of id.
fn picture(conn: &Connection) -> Vec<(&'static str, Vec<String>)> {
    let set_files = |id: &str| {
        format!(
            "(SELECT group_concat(p, '|') FROM (SELECT f.filename AS p FROM calibration_set_frames csf
              JOIN frames fr ON fr.id = csf.frame_id JOIN files f ON f.id = fr.file_id
              WHERE csf.set_id = {id} ORDER BY f.filename))"
        )
    };
    vec![
        ("frames", dump(conn, "SELECT f.path, f.size, f.modified_at, fr.* FROM frames fr JOIN files f ON f.id = fr.file_id")),
        ("frame sets", dump(conn, "SELECT * FROM frames_set")),
        (
            "members",
            dump(
                conn,
                "SELECT fs.name, n.start_time, n.end_time, s.instrume, s.frame_count, s.total_exp_time, f.path
                 FROM session_members sm JOIN sessions s ON s.id = sm.session_id
                 JOIN imaging_nights n ON n.id = s.imaging_night_id JOIN frames_set fs ON fs.id = n.frames_set_id
                 JOIN frames fr ON fr.id = sm.frame_id JOIN files f ON f.id = fr.file_id",
            ),
        ),
        ("excluded", dump(conn, "SELECT f.path, e.reason FROM excluded_frames e JOIN files f ON f.id = e.file_id")),
        ("calibration sets", dump(conn, &format!("SELECT {} AS files, cs.* FROM calibration_set cs", set_files("cs.id")))),
        (
            "links",
            dump(
                conn,
                &format!(
                    "SELECT CASE l.source_type WHEN 'frame' THEN (SELECT f.path FROM frames fr JOIN files f ON f.id = fr.file_id
                              WHERE fr.id = l.source_id) ELSE {} END AS source, l.*, {} AS calibration
                     FROM calibration_set_to_frames l",
                    set_files("l.source_id"),
                    set_files("l.calibration_set_id")
                ),
            ),
        ),
    ]
}

fn assert_same(ours: &Connection, usual: &Connection, when: &str) {
    for ((what, a), (_, b)) in picture(ours).into_iter().zip(picture(usual)) {
        assert_eq!(a, b, "{when}: {what}");
        assert!(!a.is_empty() || what == "excluded", "{when}: no {what} to compare");
    }
}

/// `(set name, file name)` of every member.
fn members(conn: &Connection) -> Vec<(String, String)> {
    let mut stmt = conn
        .prepare(
            "SELECT fs.name, f.filename FROM session_members sm JOIN sessions s ON s.id = sm.session_id
             JOIN imaging_nights n ON n.id = s.imaging_night_id JOIN frames_set fs ON fs.id = n.frames_set_id
             JOIN frames fr ON fr.id = sm.frame_id JOIN files f ON f.id = fr.file_id ORDER BY 1, 2",
        )
        .unwrap();
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    rows
}

struct Hears<F: Fn(&str, &serde_json::Value) + Send + Sync>(F);
impl<F: Fn(&str, &serde_json::Value) + Send + Sync> ProgressEmitter for Hears<F> {
    fn emit_json(&self, event_name: &str, payload: serde_json::Value) {
        (self.0)(event_name, &payload)
    }
}

// ---- 1: the same as a scan ----

#[test]
fn an_imported_night_is_what_a_scan_and_the_apps_buttons_make_of_it() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put_night(&b.card);
    let id = reviewed(&b);
    let heard: Mutex<Vec<(String, serde_json::Value)>> = Mutex::default();
    run::start(&b.db.conn(), id).unwrap();
    let hears = Hears(|name: &str, p: &serde_json::Value| heard.lock().unwrap().push((name.into(), p.clone())));
    assert_eq!(go_with(&b, &ctx, id, &hears), ImportRunStatus::Done);
    assert_done(&b, id, "import");

    let usual = Usual::new(&b);
    assert_eq!(usual.scan(), b.items(id).len());
    usual.generate_and_match();
    assert_same(&b.db.conn(), &conn(&usual.ctx), "import against scan");
    let c = b.db.conn();
    let names: Vec<String> = dump(&c, "SELECT name FROM frames_set");
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names[0].contains("M31") && names[1].contains("M42"));
    assert_eq!(count(&c, "SELECT COUNT(*) FROM imaging_nights"), 3);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM calibration_set WHERE imagetyp = 'Dark'"), 2);
    // No light is without calibration, and nobody says so.
    assert_eq!(summary(&b, id).lights_without_calibration, []);
    // The bytes were read whole once: the catalog keeps what they came to.
    for (rel, i) in b.items(id) {
        let (strong, sample): (Option<String>, Option<String>) = c
            .query_row("SELECT strong_hash, content_hash FROM files WHERE id = ?1", [i.file_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert!(strong.is_some() && (strong, sample) == (i.full_hash, i.sample_hash), "{rel}");
    }

    // One job to the window: its own progress, in order, and no event of the scan or its parts.
    let heard = heard.into_inner().unwrap();
    assert!(heard.iter().all(|(name, _)| name == "import-progress"), "{:?}", heard.iter().map(|h| &h.0).collect::<Vec<_>>());
    let mut phases: Vec<&str> = heard.iter().map(|(_, p)| p["phase"].as_str().unwrap()).collect();
    phases.dedup();
    assert_eq!(phases, ["copying", "cataloging", "following_up"]);
    // The scan goes over the files twice; that is one count, half of it when all are read and none is stored.
    let cataloging = heard.iter().filter(|(_, p)| p["phase"] == "cataloging");
    let counts: Vec<(i64, i64)> =
        cataloging.map(|(_, p)| (p["current"].as_i64().unwrap(), p["total"].as_i64().unwrap())).collect();
    assert!(counts.is_sorted() && counts.iter().all(|c| c.1 == 47), "{counts:?}");
    assert!(counts.contains(&(23, 47)) && counts.last() == Some(&(47, 47)), "{counts:?}");

    // A scan finds nothing new, and changes nothing.
    let before = picture(&c);
    let root = crate::db::get_scan_roots(&c).unwrap()[0].id.unwrap();
    let again = start_scan_with_progress(&ctx, root, &NullEmitter).unwrap();
    assert_eq!((again.files_processed, again.errors.len()), (0, 0));
    assert_eq!(picture(&c), before);
}

/// A catalog with a set the lights belong to, an archived one on the other target, and a loose light nobody grouped.
#[test]
fn lights_join_the_set_they_belong_to_and_nothing_else_moves() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    let library = b.library.to_path_buf();
    put(&library, "old/M31_old.fits", &light_at(M31, "Ha", "2026-11-20T05:00:00"));
    put(&library, "old/M42_old.fits", &light_at(M42, "Ha", "2026-11-20T09:00:00"));
    b.catalog(&library);
    auto_generate_frame_sets(&ctx, None, None, &NullEmitter).unwrap();
    {
        let c = b.db.conn();
        c.execute("UPDATE frames_set SET name = 'Andromeda' WHERE name = 'M31'", []).unwrap();
        c.execute("UPDATE frames_set SET is_archived = 1, name = 'Parked' WHERE name = 'M42'", []).unwrap();
    }
    // Loose: it would fit both the set and the new lights.
    put(&library, "old/M31_loose.fits", &light_at(M31, "Ha", "2026-11-21T05:00:00"));
    put(&library, "old/M42_loose.fits", &light_at(M42, "Ha", "2026-11-21T09:00:00"));
    b.catalog(&library);

    put_night(&b.card);
    let id = reviewed(&b);
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Done);
    assert_done(&b, id, "import");
    let c = b.db.conn();
    let members = members(&c);
    let of = |set: &str| members.iter().filter(|m| m.0 == set).map(|m| m.1.as_str()).collect::<Vec<_>>();
    assert_eq!(of("Andromeda").len(), 13);
    assert!(of("Andromeda").contains(&"M31_old.fits"));
    assert_eq!(of("Parked"), ["M42_old.fits"]);
    assert_eq!(of("M42"), ["M42_Ha_0.fits", "M42_Ha_1.fits", "M42_Ha_2.fits", "M42_Ha_3.xisf"]);
    assert_eq!(members.len(), 18, "the loose lights stay loose");
    assert_eq!(count(&c, "SELECT COUNT(*) FROM frames_set"), 3);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM frame_set_merge_log"), 1, "only the set that took lights has a log row");
    let parked = "SELECT COUNT(*) FROM calibration_set_to_frames l JOIN frames fr ON fr.id = l.source_id
                  JOIN files f ON f.id = fr.file_id WHERE l.source_type = 'frame' AND f.filename = 'M42_old.fits'";
    assert_eq!(count(&c, parked), 0, "an archived set is not matched");
}

/// Two sets stored by earlier versions: seconds that rounded to 60 are read, and a position nobody can read concerns no
/// import that brings nothing for it.
#[test]
fn a_set_with_an_odd_position_is_joined_or_passed_over() {
    const M45: (&str, f64, f64) = ("M45", 56.75, 24.117);
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put(&b.library, "old/M45_old.fits", &light_at(M45, "L", "2026-11-20T05:00:00"));
    put(&b.library, "old/M42_old.fits", &light_at(M42, "L", "2026-11-20T09:00:00"));
    b.catalog(&b.library);
    auto_generate_frame_sets(&ctx, None, None, &NullEmitter).unwrap();
    {
        let c = b.db.conn();
        let place = "UPDATE frames_set SET objctra = ?2, objctdec = ?3 WHERE name = ?1";
        assert_eq!(c.execute(place, ["M45", "03:46:60.0", "+24:06:60.0"]).unwrap(), 1);
        assert_eq!(c.execute(place, ["M42", "somewhere", "+99"]).unwrap(), 1);
    }
    put(&b.card, "M45_new.fits", &light_at(M45, "L", "2026-12-13T05:00:00"));
    let id = reviewed(&b);
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Done);
    assert_done(&b, id, "odd positions");
    let sets = members(&b.db.conn());
    let of = |set: &str, file: &str| (set.to_string(), file.to_string());
    assert_eq!(sets, [of("M42", "M42_old.fits"), of("M45", "M45_new.fits"), of("M45", "M45_old.fits")]);
}

/// The events of a real scan of 4000 files, which showed as 10, 4000, 1151, 2351, 4000.
#[test]
fn the_passes_of_a_job_are_one_count() {
    let b = Bench::new();
    put(&b.card, "L_1.fits", &light("M31", 1));
    let run = stored(&b, b.scan());
    let told = Mutex::new(Vec::new());
    let hears = Hears(|_: &str, p: &serde_json::Value| {
        assert_eq!(p["total"], 4000);
        told.lock().unwrap().push(p["current"].as_i64().unwrap());
    });
    let steps = run::Steps::new(&hears, &run, ImportRunStatus::Cataloging, 0);
    let relay = steps.relay("scan-progress", "scan-complete", "").in_passes(&["processing", "inserting"], 4000);
    let events = [
        ("processing", 10, 4000), ("processing", 4000, 4000), ("inserting", 0, 4000), ("inserting", 1151, 4000),
        ("inserting", 1101, 4000), ("inserting", 4000, 4000), ("calibrating", 0, 0), ("hashing", 1, 3), ("caching", 4000, 4000),
    ];
    for (phase, current, total) in events {
        std::thread::sleep(std::time::Duration::from_millis(110));
        relay.emit_json("scan-progress", serde_json::json!({ "phase": phase, "current": current, "total": total }));
    }
    assert_eq!(told.into_inner().unwrap(), [5, 2000, 2000, 2575, 2575, 4000, 4000, 4000, 4000]);
}

// ---- 2: corrections ----

#[test]
fn a_correction_at_import_is_the_edit_in_the_app() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put_night(&b.card);
    let id = b.scan();
    follow_up(&b, id, true, true, false);
    let edit = |rels: &[&str], edit: ImportEdit| b.edit(id, rels, edit).unwrap();
    edit(&["n2/M42_Ha_0.fits"], ImportEdit { target: Some(Some("Orion".into())), ..tick(true) });
    edit(&["n1/M31_L_0.fits"], ImportEdit { filter: Some(Some("OIII".into())), ..tick(true) });
    edit(&["n1/M31_L_1.fits"], ImportEdit { camera: Some(Some("ASI533MM".into())), ..tick(true) });
    edit(&["n2/flats/F_L_0.fits"], ImportEdit { frame_type: Some(Some(ImageType::DarkFlat)), ..tick(true) });
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Done);
    assert_done(&b, id, "corrected");

    let items = b.items(id);
    let frame_of = |c: &Connection, rel: &str| -> i64 {
        let path = below(&b.library, dest(&items[rel]));
        let of_path = "SELECT fr.id FROM frames fr JOIN files f ON f.id = fr.file_id WHERE f.path = ?1";
        c.query_row(of_path, [path.to_str().unwrap()], |r| r.get(0)).unwrap()
    };
    let usual = Usual::new(&b);
    usual.scan();
    {
        let c = conn(&usual.ctx);
        let some = |t: &str| Some(Some(t.to_string()));
        let same_edit = |rel: &str, edits: FrameMetadataEdits| {
            crate::db::bulk_update_frame_metadata(&c, &[frame_of(&c, rel)], &edits).unwrap();
        };
        same_edit("n2/M42_Ha_0.fits", FrameMetadataEdits { object: some("Orion"), ..Default::default() });
        same_edit("n1/M31_L_0.fits", FrameMetadataEdits { filter: some("OIII"), ..Default::default() });
        same_edit("n1/M31_L_1.fits", FrameMetadataEdits { instrume: some("ASI533MM"), ..Default::default() });
        same_edit("n2/flats/F_L_0.fits", FrameMetadataEdits { imagetyp: some("DARKFLAT"), ..Default::default() });
    }
    // An edit leaves the calibration sets as they were; the app's Refresh builds them anew.
    refresh_calibration_library_for_camera(&usual.ctx, CAMERA.into()).unwrap();
    usual.generate_and_match();
    let c = b.db.conn();
    // Refresh keeps the dates of a set it takes frames out of or puts frames into; the import's are those of the members.
    let undated = |c: &Connection| -> Vec<(&str, Vec<String>)> {
        let keep = |row: &str| row.split(';').filter(|v| !v.starts_with("date_")).collect::<Vec<_>>().join(";");
        let strip = |(what, rows): (&'static str, Vec<String>)| match what {
            "calibration sets" => (what, rows.iter().map(|r| keep(r)).collect()),
            _ => (what, rows),
        };
        picture(c).into_iter().map(strip).collect()
    };
    for (ours, theirs) in undated(&c).into_iter().zip(undated(&conn(&usual.ctx))) {
        assert_eq!(ours, theirs, "corrected import against edits in the app");
    }
    let of_frame = |what: &str, rel: &str| text(&c, &format!("SELECT {what} FROM frames WHERE id = {}", frame_of(&c, rel)));
    assert_eq!(of_frame("object", "n2/M42_Ha_0.fits"), "Orion");
    assert_eq!(of_frame("filter", "n1/M31_L_0.fits"), "OIII");
    let flat = frame_of(&c, "n2/flats/F_L_0.fits");
    let set_type = "SELECT group_concat(cs.imagetyp) FROM calibration_set cs JOIN calibration_set_frames m ON m.set_id = cs.id";
    assert_eq!(text(&c, &format!("{set_type} WHERE m.frame_id = {flat}")), "DarkFlat");
    // The other camera has no calibration of its own; the light is reported.
    let missing = summary(&b, id).lights_without_calibration;
    assert_eq!(missing.len(), 1, "{missing:?}");
    assert_eq!((missing[0].name.as_str(), missing[0].filter.as_deref(), missing[0].lights), ("M31", Some("L"), 1));
    assert_eq!(missing[0].missing, [ImportMissingCalibration::Flat, ImportMissingCalibration::Dark]);
    // The files themselves are the card's.
    for (rel, i) in b.items(id) {
        assert!(std::fs::read(below(&b.library, dest(&i))).unwrap() == std::fs::read(below(&b.card, &rel)).unwrap(), "{rel}");
    }
}

// ---- 3: killed ----

const KILL_AT: &str = "ATHENAEUM_IMPORT_TEST_KILL_LATE_AT";
const KILL_BASE: &str = "ATHENAEUM_IMPORT_TEST_LATE_BASE";
const SURVIVED: i32 = 77;

#[derive(Debug, Clone, Copy)]
enum Death {
    At(Point, usize),
    /// When the scan has something to count for the nth time; the end of each of its passes is always told.
    Cataloging(usize),
}

const DEATHS: [Death; 13] = [
    // The night has 47 frames: in the second copies.
    Death::At(Point::BetweenFiles, 47 + 5),
    Death::At(Point::LibraryDone, 1),
    Death::At(Point::SecondDone, 1),
    Death::Cataloging(1),
    Death::Cataloging(2),
    Death::Cataloging(3),
    Death::At(Point::ListScanned, 1),
    Death::At(Point::CatalogStored, 1),
    Death::At(Point::Joined, 1),
    Death::At(Point::Grouped, 1),
    Death::At(Point::SetMatched, 1),
    Death::At(Point::SetMatched, 2),
    Death::At(Point::SetAnalyzed, 1),
];

/// The process that dies: started by the test below, a test that does nothing otherwise.
#[test]
fn child_that_is_killed_late() {
    let (Ok(death), Ok(base)) = (std::env::var(KILL_AT), std::env::var(KILL_BASE)) else { return };
    let death = DEATHS[death.parse::<usize>().unwrap()];
    let b = Bench::of(Path::new(&base));
    let ctx = ctx_of(&b);
    let (id, status): (i64, String) =
        b.db.conn().query_row("SELECT id, status FROM import_runs", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    if status == "ready" {
        run::start(&b.db.conn(), id).unwrap();
    } else {
        run::resume(&b.db.conn(), id, false).unwrap();
    }
    let mut hits = 0;
    let _hook = fault::install(move |p, _| {
        if let Death::At(point, nth) = death {
            hits += usize::from(p == point);
            if hits == nth {
                std::process::abort();
            }
        }
        Ok(())
    });
    let told = AtomicUsize::new(0);
    let hears = Hears(|_: &str, p: &serde_json::Value| {
        if let (Death::Cataloging(nth), "cataloging") = (death, p["phase"].as_str().unwrap_or("")) {
            if p["current"].as_i64().unwrap() > 0 && told.fetch_add(1, Ordering::SeqCst) + 1 == nth {
                std::process::abort();
            }
        }
    });
    go_with(&b, &ctx, id, &hears);
    std::process::exit(SURVIVED);
}

#[test]
fn a_run_killed_after_its_copy_ends_the_same() {
    std::thread::scope(|scope| {
        for (nth, death) in DEATHS.iter().enumerate() {
            scope.spawn(move || {
                let when = format!("killed at {death:?}");
                // The catalog below is compared with that of an import without second copies.
                let b = Bench::new().with_second();
                // A set to join, so that every part has work.
                put(&b.library, "old/M31_old.fits", &light_at(M31, "Ha", "2026-11-20T05:00:00"));
                b.catalog(&b.library);
                let ctx = ctx_of(&b);
                auto_generate_frame_sets(&ctx, None, None, &NullEmitter).unwrap();
                put_night(&b.card);
                let id = b.scan();
                follow_up(&b, id, true, true, matches!(death, Death::At(Point::SetAnalyzed, _)));
                let mut died = 0;
                for _ in 0..2 {
                    let end = std::process::Command::new(std::env::current_exe().unwrap())
                        .args(["import::run_tests::child_that_is_killed_late", "--exact", "--test-threads=1"])
                        .env(KILL_AT, nth.to_string())
                        .env(KILL_BASE, b.base())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status()
                        .unwrap();
                    assert!(end.code() != Some(101), "{when}: {end:?}");
                    // The second time some places are not reached any more: their work is done.
                    if end.code() == Some(SURVIVED) {
                        break;
                    }
                    died += 1;
                    assert_eq!(stored(&b, id).status, ImportRunStatus::Interrupted, "{when}");
                }
                assert!(died > 0, "{when}: it lived");
                if stored(&b, id).status == ImportRunStatus::Interrupted {
                    assert_eq!(resume(&b, &ctx, id), ImportRunStatus::Done, "{when}");
                }
                let c = b.db.conn();
                assert_eq!(count(&c, "SELECT COUNT(*) FROM files"), b.items(id).len() as i64 + 1, "{when}");
                assert_eq!(count(&c, "SELECT COUNT(*) FROM frames_set"), 2, "{when}");
                assert_eq!(count(&c, "SELECT COUNT(*) FROM session_members"), 17, "{when}");
                assert_eq!(count(&c, "SELECT COUNT(DISTINCT frame_id) FROM session_members"), 17, "{when}");
                assert_eq!(count(&c, "SELECT COUNT(*) FROM frame_set_merge_log"), 1, "{when}");
                if !matches!(death, Death::At(Point::SetAnalyzed, _)) {
                    assert_done(&b, id, &when);
                }

                // The same import that nobody killed.
                let other = Bench::new();
                put(&other.library, "old/M31_old.fits", &light_at(M31, "Ha", "2026-11-20T05:00:00"));
                other.catalog(&other.library);
                let other_ctx = ctx_of(&other);
                auto_generate_frame_sets(&other_ctx, None, None, &NullEmitter).unwrap();
                put_night(&other.card);
                let other_id = reviewed(&other);
                assert_eq!(import(&other, &other_ctx, other_id), ImportRunStatus::Done);
                let shape = |b: &Bench| -> Vec<(&str, Vec<String>)> {
                    let root = b.base().to_string_lossy().replace('\\', "\\\\");
                    let same_place = |row: String| {
                        // Times of the copies are those of each card, written a moment apart.
                        row.replace(&root, "").split(';').filter(|v| !v.starts_with("modified_at")).collect::<Vec<_>>().join(";")
                    };
                    picture(&b.db.conn()).into_iter().map(|(t, rows)| (t, rows.into_iter().map(same_place).collect())).collect()
                };
                assert_eq!(shape(&b), shape(&other), "{when}");
            });
        }
    });
}

// ---- 4: again ----

#[test]
fn the_same_folder_again_is_all_known() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put_night(&b.card);
    let id = reviewed(&b);
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Done);
    let (files, catalog) = (super::test_support::snapshot(&b.library), picture(&b.db.conn()));
    let again = b.scan();
    let run = stored(&b, again);
    assert_eq!((run.counts.selected, run.counts.known), (0, run.counts.found));
    assert!(b.items(again).values().all(|i| i.known == ImportKnown::InCatalog && !i.selected));
    let refused = run::start(&b.db.conn(), again);
    assert!(matches!(refused, Err(ApiError::Invalid(m)) if m.contains("No frames are ticked")));
    assert!(super::test_support::differing(&files, &super::test_support::snapshot(&b.library)).is_empty());
    assert_eq!(picture(&b.db.conn()), catalog);
}

/// The catalog still has the frame, its file was deleted: the user is asked, and the copy takes the row over.
#[test]
fn a_frame_whose_file_was_deleted_gets_its_row_back() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put_lights(&b.card);
    let id = reviewed(&b);
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Done);
    let first = b.items(id);
    let gone = ["n1/M31_Ha_0.fits", "n2/M42_Ha_0.fits"];
    for rel in gone {
        std::fs::remove_file(below(&b.library, dest(&first[rel]))).unwrap();
    }
    let before = members(&b.db.conn());

    let again = b.scan();
    // One goes back to its place, the other to a new one.
    b.edit(again, &gone, tick(true)).unwrap();
    let options = ImportOptions {
        templates: ImportTemplates { light: "Again/{target}".into(), ..Default::default() },
        follow_up: ImportFollowUp { group: true, match_calibration: true, analyze: false },
        ..b.options()
    };
    plan::set_options(&b.db.conn(), again, &options).unwrap();
    assert!(b.items(again).values().filter(|i| i.selected).all(|i| i.review_reasons == [ImportReviewReason::PossibleDuplicate]));
    assert_eq!(import(&b, &ctx, again), ImportRunStatus::Done);
    assert_done(&b, again, "again");
    for rel in gone {
        let i = &b.items(again)[rel];
        assert_eq!(i.file_id, first[rel].file_id, "the frame is the one it was, with its sets, links and edits");
    }
    assert_eq!(members(&b.db.conn()), before);
    assert_eq!(count(&b.db.conn(), "SELECT COUNT(*) FROM files"), first.len() as i64);
}

/// Two bias frames with one header, both files gone from the library: the move rule may give one the other's row. The
/// row then says what the file is, not what it was.
#[test]
fn a_row_taken_over_describes_its_new_file() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    let twin = |pixels| super::test_support::bias(pixels);
    put(&b.library, "old/B_a.fits", &twin(1));
    b.catalog(&b.library);
    b.db.conn().execute("UPDATE files SET strong_hash = 'old', content_hash = 'old'", []).unwrap();
    std::fs::remove_file(b.library.join("old").join("B_a.fits")).unwrap();
    put(&b.card, "B_b.fits", &twin(9));
    let id = reviewed(&b);
    b.edit(id, &["B_b.fits"], tick(true)).unwrap();
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Done);
    let i = &b.items(id)["B_b.fits"];
    let row: (String, String, String) = b
        .db
        .conn()
        .query_row("SELECT filename, strong_hash, content_hash FROM files WHERE id = ?1", [i.file_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!(row, ("B_b.fits".into(), i.full_hash.clone().unwrap(), i.sample_hash.clone().unwrap()));
}

// ---- 5: other scans ----

fn root_id(b: &Bench) -> i64 {
    crate::db::get_scan_roots(&b.db.conn()).unwrap()[0].id.unwrap()
}

#[test]
fn no_scan_catalogs_half_an_import() {
    let b = Bench::new();
    let ctx = Arc::new(ctx_of(&b));
    crate::db::upsert_scan_root(&b.db.conn(), b.library.to_str().unwrap(), "normal").unwrap();
    b.db.conn().execute("UPDATE scan_roots SET monitor_enabled = 1", []).unwrap();
    put_lights(&b.card);
    let id = reviewed(&b);
    let (their_ctx, root, tried) = (ctx.clone(), root_id(&b), Arc::new(AtomicUsize::new(0)));
    let tries = tried.clone();
    let _hook = fault::install(move |p, _| {
        if matches!(p, Point::BeforePlaced | Point::ListScanned) {
            tries.fetch_add(1, Ordering::SeqCst);
            let rows = |c: &ServiceContext| count(&conn(c), "SELECT COUNT(*) FROM files");
            let before = rows(&their_ctx);
            assert!(matches!(start_scan_with_progress(&their_ctx, root, &NullEmitter), Err(ApiError::Conflict(_))));
            crate::monitor::orchestrator::run_cycle(&their_ctx, &NullEmitter, &Default::default(), None);
            assert_eq!(rows(&their_ctx), before);
            assert!(before == 0 || p == Point::ListScanned);
        }
        Ok(())
    });
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Done);
    assert_eq!(tried.load(Ordering::SeqCst), b.items(id).len() + 1);
    assert_done(&b, id, "scanned meanwhile");
    assert!(ctx.active_scans.lock().unwrap().is_empty(), "the root is given back");
    let after = start_scan_with_progress(&ctx, root, &NullEmitter).unwrap();
    assert_eq!(after.files_processed, 0);
}

fn occupy(ctx: &ServiceContext, root_id: i64) {
    let handle = ScanHandle { root_id, cancel_flag: Arc::new(AtomicBool::new(false)) };
    ctx.active_scans.lock().unwrap().insert(root_id, handle);
}

#[test]
fn an_import_waits_for_a_running_scan_and_can_be_cancelled_meanwhile() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    crate::db::upsert_scan_root(&b.db.conn(), b.library.to_str().unwrap(), "normal").unwrap();
    put(&b.card, "L_1.fits", &light("M31", 1));
    let (first, root) = (reviewed(&b), root_id(&b));
    occupy(&ctx, root);
    let said = Mutex::new(Vec::new());
    let hears = Hears(|_: &str, p: &serde_json::Value| {
        said.lock().unwrap().push(p["currentFile"].as_str().unwrap_or("").to_string());
        active::cancel(b.db.path(), first);
    });
    run::start(&b.db.conn(), first).unwrap();
    assert_eq!(go_with(&b, &ctx, first, &hears), ImportRunStatus::Cancelled);
    assert!(said.lock().unwrap()[0].contains("Waiting for a scan"));
    assert!(ctx.active_scans.lock().unwrap().contains_key(&root), "the other scan keeps its handle");

    let id = reviewed(&b);
    let waits = Hears(|_: &str, p: &serde_json::Value| {
        if p["currentFile"].as_str().unwrap_or("").contains("Waiting") {
            ctx.active_scans.lock().unwrap().remove(&root);
        }
    });
    run::start(&b.db.conn(), id).unwrap();
    assert_eq!(go_with(&b, &ctx, id, &waits), ImportRunStatus::Done);
}

/// Cancelling "the scan" of the library cancels the import that holds it, and what was placed is cataloged all the same.
#[test]
fn cancelling_the_scan_of_the_library_cancels_the_import() {
    let b = Bench::new();
    let ctx = Arc::new(ctx_of(&b));
    crate::db::upsert_scan_root(&b.db.conn(), b.library.to_str().unwrap(), "normal").unwrap();
    put_lights(&b.card);
    let (id, root) = (reviewed(&b), root_id(&b));
    let (theirs, mut placed) = (ctx.clone(), 0);
    let _hook = fault::install(move |p, _| {
        placed += usize::from(p == Point::BeforePlaced);
        if p == Point::BeforePlaced && placed == 2 {
            cancel_scan(&theirs, root).unwrap();
        }
        Ok(())
    });
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Cancelled);
    assert_cancelled_after(&b, id, 2);
}

/// During the cataloging it is too late: every file goes in, and only the follow-up is left out.
#[test]
fn cancelling_the_scan_while_it_catalogs_loses_no_file() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    crate::db::upsert_scan_root(&b.db.conn(), b.library.to_str().unwrap(), "normal").unwrap();
    put_lights(&b.card);
    let (id, root) = (reviewed(&b), root_id(&b));
    let hears = Hears(|_: &str, p: &serde_json::Value| {
        if p["phase"] == "cataloging" {
            cancel_scan(&ctx, root).unwrap();
        }
    });
    run::start(&b.db.conn(), id).unwrap();
    assert_eq!(go_with(&b, &ctx, id, &hears), ImportRunStatus::Done);
    let items = b.items(id);
    assert!(items.values().all(|i| i.copy_status == ImportCopyStatus::Cataloged));
    assert!(members(&b.db.conn()).is_empty());
    let s = summary(&b, id);
    assert!(s.all_verified);
    assert_eq!(s.follow_up_errors, ["Not done because the import was cancelled: grouping the lights."]);
}

// ---- 6: cancelled ----

fn assert_cancelled_after(b: &Bench, id: i64, placed: usize) {
    let items = b.items(id);
    let cataloged = items.values().filter(|i| i.copy_status == ImportCopyStatus::Cataloged).count();
    let pending = items.values().filter(|i| i.copy_status == ImportCopyStatus::Pending).count();
    assert_eq!((cataloged, pending), (placed, items.len() - placed));
    let run = stored(b, id);
    let s = run.summary.unwrap();
    assert_eq!((s.copied, s.all_verified, run.counts.selected), (placed as i64, false, items.len() as i64));
    assert!(run.finished_at.is_some());
    assert_eq!(members(&b.db.conn()).len(), placed, "what was copied is in its sets");
    assert_eq!(s.lights_without_calibration.iter().map(|l| l.lights).sum::<i64>(), placed as i64);
}

#[test]
fn a_cancelled_import_catalogs_and_groups_what_it_copied() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put_lights(&b.card);
    let id = b.scan();
    let (path, mut placed) = (b.db.path().to_path_buf(), 0);
    let _hook = fault::install(move |p, _| {
        placed += usize::from(p == Point::BeforePlaced);
        if p == Point::BeforePlaced && placed == 3 {
            active::cancel(&path, id);
        }
        Ok(())
    });
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Cancelled);
    assert_cancelled_after(&b, id, 3);
    // Analysis was asked for, takes long, and the user wanted to stop.
    assert_eq!(summary(&b, id).follow_up_errors, ["Not done because the import was cancelled: analyzing the lights."]);
    assert_eq!(count(&b.db.conn(), "SELECT COUNT(*) FROM frame_analysis"), 0);
}

/// A run nobody works on, its card gone for good.
#[test]
fn a_run_given_up_without_its_card_catalogs_what_it_has() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put_lights(&b.card);
    let id = reviewed(&b);
    let (card, away, mut files) = (b.card.clone(), b.base().join("card in a drawer"), 0);
    let away_too = away.clone();
    let hook = fault::install(move |p, _| {
        files += usize::from(p == Point::BetweenFiles);
        if p == Point::BetweenFiles && files == 5 { std::fs::rename(&card, &away_too) } else { Ok(()) }
    });
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Interrupted);
    drop(hook);
    assert_eq!(count(&b.db.conn(), "SELECT COUNT(*) FROM files"), 0);
    assert!(stored(&b, id).error.unwrap().contains("Connect it again"));
    assert!(ctx.active_scans.lock().unwrap().is_empty());

    let give_up = || {
        run::abandon(&b.db.conn(), id).unwrap();
        let worker = active::claim_run(b.db.path(), id).unwrap();
        active::cancel(b.db.path(), id);
        run::run_to_end(&ctx, &worker, id, &NullEmitter).unwrap()
    };
    assert_eq!(give_up(), ImportRunStatus::Cancelled);
    assert_cancelled_after(&b, id, 4);
    std::fs::rename(&away, &b.card).unwrap();
}

/// Everything was copied and the program died before the catalog; the user gives up instead of resuming.
#[test]
fn a_run_given_up_after_its_copy_is_cataloged() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put_lights(&b.card);
    let id = reviewed(&b);
    let hook = fault::install(|p, _| if p == Point::ListScanned { Err(std::io::Error::other("stop")) } else { Ok(()) });
    run::start(&b.db.conn(), id).unwrap();
    {
        let worker = active::claim_run(b.db.path(), id).unwrap();
        assert!(run::run_to_end(&ctx, &worker, id, &NullEmitter).is_err());
    }
    drop(hook);
    assert_eq!(stored(&b, id).status, ImportRunStatus::Interrupted);
    run::abandon(&b.db.conn(), id).unwrap();
    let worker = active::claim_run(b.db.path(), id).unwrap();
    active::cancel(b.db.path(), id);
    // A scan is running, and this cancel is not about the wait for it.
    occupy(&ctx, root_id(&b));
    let waits = Hears(|_: &str, p: &serde_json::Value| {
        if p["currentFile"].as_str().unwrap_or("").contains("Waiting") {
            ctx.active_scans.lock().unwrap().clear();
        }
    });
    assert_eq!(run::run_to_end(&ctx, &worker, id, &waits).unwrap(), ImportRunStatus::Done);
    assert_done(&b, id, "given up");
    assert_eq!(members(&b.db.conn()).len(), b.items(id).len());
}

// ---- 7: the parts ----

#[test]
fn each_part_can_be_switched_off() {
    let links = "SELECT COUNT(*) FROM calibration_set_to_frames";
    for (group, matching) in [(false, false), (false, true), (true, false)] {
        let b = Bench::new();
        let ctx = ctx_of(&b);
        put_night(&b.card);
        let id = b.scan();
        follow_up(&b, id, group, matching, false);
        assert_eq!(import(&b, &ctx, id), ImportRunStatus::Done);
        assert_done(&b, id, "parts");
        let c = b.db.conn();
        assert_eq!(!members(&c).is_empty(), group);
        assert_eq!(count(&c, links), 0, "nothing to match without sets, or matching is off");
        assert!(summary(&b, id).lights_without_calibration.is_empty(), "nobody looked");
        assert!(count(&c, "SELECT COUNT(*) FROM calibration_set") > 0);
    }
}

#[test]
fn lights_without_flats_or_darks_are_counted_by_set_and_filter() {
    use ImportMissingCalibration::*;
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put_lights(&b.card);
    put_darks(&b.card);
    for n in 0..3 {
        let at = format!("2026-12-14T14:0{n}:00");
        put(&b.card, &format!("flats/F_{n}.fits"), &calibration("Flat", Some("Ha"), 2.0, &at));
    }
    // Without coordinates it can be in no set.
    let nowhere = shot(&Shot { kind: "Light", object: None, filter: Some("Ha"), exposure: 300.0, at: "2026-12-14T09:00:00", camera: CAMERA });
    put(&b.card, "nowhere.fits", &nowhere);
    let id = reviewed(&b);
    b.edit(id, &["nowhere.fits"], ImportEdit { target: Some(Some("M33".into())), ..tick(true) }).unwrap();
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Done);
    let s = summary(&b, id);
    let seen: Vec<(&str, Option<&str>, i64, &[ImportMissingCalibration])> = s
        .lights_without_calibration
        .iter()
        .map(|l| (l.name.as_str(), l.filter.as_deref(), l.lights, l.missing.as_slice()))
        .collect();
    assert_eq!(seen, [("M31", Some("L"), 4, &[Flat][..]), ("M31", Some("OIII"), 4, &[Flat][..])]);
    assert_eq!(s.follow_up_errors, ["1 light is in no frame set: it has no usable coordinates or no date."]);
}

/// Flats and darks taken days later: the sets that waited for them are matched, and no other set is touched.
#[test]
fn calibration_taken_later_goes_to_the_sets_that_waited_for_it() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put_lights(&b.card);
    let other_camera = shot(&Shot {
        kind: "Light", object: Some(("M81", 148.9, 69.1)), filter: Some("Ha"), exposure: 300.0, at: "2026-12-14T10:00:00",
        camera: "ASI533MM",
    });
    put(&b.card, "M81.fits", &other_camera);
    let id = reviewed(&b);
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Done);
    assert_eq!(summary(&b, id).lights_without_calibration.iter().map(|l| l.lights).sum::<i64>(), 17);

    let steps = |put_more: fn(&Path)| {
        b.change_card(put_more);
        let id = reviewed(&b);
        let matched = Mutex::new(Vec::new());
        let hears = Hears(|_: &str, p: &serde_json::Value| {
            if let Some(name) = p["currentFile"].as_str().unwrap_or("").strip_prefix("Matching calibration: ") {
                matched.lock().unwrap().push(name.to_string());
            }
        });
        run::start(&b.db.conn(), id).unwrap();
        assert_eq!(go_with(&b, &ctx, id, &hears), ImportRunStatus::Done);
        assert_done(&b, id, "later");
        let mut matched = matched.into_inner().unwrap();
        matched.sort();
        matched
    };
    let linked = |kind: &str| {
        count(&b.db.conn(), &format!("SELECT COUNT(*) FROM calibration_set_to_frames WHERE source_type = 'frame' AND calibration_type = '{kind}'"))
    };
    assert_eq!(steps(put_flats), ["M31", "M42"], "the set of another camera has nothing to gain");
    assert_eq!((linked("Flat"), linked("Dark")), (16, 0));
    assert_eq!(steps(put_darks), ["M31", "M42"]);
    assert_eq!((linked("Flat"), linked("Dark")), (16, 16));
    // The flats have darks of 60 s and 300 s and nothing of their own exposure: bias is what they lack.
    let own = "SELECT COUNT(*) FROM calibration_set_to_frames WHERE source_type = 'calibration_set'";
    let before = count(&b.db.conn(), own);
    let bias = |card: &Path| {
        for n in 0..3 {
            put(card, &format!("bias/B_{n}.fits"), &calibration("Bias", None, 0.0, &format!("2026-12-14T20:0{n}:00")));
        }
    };
    let matched = steps(bias);
    assert_eq!(before == 0, matched == ["M31", "M42"], "{before} {matched:?}");
    assert!(count(&b.db.conn(), own) > 0);

    // Where another camera only warns, its flats may serve the set that still has none.
    {
        let c = b.db.conn();
        let mut config = crate::calibration::configurable_matcher::load_config(&c);
        config.lights.flat.as_mut().unwrap().instrume.mode = crate::calibration::config::MatchMode::Warning;
        let json = config.to_json().unwrap();
        let store = "INSERT INTO settings (key, value) VALUES ('calibration.matching_config', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value";
        c.execute(store, [json]).unwrap();
    }
    let more = |card: &Path| {
        put(card, "late/F.fits", &calibration("Flat", Some("Ha"), 2.0, "2026-12-15T14:00:00"));
    };
    assert_eq!(steps(more), ["M81"]);
}

#[test]
fn calibration_assigned_by_hand_stays() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put(&b.library, "old/M31_old.fits", &light_at(M31, "Ha", "2026-12-12T05:00:00"));
    for n in 0..3 {
        let at = format!("2026-12-01T14:0{n}:00");
        put(&b.library, &format!("old/F_{n}.fits"), &calibration("Flat", Some("Ha"), 2.0, &at));
    }
    b.catalog(&b.library);
    auto_generate_frame_sets(&ctx, None, None, &NullEmitter).unwrap();
    let (frame, set) = {
        let c = b.db.conn();
        (count(&c, "SELECT id FROM frames WHERE imagetyp = 'Light'"), count(&c, "SELECT id FROM calibration_set"))
    };
    manual_assign_calibration(&ctx, vec![frame], set, "Flat".into()).unwrap();

    put_night(&b.card);
    let id = reviewed(&b);
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Done);
    let c = b.db.conn();
    let link = |what: &str| {
        count(&c, &format!("SELECT {what} FROM calibration_set_to_frames WHERE source_type = 'frame' AND calibration_type = 'Flat' AND source_id = {frame}"))
    };
    assert_eq!((link("calibration_set_id"), link("is_manual_override")), (set, 1));
    // The set was matched: the light got its dark, and its neighbours the nearer flats.
    let dark = format!("SELECT COUNT(*) FROM calibration_set_to_frames WHERE source_type = 'frame' AND calibration_type = 'Dark' AND source_id = {frame}");
    assert_eq!(count(&c, &dark), 1);
    let to_old = format!("SELECT COUNT(*) FROM calibration_set_to_frames WHERE source_type = 'frame' AND calibration_set_id = {set}");
    assert_eq!(count(&c, &to_old), 1);
}

/// A light with stars to measure.
fn starry(seq: u64) -> Vec<u8> {
    starry_at("M31", 10.68, seq)
}

fn starry_at(object: &str, ra: f64, seq: u64) -> Vec<u8> {
    let (data, w, h) = crate::test_support::fixture_field(seq, 1.0, 0.002);
    let mut out = Vec::new();
    let at = format!("DATE-OBS= '2026-12-13T05:0{seq}:00'");
    for text in [
        "SIMPLE  =                    T", "BITPIX  =                   16", "NAXIS   =                    2",
        &format!("NAXIS1  = {w:>20}"), &format!("NAXIS2  = {h:>20}"), "BZERO   =                32768",
        "BSCALE  =                    1", &format!("OBJECT  = '{object:<8}'"), "IMAGETYP= 'Light   '", "INSTRUME= 'ASI2600MM'",
        "FILTER  = 'Ha      '", "XBINNING=                    1", "YBINNING=                    1", "EXPTIME =                300.0", &format!("RA      = {ra:>20.4}"),
        "DEC     =              41.2700", &at, "END",
    ] {
        let mut card = [b' '; 80];
        card[..text.len()].copy_from_slice(text.as_bytes());
        out.extend(card);
    }
    out.resize(out.len().next_multiple_of(2880), b' ');
    for v in data {
        out.extend((((v.clamp(0.0, 1.0) * 65535.0).round() as i32 - 32768) as i16).to_be_bytes());
    }
    out.resize(out.len().next_multiple_of(2880), 0);
    out
}

#[test]
fn the_lights_are_analyzed_and_one_that_cannot_be_is_reported() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    for seq in 1..=2 {
        put(&b.card, &format!("L_{seq}.fits"), &starry(seq));
    }
    // Half of its pixels are missing.
    let whole = starry(3);
    put(&b.card, "L_3.fits", &whole[..whole.len() / 2]);
    let id = b.scan();
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Done);
    let c = b.db.conn();
    assert_eq!(count(&c, "SELECT COUNT(*) FROM frame_analysis"), 2);
    let s = summary(&b, id);
    assert!(s.all_verified);
    assert_eq!(s.follow_up_errors.len(), 1, "{:?}", s.follow_up_errors);
    assert!(s.follow_up_errors[0].starts_with("1 light of M31 could not be analyzed. L_3.fits: the file is incomplete or damaged"), "{:?}", s.follow_up_errors);
    assert_eq!(members(&c).len(), 3);
}

/// The analysis waits behind another job; the cancel reaches it there, and the rest of the import stands.
#[test]
fn a_cancel_during_the_follow_up_stops_only_that() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put(&b.card, "L_1.fits", &starry(1));
    let id = b.scan();
    let busy = Arc::new(AtomicBool::new(false));
    let kind = crate::services::compute_queue::ComputeJobKind::MasterBuild;
    let (permit, _) = ctx.compute_queue.acquire(kind, "another job", busy).unwrap();
    let hears = Hears(|_: &str, p: &serde_json::Value| {
        if p["currentFile"].as_str().unwrap_or("").starts_with("Analyzing") {
            active::cancel(b.db.path(), id);
        }
    });
    run::start(&b.db.conn(), id).unwrap();
    assert_eq!(go_with(&b, &ctx, id, &hears), ImportRunStatus::Done);
    drop(permit);
    let s = summary(&b, id);
    assert!(s.all_verified);
    assert_eq!(s.follow_up_errors, ["Not done because the import was cancelled: analyzing the lights."]);
    assert_eq!(members(&b.db.conn()).len(), 1);
    assert_eq!(count(&b.db.conn(), "SELECT COUNT(*) FROM frame_analysis"), 0);
    assert!(ctx.active_analyses.lock().unwrap().is_empty());
}

/// What the analysis finished before the cancel is kept, and the summary does not deny it.
#[test]
fn an_analysis_cancelled_in_part_is_not_finished() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put(&b.card, "L_1.fits", &starry_at("M31", 10.68, 1));
    put(&b.card, "L_2.fits", &starry_at("M110", 100.0, 2));
    let id = b.scan();
    follow_up(&b, id, true, false, true);
    let hears = Hears(|_: &str, p: &serde_json::Value| {
        let what = p["currentFile"].as_str().unwrap_or("");
        if what.starts_with("Analyzing") && what.ends_with(".fits") {
            active::cancel(b.db.path(), id);
        }
    });
    run::start(&b.db.conn(), id).unwrap();
    assert_eq!(go_with(&b, &ctx, id, &hears), ImportRunStatus::Done);
    assert_eq!(count(&b.db.conn(), "SELECT COUNT(*) FROM frame_analysis"), 1);
    let said = "Not finished because the import was cancelled: analyzing the lights.";
    assert_eq!(summary(&b, id).follow_up_errors, [said]);
}

#[test]
fn a_damaged_xisf_is_said_in_plain_words() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put_lights(&b.card);
    let xisf = b.card.join("n2").join("M42_Ha_3.xisf");
    let whole = std::fs::read(&xisf).unwrap();
    std::fs::remove_dir_all(b.card.join("n1")).unwrap();
    std::fs::remove_dir_all(b.card.join("n2")).unwrap();
    put(&b.card, "M42.xisf", &whole[..whole.len() - 3000]);
    let id = b.scan();
    follow_up(&b, id, true, false, true);
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Done);
    let said = "1 light of M42 could not be analyzed. M42.xisf: the file is incomplete or damaged";
    assert_eq!(summary(&b, id).follow_up_errors, [said]);
}

/// A part that fails is said and stops no other.
#[test]
fn a_failing_part_is_reported_and_the_others_go_on() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put_night(&b.card);
    let id = reviewed(&b);
    b.db.conn()
        .execute_batch(
            "CREATE TRIGGER stop BEFORE INSERT ON frames_set WHEN NEW.name = 'M42'
             BEGIN SELECT RAISE(ABORT, 'no room for it'); END",
        )
        .unwrap();
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Done);
    let s = summary(&b, id);
    assert!(s.all_verified);
    assert!(s.follow_up_errors[0].contains("could not be grouped") && s.follow_up_errors[0].contains("no room for it"));
    let c = b.db.conn();
    assert!(b.items(id).values().all(|i| i.copy_status == ImportCopyStatus::Cataloged));
    // The set that was made before the failure is whole and matched.
    let grouped = members(&c).len() as i64;
    let flats = "SELECT COUNT(*) FROM calibration_set_to_frames WHERE source_type = 'frame' AND calibration_type = 'Flat'";
    assert_eq!(count(&c, flats), grouped);
}

// ---- the library's root, refusals, retries ----

#[test]
fn a_library_inside_a_scan_root_uses_it_and_its_camera_rule() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    let root = crate::db::upsert_scan_root(&b.db.conn(), b.library.to_str().unwrap(), "normal").unwrap();
    b.db.conn().execute("UPDATE scan_roots SET unique_camera = 1", []).unwrap();
    std::fs::create_dir(b.library.join("Nights")).unwrap();
    put_lights(&b.card);
    let id = b.scan();
    let mut inside = b.library.join("Nights").to_string_lossy().into_owned();
    if cfg!(windows) {
        inside = inside.to_uppercase();
    }
    let options = ImportOptions {
        library_path: Some(inside),
        follow_up: ImportFollowUp { group: true, match_calibration: false, analyze: false },
        ..b.options()
    };
    plan::set_options(&b.db.conn(), id, &options).unwrap();
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Done);
    let c = b.db.conn();
    assert_eq!(count(&c, "SELECT COUNT(*) FROM scan_roots"), 1);
    let after = start_scan_with_progress(&ctx, root, &NullEmitter).unwrap();
    assert_eq!((after.files_processed, after.files_found), (0, b.items(id).len()), "a scan knows every path");
    assert_eq!(count(&c, "SELECT COUNT(DISTINCT instrume) FROM frames"), 1);
    assert_ne!(text(&c, "SELECT instrume FROM frames LIMIT 1"), CAMERA, "the camera has the root's suffix");
}

#[test]
fn a_folder_that_became_special_since_the_review_is_refused() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put(&b.card, "L_1.fits", &light("M31", 1));
    let id = reviewed(&b);
    run::start(&b.db.conn(), id).unwrap();
    crate::db::upsert_scan_root(&b.db.conn(), b.library.to_str().unwrap(), "sync_incoming").unwrap();
    assert_eq!(go_with(&b, &ctx, id, &NullEmitter), ImportRunStatus::Interrupted);
    assert!(stored(&b, id).error.unwrap().contains("has its own use"));
    assert_eq!(std::fs::read_dir(&b.library).unwrap().count(), 0, "nothing was copied");
}

#[test]
fn a_copy_the_scanner_refuses_is_named_and_stays_a_copy() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put_lights(&b.card);
    let id = reviewed(&b);
    let victim: PathBuf = below(&b.library, dest(&b.items(id)["n1/M31_Ha_0.fits"]));
    let hears = Hears(|_: &str, p: &serde_json::Value| {
        if p["phase"] == "cataloging" && victim.is_file() {
            std::fs::remove_file(&victim).unwrap();
        }
    });
    run::start(&b.db.conn(), id).unwrap();
    assert_eq!(go_with(&b, &ctx, id, &hears), ImportRunStatus::Done);
    let i = &b.items(id)["n1/M31_Ha_0.fits"];
    assert_eq!((i.copy_status, i.file_id), (ImportCopyStatus::Placed, None));
    assert!(i.error.as_deref().unwrap().starts_with("cannot be read"), "{:?}", i.error);
    let s = summary(&b, id);
    assert_eq!((s.copied, s.failed), (b.items(id).len() as i64, 0));
    assert!(s.follow_up_errors[0].starts_with("Copied and verified, but not in the catalog: M31_Ha_0.fits (cannot be read"));
    assert_eq!(members(&b.db.conn()).len(), b.items(id).len() - 1);
}

/// Weeks later the one failed file is tried again; what the user made of the others is theirs.
#[test]
fn a_retry_follows_up_only_what_is_new() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put_lights(&b.card);
    let id = reviewed(&b);
    let mut failed = false;
    let hook = fault::install(move |p, path| {
        if p == Point::SourceRead && path.ends_with("M42_Ha_1.fits") && !std::mem::replace(&mut failed, true) {
            return Err(std::io::Error::other("a bad sector"));
        }
        Ok(())
    });
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Done);
    drop(hook);
    assert_eq!(summary(&b, id).failed, 1);
    b.db.conn().execute("DELETE FROM frames_set WHERE name = 'M31'", []).unwrap();
    run::resume(&b.db.conn(), id, true).unwrap();
    assert_eq!(go_with(&b, &ctx, id, &NullEmitter), ImportRunStatus::Done);
    assert_done(&b, id, "retried");
    let members = members(&b.db.conn());
    assert_eq!(members.len(), 4, "{members:?}");
    assert!(members.iter().all(|m| m.0 == "M42"));
}

/// A file the scanner refused stays `placed`. Once the import is through with it, one the user deleted stays deleted.
#[test]
fn a_retry_does_not_bring_back_a_refused_file_the_user_deleted() {
    let b = Bench::new();
    let ctx = ctx_of(&b);
    put_lights(&b.card);
    let id = reviewed(&b);
    let mut failed = false;
    let hook = fault::install(move |p, path| {
        if p == Point::SourceRead && path.ends_with("M42_Ha_1.fits") && !std::mem::replace(&mut failed, true) {
            return Err(std::io::Error::other("a bad sector"));
        }
        Ok(())
    });
    // Gone while the scanner looks, so it is refused: from here on it is as if the user had deleted it.
    let victim: PathBuf = below(&b.library, dest(&b.items(id)["n1/M31_Ha_0.fits"]));
    let hears = Hears(|_: &str, p: &serde_json::Value| {
        if p["phase"] == "cataloging" && victim.is_file() {
            std::fs::remove_file(&victim).unwrap();
        }
    });
    run::start(&b.db.conn(), id).unwrap();
    assert_eq!(go_with(&b, &ctx, id, &hears), ImportRunStatus::Done);
    drop(hook);
    assert_eq!(b.items(id)["n1/M31_Ha_0.fits"].copy_status, ImportCopyStatus::Placed);

    run::resume(&b.db.conn(), id, true).unwrap();
    assert_eq!(go_with(&b, &ctx, id, &NullEmitter), ImportRunStatus::Done);
    let items = b.items(id);
    assert_eq!(items.values().filter(|i| i.copy_status == ImportCopyStatus::Cataloged).count(), items.len() - 1);
    assert!(!victim.exists(), "the deleted file is back");
}

// ---- 8: with a second copy ----

/// Runs a run whose second drive is pulled at its fifth second copy; the drive's folder is then at the returned path.
fn import_and_pull(b: &Bench, ctx: &ServiceContext, id: i64) -> PathBuf {
    let (library, second, away) = (b.library.clone(), b.second.clone(), b.base().join("unplugged"));
    let (to, mut files) = (away.clone(), 0);
    let _hook = fault::install(move |p, path| {
        files += usize::from(p == Point::BetweenFiles && path.starts_with(&library));
        if p == Point::BetweenFiles && files == 5 && second.exists() { std::fs::rename(&second, &to) } else { Ok(()) }
    });
    assert_eq!(import(b, ctx, id), ImportRunStatus::Interrupted);
    away
}

/// The night is in the catalog all the same, once, and what the user does with it before the drive is back stays.
#[test]
fn a_lost_second_drive_delays_neither_the_catalog_nor_the_follow_up() {
    let b = Bench::new().with_second();
    let ctx = ctx_of(&b);
    // No darks: the summary has something to say about the calibration.
    put_lights(&b.card);
    put_flats(&b.card);
    let id = reviewed(&b);
    let away = import_and_pull(&b, &ctx, id);
    let run = stored(&b, id);
    assert!(run.error.unwrap().starts_with("The library is complete; second copies are missing."));
    assert_eq!((run.counts.to_copy, run.counts.to_catalog, run.counts.second_copied), (0, 0, 4));
    let usual = Usual::new(&b);
    usual.scan();
    usual.generate_and_match();
    assert_same(&b.db.conn(), &conn(&usual.ctx), "without the second drive");

    // A file moved in the app, a set the user deleted, a value corrected.
    let from = below(&b.library, b.items(id)["n1/flats/F_L_2.fits"].dest_rel.as_deref().unwrap());
    let to = b.library.join("moved.fits");
    let file = b.file_id(&from);
    std::fs::rename(&from, &to).unwrap();
    let c = b.db.conn();
    c.execute("UPDATE files SET path = ?1, filename = 'moved.fits' WHERE id = ?2", (to.to_str().unwrap(), file)).unwrap();
    c.execute("DELETE FROM frames_set WHERE name = 'M42'", []).unwrap();
    c.execute("UPDATE frames SET filter = 'mine', override = 1 WHERE file_id = ?1", [file]).unwrap();
    let theirs = picture(&c);

    std::fs::rename(&away, &b.second).unwrap();
    let drawer = b.base().join("card in a drawer");
    std::fs::rename(&b.card, &drawer).unwrap();
    let hook = fault::install(|p, _| {
        let later = [Point::ListScanned, Point::CatalogStored, Point::Joined, Point::Grouped, Point::SetMatched];
        assert!(!later.contains(&p), "{p:?} was done again");
        Ok(())
    });
    assert_eq!(resume(&b, &ctx, id), ImportRunStatus::Done);
    drop(hook);
    std::fs::rename(&drawer, &b.card).unwrap();
    assert!(picture(&b.db.conn()) == theirs, "the resume touched the catalog");
    let before = run.summary.unwrap();
    let s = summary(&b, id);
    assert!(s.all_verified && s.second_copied == 34 && !s.lights_without_calibration.is_empty(), "{s:?}");
    let expected = ImportSummary { second_copied: 34, all_verified: true, ..before };
    assert_eq!(s, expected);
    for (rel, i) in b.items(id) {
        let copy = below(&b.second, i.second_rel.as_deref().or(i.dest_rel.as_deref()).unwrap());
        assert!(std::fs::read(copy).unwrap() == std::fs::read(&i.source_path).unwrap(), "{rel}");
    }
}

/// Cancelled at a second copy: the library's files are cataloged and grouped, and the rest can be made from history.
#[test]
fn a_cancel_during_the_second_copies_catalogs_everything() {
    let b = Bench::new().with_second();
    let ctx = ctx_of(&b);
    put_lights(&b.card);
    let id = reviewed(&b);
    let (path, library, mut files) = (b.db.path().to_path_buf(), b.library.clone(), 0);
    let hook = fault::install(move |p, at| {
        files += usize::from(p == Point::BetweenFiles && at.starts_with(&library));
        if p == Point::BetweenFiles && files == 3 {
            active::cancel(&path, id);
        }
        Ok(())
    });
    assert_eq!(import(&b, &ctx, id), ImportRunStatus::Cancelled);
    drop(hook);
    let n = b.items(id).len();
    let c = stored(&b, id).counts;
    assert_eq!((c.copied, c.to_catalog, c.second_copied + c.second_to_copy), (n as i64, 0, n as i64));
    assert!(c.second_to_copy > 0 && !summary(&b, id).all_verified);
    assert_eq!(members(&b.db.conn()).len(), n);
    let theirs = picture(&b.db.conn());
    run::resume(&b.db.conn(), id, true).unwrap();
    assert_eq!(go_with(&b, &ctx, id, &NullEmitter), ImportRunStatus::Done);
    assert_done(&b, id, "from history");
    assert!(picture(&b.db.conn()) == theirs);
}

/// An interrupted run is ended instead of resumed: nothing is cataloged twice.
#[test]
fn a_run_can_be_ended_without_its_second_copies() {
    let b = Bench::new().with_second();
    let ctx = ctx_of(&b);
    put_lights(&b.card);
    let id = reviewed(&b);
    import_and_pull(&b, &ctx, id);
    let theirs = picture(&b.db.conn());
    let before = summary(&b, id);
    run::abandon(&b.db.conn(), id).unwrap();
    let worker = active::claim_run(b.db.path(), id).unwrap();
    active::cancel(b.db.path(), id);
    assert_eq!(run::run_to_end(&ctx, &worker, id, &NullEmitter).unwrap(), ImportRunStatus::Cancelled);
    assert_eq!(summary(&b, id), before);
    assert_eq!(stored(&b, id).counts.second_to_copy, 12);
    assert!(picture(&b.db.conn()) == theirs);
}
