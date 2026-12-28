//! Whole copies over generated frames, broken in every place a copy can break. Every bench watches its card: a test
//! that leaves a trace on the source fails, whatever else it proves.

use super::fault::{self, Point};
use super::models::*;
use super::test_support::{below, bias, differing, dest, light, put, snapshot, tick, Bench};
use super::{active, db, plan, run};
use crate::api::ApiError;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

/// A light of about ten buffers, so that a copy has a middle; the bytes differ per `seq`.
pub(super) fn frame(object: &str, seq: u32) -> Vec<u8> {
    let mut out = light(object, seq);
    let mut state = 0x9E37_79B9_7F4A_7C15u64 ^ u64::from(seq + 1);
    while out.len() < 230 * 2880 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend(state.to_le_bytes());
    }
    out
}

pub(super) const FOLDER: &str = "Lights/M31/2026-12-12/Ha";

/// Four lights, two of them with one name in two spellings, and a bias.
pub(super) fn load(b: &Bench) {
    put(&b.card, "a/L_001.fits", &frame("M31", 1));
    put(&b.card, "a/L_002.fits", &frame("M31", 2));
    put(&b.card, "b/l_001.FITS", &frame("M31", 3));
    put(&b.card, "b/L 003 é.fits", &frame("M31", 4));
    put(&b.card, "bias/B_1.fits", &bias(1));
}

pub(super) fn go_on(b: &Bench, id: i64) -> ImportRunStatus {
    run::run(&b.db.conn(), id, &AtomicBool::new(false), &mut |_| {}).unwrap()
}

pub(super) fn copy(b: &Bench, id: i64) -> ImportRunStatus {
    run::start(&b.db.conn(), id).unwrap();
    go_on(b, id)
}

pub(super) fn resume(b: &Bench, id: i64) -> ImportRunStatus {
    run::resume(&b.db.conn(), id, false).unwrap();
    go_on(b, id)
}

pub(super) fn stored(b: &Bench, id: i64) -> ImportRun {
    db::get_run(&b.db.conn(), id, &Default::default()).unwrap().unwrap()
}

fn library(b: &Bench) -> BTreeMap<String, Vec<u8>> {
    files_of(&b.library)
}

/// Files of a folder by path relative to it.
pub(super) fn files_of(root: &Path) -> BTreeMap<String, Vec<u8>> {
    snapshot(root)
        .into_iter()
        .filter_map(|(path, seen)| {
            let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            Some((rel, seen.bytes?))
        })
        .collect()
}

/// Whatever carries a frame's extension is a whole original.
pub(super) fn assert_no_half_file(card: &[Vec<u8>], files: &BTreeMap<String, Vec<u8>>, when: &str) {
    for (rel, bytes) in files.iter().filter(|(rel, _)| !rel.ends_with(".athimport")) {
        assert!(card.contains(bytes), "{when}: {rel} is no copy of anything on the card");
    }
}

/// Every ticked file is in the library under the name its item says, byte for byte and with its time; nothing else is.
pub(super) fn assert_complete(b: &Bench, id: i64, when: &str) {
    let items = b.items(id);
    let files = library(b);
    for (rel, item) in &items {
        assert_eq!(item.copy_status, ImportCopyStatus::Placed, "{when}: {rel} {:?}", item.error);
        let original = std::fs::read(&item.source_path).unwrap();
        assert!(files[dest(item)] == original, "{when}: {rel}");
        assert_eq!(item.full_hash.as_deref(), Some(&*format!("{:016x}", xxhash_rust::xxh3::xxh3_64(&original))), "{when}");
        let sample = athenaeum_transfer::content_hash::compute_xxhash(Path::new(&item.source_path)).unwrap();
        assert_eq!(item.sample_hash, Some(sample), "{when}: {rel}");
        let time = |p: &Path| std::fs::metadata(p).unwrap().modified().unwrap();
        assert_eq!(time(&below(&b.library, dest(item))), time(Path::new(&item.source_path)), "{when}: {rel}");
    }
    assert_eq!(files.len(), items.len(), "{when}: {:?}", files.keys());
    let run = stored(b, id);
    assert_eq!((run.status, run.error), (ImportRunStatus::Done, None), "{when}");
    let summary = run.summary.unwrap();
    assert_eq!((summary.copied, summary.failed, summary.all_verified), (items.len() as i64, 0, true), "{when}");
}

/// Do something at the `nth` time a point is reached.
pub(super) fn at(point: Point, nth: usize, mut act: impl FnMut(&Path) -> io::Result<()> + 'static) -> fault::Installed {
    let mut hits = 0;
    fault::install(move |p, path| {
        if p == point {
            hits += 1;
            if hits == nth {
                return act(path);
            }
        }
        Ok(())
    })
}

// ---- the whole way ----

#[test]
fn a_run_copies_every_ticked_file_and_only_those() {
    let b = Bench::new();
    load(&b);
    put(&b.card, "b/left.fits", &frame("M31", 9));
    let id = b.scan();
    b.edit(id, &["b/left.fits"], tick(false)).unwrap();
    let told = RefCell::new(Vec::new());
    let conn = b.db.conn();
    assert!(matches!(run::run(&conn, id, &AtomicBool::new(false), &mut |_| {}), Err(ApiError::Conflict(_))));
    run::start(&conn, id).unwrap();
    assert!(matches!(run::start(&conn, id), Err(ApiError::Conflict(_))), "it runs already");
    let end = run::run(&conn, id, &AtomicBool::new(false), &mut |p| told.borrow_mut().push(p)).unwrap();
    assert_eq!(end, ImportRunStatus::Done);

    let files = library(&b);
    let names: Vec<&str> = files.keys().map(String::as_str).collect();
    let expected = [
        "Bias/ASI2600MM/gain100/B_1.fits".to_string(),
        format!("{FOLDER}/L 003 é.fits"),
        format!("{FOLDER}/L_001.fits"),
        format!("{FOLDER}/L_002.fits"),
        format!("{FOLDER}/l_001_2.FITS"),
    ];
    assert_eq!(names, expected);
    let run = stored(&b, id);
    let summary = run.summary.unwrap();
    assert_eq!((summary.copied, summary.adopted, summary.skipped_unticked, summary.failed), (5, 0, 1, 0));
    assert!(summary.all_verified && run.started_at.is_some() && run.finished_at.is_some());
    assert_eq!(b.items(id)["b/left.fits"].copy_status, ImportCopyStatus::Pending);
    let told = told.into_inner();
    let last = told.last().unwrap();
    assert_eq!((last.current, last.total, last.bytes_done), (5, 5, last.bytes_total));
    assert_eq!(summary.bytes, last.bytes_total);
    assert!(told.windows(2).all(|w| w[0].bytes_done <= w[1].bytes_done && w[0].current <= w[1].current));
}

/// The frames that cannot be taken again go first.
#[test]
fn lights_are_copied_before_calibration_frames() {
    let b = Bench::new();
    put(&b.card, "1/B_1.fits", &bias(1));
    put(&b.card, "2/L_1.fits", &frame("M31", 1));
    let id = b.scan();
    let _hook = at(Point::BetweenFiles, 2, |_| Err(io::ErrorKind::NotConnected.into()));
    assert_eq!(copy(&b, id), ImportRunStatus::Interrupted);
    let i = b.items(id);
    assert_eq!(i["2/L_1.fits"].copy_status, ImportCopyStatus::Placed);
    assert_eq!(i["1/B_1.fits"].copy_status, ImportCopyStatus::Pending);
}

#[test]
fn a_file_system_without_hard_links_is_served_by_a_rename() {
    let b = Bench::new();
    load(&b);
    let id = b.scan();
    let _hook = fault::install(|p, _| if p == Point::HardLink { Err(io::ErrorKind::Unsupported.into()) } else { Ok(()) });
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    assert_complete(&b, id, "rename");
}

// ---- killed ----

const KILL_AT: &str = "ATHENAEUM_IMPORT_TEST_KILL_AT";
const KILL_BASE: &str = "ATHENAEUM_IMPORT_TEST_BASE";
const KILL_NO_LINKS: &str = "ATHENAEUM_IMPORT_TEST_NO_LINKS";
const SURVIVED: i32 = 77;

/// Every stage, and the time it is reached that falls into the second file or later.
pub(super) const STAGES: [(Point, usize); 11] = [
    (Point::TempCreated, 2),
    (Point::TempWrite, 18),
    (Point::SourceRead, 9),
    (Point::Flushed, 2),
    (Point::Hashed, 2),
    (Point::VerifiedStored, 2),
    (Point::HardLink, 2),
    (Point::Published, 2),
    (Point::Unlinked, 2),
    (Point::BeforePlaced, 2),
    (Point::BetweenFiles, 3),
];

/// The process that dies: started by the test below, a test that does nothing otherwise.
#[test]
fn child_that_is_killed() {
    let (Ok(stage), Ok(base)) = (std::env::var(KILL_AT), std::env::var(KILL_BASE)) else { return };
    let no_links = std::env::var(KILL_NO_LINKS).is_ok();
    let (point, mut left) = STAGES[stage.parse::<usize>().unwrap()];
    let b = Bench::of(Path::new(&base));
    let conn = b.db.conn();
    let (id, status): (i64, String) =
        conn.query_row("SELECT id, status FROM import_runs", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    if status == "ready" {
        run::start(&conn, id).unwrap();
    } else {
        // The second time round one file less is left to do.
        run::resume(&conn, id, false).unwrap();
        left = left.div_ceil(2);
    }
    let _hook = fault::install(move |p, _| {
        if p == point {
            left -= 1;
            if left == 0 {
                std::process::abort();
            }
        }
        if p == Point::HardLink && no_links { Err(io::ErrorKind::Unsupported.into()) } else { Ok(()) }
    });
    let _ = run::run(&conn, id, &AtomicBool::new(false), &mut |_| {});
    std::process::exit(SURVIVED);
}

fn kill_at_every_stage(no_links: bool) {
    // A mistake in one stage must not hide the others, and the processes can die side by side.
    std::thread::scope(|scope| {
        for stage in 0..STAGES.len() {
            scope.spawn(move || {
                let when = format!("killed at {:?}, no_links {no_links}", STAGES[stage].0);
                let b = Bench::new();
                load(&b);
                let originals: Vec<Vec<u8>> = snapshot(&b.card).into_values().filter_map(|s| s.bytes).collect();
                // Another import's unfinished file, and one that only looks like ours.
                let foreign = [format!("{FOLDER}/.99999-1.athimport"), format!("{FOLDER}/mine.athimport")];
                for rel in &foreign {
                    put(&b.library, rel, b"not yours");
                }
                let id = b.scan();
                for _ in 0..2 {
                    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
                    child
                        .args(["import::copy_tests::child_that_is_killed", "--exact", "--test-threads=1"])
                        .env(KILL_AT, stage.to_string())
                        .env(KILL_BASE, b.base())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null());
                    if no_links {
                        child.env(KILL_NO_LINKS, "1");
                    }
                    let end = child.status().unwrap();
                    assert!(!end.success() && end.code() != Some(SURVIVED) && end.code() != Some(101), "{when}: {end:?}");
                    let files: BTreeMap<_, _> = library(&b).into_iter().filter(|(rel, _)| !foreign.contains(rel)).collect();
                    assert_no_half_file(&originals, &files, &when);
                    // The process did die where it was told to: with its temp file there, or with none.
                    let temps = files.keys().filter(|rel| rel.ends_with(".athimport")).count();
                    let point = STAGES[stage].0;
                    let after = matches!(point, Point::Unlinked | Point::BeforePlaced | Point::BetweenFiles);
                    let expected = usize::from(!after && !(no_links && point == Point::Published));
                    assert_eq!(temps, expected, "{when}: {:?}", files.keys());
                    assert_eq!(stored(&b, id).status, ImportRunStatus::Interrupted, "{when}");
                }
                assert_eq!(resume(&b, id), ImportRunStatus::Done, "{when}");
                for rel in &foreign {
                    let path = below(&b.library, rel);
                    assert_eq!(std::fs::read(&path).unwrap(), b"not yours", "{when}");
                    std::fs::remove_file(path).unwrap();
                }
                assert_complete(&b, id, &when);
                let summary = stored(&b, id).summary.unwrap();
                assert_eq!(summary.adopted, 0, "{when}: its own files are not found ones");
            });
        }
    });
}

#[test]
fn a_run_killed_at_any_stage_twice_is_finished_by_a_resume() {
    kill_at_every_stage(false);
}

#[test]
fn a_run_killed_where_there_are_no_hard_links_is_finished_by_a_resume() {
    kill_at_every_stage(true);
}

/// What a crash leaves can be damaged by the time of the resume; a proven file is proven again.
#[test]
fn a_verified_file_is_checked_again_before_it_gets_its_name() {
    let b = Bench::new();
    load(&b);
    let id = b.scan();
    let hook = at(Point::VerifiedStored, 1, |_| panic!("stop here"));
    run::start(&b.db.conn(), id).unwrap();
    let kept = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| go_on(&b, id)));
    assert!(kept.is_err());
    drop(hook);
    let i = b.items(id).into_values().find(|i| i.copy_status == ImportCopyStatus::Verified).unwrap();
    // The panic removed the temp file on its way out; a kill would not have. Put a damaged one there.
    let mut bytes = std::fs::read(&i.source_path).unwrap();
    bytes[5000] ^= 1;
    put(&b.library, &format!("{FOLDER}/.{id}-{}.athimport", i.id), &bytes);
    assert_eq!(resume(&b, id), ImportRunStatus::Done);
    assert_complete(&b, id, "damaged while verified");
}

// ---- the card, the library, the room ----

fn interrupted(b: &Bench, id: i64, says: &str) {
    let run = stored(b, id);
    assert_eq!(run.status, ImportRunStatus::Interrupted);
    let error = run.error.unwrap();
    assert!(error.contains(says), "{error}");
    assert_eq!(run.finished_at, None);
    assert!(library(b).keys().all(|rel| !rel.ends_with(".athimport")));
}

fn count(b: &Bench, id: i64, status: ImportCopyStatus) -> usize {
    b.items(id).values().filter(|i| i.copy_status == status).count()
}

#[test]
fn a_card_that_is_pulled_interrupts_and_a_resume_finishes() {
    let b = Bench::new();
    load(&b);
    let id = b.scan();
    let (card, away) = (b.card.clone(), b.base().join("card in a drawer"));
    let away_too = away.clone();
    let hook = at(Point::BetweenFiles, 3, move |_| std::fs::rename(&card, &away_too));
    assert_eq!(copy(&b, id), ImportRunStatus::Interrupted);
    drop(hook);
    interrupted(&b, id, "The source folder");
    assert_eq!((count(&b, id, ImportCopyStatus::Placed), count(&b, id, ImportCopyStatus::Pending)), (2, 3));
    let kept = library(&b);
    assert_eq!(kept.len(), 2);

    // Not back yet: refused, and nothing changes.
    let refused = run::resume(&b.db.conn(), id, false);
    assert!(matches!(refused, Err(ApiError::Invalid(m)) if m.contains("is not there")));
    // An empty folder where the card was mounted is not the card.
    std::fs::create_dir(&b.card).unwrap();
    assert_eq!(resume(&b, id), ImportRunStatus::Interrupted);
    interrupted(&b, id, "none of this import's files");
    assert_eq!(count(&b, id, ImportCopyStatus::Failed), 0);
    std::fs::remove_dir(&b.card).unwrap();

    std::fs::rename(&away, &b.card).unwrap();
    assert_eq!(resume(&b, id), ImportRunStatus::Done);
    assert_complete(&b, id, "card back");
}

/// The error a reader gives when its card is gone, in the middle of a file and with the folder still listed.
#[test]
fn a_drive_error_in_the_middle_of_a_file_interrupts() {
    let not_ready = || io::Error::from_raw_os_error(if cfg!(windows) { 21 } else { 19 });
    for (point, says) in [(Point::SourceRead, "The source folder"), (Point::TempWrite, "The library folder")] {
        let b = Bench::new();
        load(&b);
        let id = b.scan();
        let hook = at(point, 20, move |_| Err(not_ready()));
        assert_eq!(copy(&b, id), ImportRunStatus::Interrupted);
        drop(hook);
        interrupted(&b, id, says);
        assert_eq!(count(&b, id, ImportCopyStatus::Placed), 1);
        assert_eq!(resume(&b, id), ImportRunStatus::Done);
        assert_complete(&b, id, says);
    }
}

#[test]
fn a_full_library_drive_interrupts_and_a_resume_finishes() {
    let b = Bench::new();
    load(&b);
    let id = b.scan();
    let hook = at(Point::TempWrite, 20, |_| Err(io::ErrorKind::StorageFull.into()));
    assert_eq!(copy(&b, id), ImportRunStatus::Interrupted);
    drop(hook);
    interrupted(&b, id, "drive is full");
    assert_eq!(count(&b, id, ImportCopyStatus::Placed), 1);
    assert_eq!(resume(&b, id), ImportRunStatus::Done);
    assert_complete(&b, id, "room again");
}

#[test]
fn a_library_that_vanishes_is_not_built_again() {
    let b = Bench::new();
    load(&b);
    let id = b.scan();
    let (root, away) = (b.library.clone(), b.base().join("library elsewhere"));
    let away_too = away.clone();
    let hook = at(Point::BetweenFiles, 3, move |_| std::fs::rename(&root, &away_too));
    assert_eq!(copy(&b, id), ImportRunStatus::Interrupted);
    drop(hook);
    assert!(!b.library.exists(), "a new library grew where the drive was");
    let run = stored(&b, id);
    assert!(run.error.unwrap().contains("The library folder"));
    assert_eq!(count(&b, id, ImportCopyStatus::Placed), 2);

    // The empty folder an unmounted drive leaves behind is not filled either.
    std::fs::create_dir(&b.library).unwrap();
    assert_eq!(resume(&b, id), ImportRunStatus::Interrupted);
    interrupted(&b, id, "it is empty");
    assert_eq!(library(&b).len(), 0);
    assert_eq!(std::fs::read_dir(&b.library).unwrap().count(), 0);
    std::fs::remove_dir(&b.library).unwrap();

    std::fs::rename(&away, &b.library).unwrap();
    assert_eq!(resume(&b, id), ImportRunStatus::Done);
    assert_complete(&b, id, "library back");
}

#[test]
fn one_bad_file_does_not_stop_the_rest_and_can_be_tried_again() {
    let b = Bench::new();
    load(&b);
    let id = b.scan();
    let hook = fault::install(|p, path| {
        if p == Point::SourceRead && path.ends_with("L_002.fits") {
            return Err(io::Error::other("a bad sector"));
        }
        Ok(())
    });
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    drop(hook);
    let i = &b.items(id)["a/L_002.fits"];
    assert_eq!(i.copy_status, ImportCopyStatus::Failed);
    assert!(i.error.as_deref().unwrap().contains("a bad sector"));
    assert_eq!(library(&b).len(), 4);
    let summary = stored(&b, id).summary.unwrap();
    assert_eq!((summary.copied, summary.failed, summary.all_verified), (4, 1, false));

    assert!(matches!(run::resume(&b.db.conn(), id, false), Err(ApiError::Conflict(_))));
    run::resume(&b.db.conn(), id, true).unwrap();
    assert_eq!(go_on(&b, id), ImportRunStatus::Done);
    assert_complete(&b, id, "tried again");
}

#[test]
fn a_run_in_which_nothing_could_be_copied_has_failed() {
    let b = Bench::new();
    put(&b.card, "L_1.fits", &frame("M31", 1));
    let id = b.scan();
    let _hook = at(Point::SourceRead, 1, |_| Err(io::Error::other("a bad sector")));
    assert_eq!(copy(&b, id), ImportRunStatus::Failed);
    assert!(library(&b).is_empty());
}

/// Files placed before the stop and gone since are copied again; the others are not touched.
#[test]
fn a_resume_looks_for_the_files_it_placed() {
    let b = Bench::new();
    load(&b);
    let id = b.scan();
    let hook = at(Point::BetweenFiles, 4, |_| Err(io::ErrorKind::NotConnected.into()));
    assert_eq!(copy(&b, id), ImportRunStatus::Interrupted);
    drop(hook);
    std::fs::remove_file(b.library.join(FOLDER).join("L_001.fits")).unwrap();
    assert_eq!(resume(&b, id), ImportRunStatus::Done);
    assert_complete(&b, id, "one was deleted");
}

// ---- damage ----

pub(super) fn flip_a_byte(path: &Path) -> io::Result<()> {
    use std::io::{Seek, Write};
    let byte = std::fs::read(path)?[300_000];
    let mut file = std::fs::OpenOptions::new().write(true).open(path)?;
    file.seek(io::SeekFrom::Start(300_000))?;
    file.write_all(&[byte ^ 0x10])?;
    file.sync_all()
}

#[test]
fn a_copy_damaged_once_is_made_again() {
    let b = Bench::new();
    load(&b);
    let id = b.scan();
    let _hook = at(Point::Flushed, 2, flip_a_byte);
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    assert_complete(&b, id, "damaged once");
}

#[test]
fn a_copy_damaged_twice_is_not_published() {
    let b = Bench::new();
    load(&b);
    let id = b.scan();
    let mut hits = 0;
    let _hook = fault::install(move |p, path| {
        hits += usize::from(p == Point::Flushed);
        if p == Point::Flushed && (hits == 2 || hits == 3) { flip_a_byte(path) } else { Ok(()) }
    });
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    let items = b.items(id);
    let bad: Vec<&ImportItem> = items.values().filter(|i| i.copy_status == ImportCopyStatus::Failed).collect();
    assert_eq!(bad.len(), 1);
    assert!(bad[0].error.as_deref().unwrap().contains("differed from the original twice"));
    let files = library(&b);
    assert_eq!(files.len(), 4, "{:?}", files.keys());
    assert!(!files.contains_key(dest(bad[0])));
}

// ---- names ----

/// Names that were free at the review and are taken when the copy gets there.
#[test]
fn a_name_taken_during_the_run_is_stepped_around_or_adopted() {
    let b = Bench::new();
    load(&b);
    let id = b.scan();
    let (one, two) = (b.library.join(FOLDER).join("L_001.fits"), b.library.join(FOLDER).join("L_002.fits"));
    let (theirs, same) = (frame("M31", 77), frame("M31", 2));
    let (one_too, theirs_too) = (one.clone(), theirs.clone());
    let _hook = fault::install(move |p, path| {
        if p == Point::HardLink && path == one_too {
            // The same size, other bytes, between the proof and the name.
            std::fs::write(&one_too, &theirs_too)?;
        }
        if p == Point::HardLink && path == two {
            std::fs::write(&two, &same)?;
        }
        Ok(())
    });
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    assert!(std::fs::read(&one).unwrap() == theirs, "a file that was there was replaced");
    let i = b.items(id);
    // `_2` belongs to `b/l_001.FITS` by the plan.
    assert_eq!(dest(&i["b/l_001.FITS"]), format!("{FOLDER}/l_001_2.FITS"));
    assert_eq!(dest(&i["a/L_001.fits"]), format!("{FOLDER}/L_001_3.fits"));
    assert!(std::fs::read(b.library.join(FOLDER).join("L_001_3.fits")).unwrap() == frame("M31", 1));
    assert_eq!(dest(&i["a/L_002.fits"]), format!("{FOLDER}/L_002.fits"));
    let summary = stored(&b, id).summary.unwrap();
    assert_eq!((summary.copied, summary.adopted), (5, 1));
    assert_eq!(library(&b).len(), 6);
}

/// The same without hard links, where the name is taken by a rename.
#[test]
fn a_rename_does_not_replace_a_name_taken_during_the_run() {
    let b = Bench::new();
    put(&b.card, "L_001.fits", &frame("M31", 1));
    let id = b.scan();
    let theirs = frame("M31", 77);
    let theirs_too = theirs.clone();
    let _hook = fault::install(move |p, path| {
        if p != Point::HardLink {
            return Ok(());
        }
        if path.ends_with("L_001.fits") && !path.exists() {
            std::fs::write(path, &theirs_too)?;
        }
        Err(io::ErrorKind::Unsupported.into())
    });
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    let files = library(&b);
    assert!(files[&format!("{FOLDER}/L_001.fits")] == theirs, "a file that was there was replaced");
    assert!(files[&format!("{FOLDER}/L_001_2.fits")] == frame("M31", 1));
}

#[test]
fn files_the_library_has_are_adopted_or_left_alone() {
    let b = Bench::new();
    load(&b);
    let folder = b.library.join(FOLDER);
    // Another spelling of the same name with the same bytes, and the same name with other bytes of the same size.
    put(&b.library, &format!("{FOLDER}/l_002.FITS"), &frame("M31", 2));
    put(&b.library, &format!("{FOLDER}/L_001.fits"), &frame("M31", 55));
    let id = b.scan();
    let before = snapshot(&b.library);
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    let now = snapshot(&b.library);
    for path in [folder.join("l_002.FITS"), folder.join("L_001.fits")] {
        assert!(before[&path] == now[&path], "{}", path.display());
    }
    let i = b.items(id);
    assert_eq!(dest(&i["a/L_002.fits"]), format!("{FOLDER}/l_002.FITS"));
    assert_eq!(dest(&i["a/L_001.fits"]), format!("{FOLDER}/L_001_2.fits"));
    assert_eq!(dest(&i["b/l_001.FITS"]), format!("{FOLDER}/l_001_3.FITS"));
    assert_eq!(library(&b).len(), 6);
    let summary = stored(&b, id).summary.unwrap();
    assert_eq!((summary.copied, summary.adopted, summary.all_verified), (5, 1, true));
}

/// The plan compares three samples of a file; the copy compares all of it.
#[test]
fn a_file_that_differs_only_between_the_samples_is_not_adopted() {
    let b = Bench::new();
    let mut original = frame("M31", 1);
    original.resize(5 * 1024 * 1024, 7);
    let mut other = original.clone();
    other[1024 * 1024] ^= 1;
    put(&b.card, "L_001.fits", &original);
    put(&b.library, &format!("{FOLDER}/L_001.fits"), &other);
    let id = b.scan();
    assert_eq!(dest(&b.items(id)["L_001.fits"]), format!("{FOLDER}/L_001.fits"), "the plan takes them for one");
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    let files = library(&b);
    assert!(files[&format!("{FOLDER}/L_001.fits")] == other);
    assert!(files[&format!("{FOLDER}/L_001_2.fits")] == original);
}

/// A second name of the source file is no copy of it: the card and "its copy" would be lost together.
#[test]
fn the_source_file_under_a_second_name_is_not_adopted() {
    let b = Bench::new();
    let source = put(&b.card, "L_001.fits", &frame("M31", 1));
    let linked = b.library.join(FOLDER).join("L_001.fits");
    std::fs::create_dir_all(linked.parent().unwrap()).unwrap();
    std::fs::hard_link(&source, &linked).unwrap();
    let id = b.scan();
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    assert_eq!(dest(&b.items(id)["L_001.fits"]), format!("{FOLDER}/L_001_2.fits"));
    assert!(std::fs::read(b.library.join(FOLDER).join("L_001_2.fits")).unwrap() == frame("M31", 1));
}

/// A link inside the library must not lead a copy, or a new folder, into the source.
#[test]
fn a_library_folder_that_is_a_link_into_the_source_is_refused() {
    let b = Bench::new();
    put(&b.card, "x/L_001.fits", &frame("M31", 1));
    let link = b.library.join("Lights");
    #[cfg(unix)]
    std::os::unix::fs::symlink(b.card.join("x"), &link).unwrap();
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(b.card.join("x"))
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(made.success());
    }
    let id = b.scan();
    assert_eq!(copy(&b, id), ImportRunStatus::Failed);
    let error = b.items(id)["x/L_001.fits"].error.clone().unwrap();
    assert!(error.contains("leads into the source"), "{error}");
    b.assert_card_untouched();
    std::fs::remove_dir(&link).or_else(|_| std::fs::remove_file(&link)).unwrap();
}

// ---- a source that moves ----

/// Change the second file of the card while it is copied; the item must fail and the rest be there.
fn changed_during(act: impl Fn(&Path) -> io::Result<()> + 'static, says: &str) {
    let b = Bench::new();
    load(&b);
    let id = b.scan();
    let victim = b.card.join("a").join("L_002.fits");
    let done = Cell::new(false);
    let mut reads = 0;
    let _hook = fault::install(move |p, path| {
        reads += usize::from(p == Point::SourceRead && path == victim);
        if reads == 4 && !done.replace(true) { act(&victim) } else { Ok(()) }
    });
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    let i = &b.items(id)["a/L_002.fits"];
    assert_eq!(i.copy_status, ImportCopyStatus::Failed);
    let error = i.error.as_deref().unwrap();
    assert!(error.contains(says), "{error}");
    let files = library(&b);
    assert!(files.len() == 4 && !files.contains_key(dest(i)), "{:?}", files.keys());
    b.card_was_changed(&["a/L_002.fits"]);
}

#[test]
fn a_file_that_grows_during_its_copy_fails() {
    use std::io::Write;
    changed_during(
        |path| std::fs::OpenOptions::new().append(true).open(path)?.write_all(&[1; 2880]),
        "changed during the copy",
    );
}

#[test]
fn a_file_rewritten_at_its_size_during_its_copy_fails() {
    changed_during(|path| std::fs::write(path, frame("M31", 99)), "changed during the copy");
}

/// Windows may keep a file's old time for as long as its writer has it open.
#[cfg(windows)]
#[test]
fn a_file_another_program_is_writing_fails() {
    use std::io::Write;
    let writer: Rc<RefCell<Option<std::fs::File>>> = Default::default();
    let held = writer.clone();
    changed_during(
        move |path| {
            let mut file = std::fs::OpenOptions::new().write(true).open(path)?;
            file.write_all(b"SIMPLE  =")?;
            *held.borrow_mut() = Some(file);
            Ok(())
        },
        "Another program is writing",
    );
}

#[test]
fn a_file_changed_after_the_review_fails() {
    let b = Bench::new();
    load(&b);
    let id = b.scan();
    b.change_card(|card| {
        std::fs::write(card.join("a").join("L_001.fits"), frame("M31", 50)).unwrap();
        std::fs::remove_file(card.join("a").join("L_002.fits")).unwrap();
    });
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    let i = b.items(id);
    assert!(i["a/L_001.fits"].error.as_deref().unwrap().contains("changed since the review"));
    assert_eq!(i["a/L_002.fits"].copy_status, ImportCopyStatus::Failed);
    assert_eq!(library(&b).len(), 3);
}

#[test]
fn a_read_only_card_is_copied_and_its_copies_are_ordinary_files() {
    fn protect(root: &Path, on: bool) {
        for entry in walkdir::WalkDir::new(root).contents_first(on) {
            let entry = entry.unwrap();
            let mut p = std::fs::metadata(entry.path()).unwrap().permissions();
            #[cfg(unix)]
            std::os::unix::fs::PermissionsExt::set_mode(&mut p, match (on, entry.file_type().is_dir()) {
                (true, true) => 0o555,
                (true, false) => 0o444,
                (false, _) => 0o755,
            });
            #[cfg(not(unix))]
            #[allow(clippy::permissions_set_readonly_false)]
            p.set_readonly(on);
            std::fs::set_permissions(entry.path(), p).unwrap();
        }
    }
    let b = Bench::new();
    load(&b);
    protect(&b.card, true);
    let id = b.scan();
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    assert_complete(&b, id, "read-only");
    assert!(snapshot(&b.library).values().all(|seen| !seen.read_only));
    b.change_card(|card| protect(card, false));
}

// ---- room ----

/// Pretend the drive has this much free.
pub(super) fn with_free<T>(free: Option<i64>, act: impl FnOnce() -> T) -> T {
    plan::tests::FREE.with(|f| f.set(Some(free)));
    let out = act();
    plan::tests::FREE.with(|f| f.set(None));
    out
}

#[test]
fn a_run_that_does_not_fit_is_refused_with_the_numbers() {
    let b = Bench::new();
    load(&b);
    let id = b.scan();
    let conn = b.db.conn();
    let bytes: i64 = b.items(id).values().map(|i| i.size).sum();
    let needed = bytes + 64 * 1024 * 1024;
    let refused = with_free(Some(needed - 1), || run::start(&conn, id));
    let Err(ApiError::Invalid(said)) = refused else { panic!("{refused:?}") };
    assert!(said.contains("the library needs 66.5 MB and has 66.5 MB"), "{said}");
    let refused = with_free(Some(1024 * 1024), || run::start(&conn, id));
    assert!(matches!(refused, Err(ApiError::Invalid(m)) if m.contains("has 1.0 MB")));
    assert_eq!(stored(&b, id).status, ImportRunStatus::Ready);
    assert!(library(&b).is_empty() && std::fs::read_dir(&b.library).unwrap().next().is_none());

    // Exactly the margin is enough, and an unknown free space does not stop anyone.
    with_free(Some(needed), || run::start(&conn, id)).unwrap();
    conn.execute("UPDATE import_runs SET status = 'ready'", []).unwrap();
    with_free(None, || run::start(&conn, id)).unwrap();
    assert_eq!(with_free(None, || go_on(&b, id)), ImportRunStatus::Done);
    assert_complete(&b, id, "unknown room");
}

#[test]
fn a_run_with_a_blocker_does_not_start() {
    let b = Bench::new();
    load(&b);
    let id = b.scan();
    std::fs::remove_dir(&b.library).unwrap();
    let refused = run::start(&b.db.conn(), id);
    assert!(matches!(refused, Err(ApiError::Invalid(m)) if m.contains("library folder")));
    assert!(!b.library.exists());
    assert_eq!(stored(&b, id).status, ImportRunStatus::Ready);
}

// ---- cancel ----

#[test]
fn a_cancel_stops_inside_a_file_and_keeps_what_was_placed() {
    let b = Bench::new();
    load(&b);
    let foreign = put(&b.library, &format!("{FOLDER}/.99999-1.athimport"), b"not yours");
    let id = b.scan();
    let conn = b.db.conn();
    let worker = active::claim_run(b.db.path(), id).unwrap();
    run::start(&conn, id).unwrap();
    let path = b.db.path().to_path_buf();
    let _hook = at(Point::TempWrite, 18, move |_| {
        assert!(active::cancel(&path, id));
        Ok(())
    });
    assert_eq!(run::run(&conn, id, worker.cancel_flag(), &mut |_| {}).unwrap(), ImportRunStatus::Cancelled);
    assert_eq!(std::fs::read(&foreign).unwrap(), b"not yours");
    std::fs::remove_file(foreign).unwrap();
    let files = library(&b);
    assert_eq!(files.len(), 1, "{:?}", files.keys());
    let items = b.items(id);
    let (copied, not): (Vec<_>, Vec<_>) = items.values().partition(|i| i.copy_status == ImportCopyStatus::Placed);
    assert_eq!(copied.len(), 1);
    assert!(files.contains_key(dest(copied[0])));
    assert!(not.iter().all(|i| i.copy_status == ImportCopyStatus::Pending && i.full_hash.is_none()));
    let run = stored(&b, id);
    let summary = run.summary.unwrap();
    assert_eq!((run.status, summary.copied, summary.all_verified), (ImportRunStatus::Cancelled, 1, false));
    assert_eq!((run.counts.copied, run.counts.selected), (1, 5));
    assert!(matches!(run::resume(&conn, id, false), Err(ApiError::Conflict(_))));
}

/// A run nobody works on is cancelled too: what it left goes, a proven file gets its name.
#[test]
fn an_interrupted_run_can_be_given_up() {
    let b = Bench::new();
    load(&b);
    let id = b.scan();
    let conn = b.db.conn();
    assert!(matches!(run::abandon(&conn, id), Err(ApiError::Conflict(_))));
    let hook = at(Point::BetweenFiles, 3, |_| Err(io::ErrorKind::NotConnected.into()));
    assert_eq!(copy(&b, id), ImportRunStatus::Interrupted);
    drop(hook);
    // As a kill would leave it: one file half copied, one proven.
    let items = b.items(id);
    let mut left = items.values().filter(|i| i.copy_status == ImportCopyStatus::Pending);
    let (half, proven) = (left.next().unwrap(), left.next().unwrap());
    let temp = |i: &ImportItem| below(&b.library, dest(i)).parent().unwrap().join(format!(".{id}-{}.athimport", i.id));
    for i in [half, proven] {
        std::fs::create_dir_all(temp(i).parent().unwrap()).unwrap();
    }
    std::fs::write(temp(half), b"SIMPLE").unwrap();
    std::fs::copy(&proven.source_path, temp(proven)).unwrap();
    db::set_unproven(&conn, half.id, ImportCopyStatus::Copying).unwrap();
    let hash = crate::package::xxh3_full_file(Path::new(&proven.source_path)).unwrap();
    db::set_verified(&conn, proven.id, &hash, None, dest(proven)).unwrap();

    run::abandon(&conn, id).unwrap();
    assert_eq!(run::run(&conn, id, &AtomicBool::new(true), &mut |_| {}).unwrap(), ImportRunStatus::Cancelled);
    let files = library(&b);
    assert_eq!(files.len(), 3, "{:?}", files.keys());
    assert!(files.contains_key(dest(proven)));
    assert_eq!(count(&b, id, ImportCopyStatus::Placed), 3);
    assert_eq!(count(&b, id, ImportCopyStatus::Pending), 2);
}

// ---- long and odd names ----

#[test]
fn long_paths_and_names_at_the_limit() {
    let b = Bench::new();
    let deep = |root: &Path| (0..6).fold(root.to_path_buf(), |at, n| at.join(format!("{n} {}", "d".repeat(48))));
    let longest = |start: &str| format!("{start}{}.fits", "n".repeat(250 - start.len()));
    let unicode = format!("{}.fits", "é".repeat(125));
    assert_eq!((longest("x").len(), unicode.len()), (255, 255));
    let card = deep(&b.card);
    assert!(card.as_os_str().len() > 300);
    // Two of one longest name in two folders: the second has to give up characters for its number.
    let names = [longest("x"), unicode, "M31  Ha (1) & [2] #3 'ü' 星雲.fits".to_string()];
    for (n, name) in names.iter().enumerate() {
        put(&card, name, &frame("M31", n as u32));
    }
    put(&b.card, &names[0], &frame("M31", 40));
    let library = deep(&b.library);
    std::fs::create_dir_all(&library).unwrap();
    let conn = b.db.conn();
    for no_links in [false, true] {
        let _hook = fault::install(move |p, _| {
            if no_links && p == Point::HardLink { Err(io::ErrorKind::Unsupported.into()) } else { Ok(()) }
        });
        let id = b.scan();
        let library = library.join(if no_links { "renamed" } else { "linked" });
        std::fs::create_dir(&library).unwrap();
        let options = ImportOptions { library_path: Some(library.to_string_lossy().into_owned()), ..b.options() };
        plan::set_options(&conn, id, &options).unwrap();
        let ids: Vec<i64> = b.items(id).values().map(|i| i.id).collect();
        plan::edit_items(&conn, id, plan::EditTarget::Items(&ids), &tick(true)).unwrap();
        assert_eq!(copy(&b, id), ImportRunStatus::Done);
        let items: HashMap<String, ImportItem> = b.items(id);
        assert_eq!(items.len(), 4);
        for (rel, i) in &items {
            assert_eq!(i.copy_status, ImportCopyStatus::Placed, "{rel}: {:?}", i.error);
            let copy: PathBuf = below(&library, dest(i));
            assert!(copy.as_os_str().len() > 260);
            assert!(std::fs::read(&copy).unwrap() == std::fs::read(&i.source_path).unwrap(), "{rel}");
        }
        assert_eq!(snapshot(&library).values().filter(|s| s.bytes.is_some()).count(), 4);
    }
}

/// The watch itself: a trace on the card is seen, whatever it is.
#[test]
fn the_guard_sees_every_kind_of_change() {
    let (_tmp, base) = crate::test_support::canonical_tempdir();
    let file = put(&base, "a/x.fits", b"one");
    let before = snapshot(&base);
    assert!(differing(&before, &snapshot(&base)).is_empty());
    let time = std::fs::metadata(&file).unwrap().modified().unwrap();
    let set_time = |t| std::fs::OpenOptions::new().write(true).open(&file).unwrap().set_modified(t).unwrap();
    // Other bytes under the old size and time.
    std::fs::write(&file, b"two").unwrap();
    set_time(time);
    assert_eq!(differing(&before, &snapshot(&base)), [file.clone()]);
    std::fs::write(&file, b"one").unwrap();
    set_time(time + std::time::Duration::from_secs(2));
    assert_eq!(differing(&before, &snapshot(&base)), [file.clone()]);
    set_time(time);
    assert!(differing(&before, &snapshot(&base)).is_empty());
    let mut p = std::fs::metadata(&file).unwrap().permissions();
    p.set_readonly(true);
    std::fs::set_permissions(&file, p.clone()).unwrap();
    assert_eq!(differing(&before, &snapshot(&base)), [file.clone()]);
    #[allow(clippy::permissions_set_readonly_false)]
    p.set_readonly(false);
    std::fs::set_permissions(&file, p).unwrap();
    put(&base, "a/.1-1.athimport", b"");
    assert!(!differing(&before, &snapshot(&base)).is_empty());
}

#[test]
fn a_worker_that_panics_leaves_a_run_that_can_be_resumed() {
    let b = Bench::new();
    load(&b);
    let id = b.scan();
    let hook = at(Point::Flushed, 2, |_| panic!("a bug"));
    let path = b.db.path().to_path_buf();
    let broke = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let worker = active::claim_run(&path, id).unwrap();
        let conn = b.db.conn();
        run::start(&conn, id).unwrap();
        run::run(&conn, id, worker.cancel_flag(), &mut |_| {})
    }));
    assert!(broke.is_err());
    drop(hook);
    let running = active::running(b.db.path());
    assert!(running.is_empty());
    assert_eq!(db::get_run(&b.db.conn(), id, &running).unwrap().unwrap().status, ImportRunStatus::Interrupted);
    assert_eq!(resume(&b, id), ImportRunStatus::Done);
    assert_complete(&b, id, "after a panic");
}
