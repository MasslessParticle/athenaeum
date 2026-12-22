//! The second copies: broken in every place they can break, with the library complete all the while. What a lost, full or
//! foreign drive leaves is finished by a resume, without the card.

use super::copy_tests::{
    assert_complete, assert_no_half_file, at, copy, files_of, flip_a_byte, frame, go_on, load, resume, stored, with_free,
    FOLDER, STAGES,
};
use super::fault::{self, Point};
use super::models::*;
use super::test_support::{below, dest, put, snapshot, tick, Bench};
use super::{active, copy as copying, db, plan, run};
use crate::api::ApiError;
use std::cell::{Cell, RefCell};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

fn bench() -> Bench {
    let b = Bench::new().with_second();
    load(&b);
    b
}

/// Whether the engine is at a second copy: it writes there and reads the library.
fn is_second(base: &Path, point: Point, path: &Path) -> bool {
    match point {
        Point::SourceRead | Point::TempWrite | Point::BetweenFiles => path.starts_with(base.join("library")),
        _ => path.starts_with(base.join("second drive")),
    }
}

/// [`at`], counting only the second copies.
fn at_second(b: &Bench, point: Point, nth: usize, mut act: impl FnMut(&Path) -> io::Result<()> + 'static) -> fault::Installed {
    let base = b.base().to_path_buf();
    let mut hits = 0;
    fault::install(move |p, path| {
        if p == point && is_second(&base, p, path) {
            hits += 1;
            if hits == nth {
                return act(path);
            }
        }
        Ok(())
    })
}

fn at_library_done(act: impl FnMut(&Path) -> io::Result<()> + 'static) -> fault::Installed {
    at(Point::LibraryDone, 1, act)
}

fn with(b: &Bench, id: i64, status: ImportSecondStatus) -> usize {
    b.items(id).values().filter(|i| i.second_status == Some(status)).count()
}

/// Both folders hold every ticked file, byte for byte, under the names the items say, and nothing else.
fn assert_both(b: &Bench, id: i64, when: &str) {
    assert_complete(b, id, when);
    let files = files_of(&b.second);
    let items = b.items(id);
    for (rel, i) in &items {
        assert_eq!((i.second_status, &i.second_error), (Some(ImportSecondStatus::Placed), &None), "{when}: {rel}");
        let second = copying::second_rel(i).unwrap();
        assert!(files[second] == std::fs::read(&i.source_path).unwrap(), "{when}: {rel}");
        let time = |p: &Path| std::fs::metadata(p).unwrap().modified().unwrap();
        assert_eq!(time(&below(&b.second, second)), time(Path::new(&i.source_path)), "{when}: {rel}");
    }
    assert_eq!(files.len(), items.len(), "{when}: {:?}", files.keys());
    let run = stored(b, id);
    let (summary, n) = (run.summary.unwrap(), items.len() as i64);
    assert_eq!((summary.second_copied, summary.second_failed, summary.all_verified), (n, 0, true), "{when}");
    assert_eq!((run.counts.to_copy, run.counts.second_copied, run.counts.second_to_copy), (0, n, 0), "{when}");
}

/// The run stopped at its second copies and says so; the library has everything.
fn assert_library_only(b: &Bench, id: i64, says: &str) {
    let run = stored(b, id);
    let error = run.error.unwrap();
    assert_eq!((run.status, run.finished_at), (ImportRunStatus::Interrupted, None), "{error}");
    assert!(error.starts_with("The library is complete; second copies are missing.") && error.contains(says), "{error}");
    let (counts, summary) = (run.counts, run.summary.unwrap());
    assert_eq!((counts.copied, counts.failed, counts.to_copy), (counts.selected, 0, 0));
    assert_eq!(counts.second_copied + counts.second_to_copy, counts.selected);
    assert!(counts.second_to_copy > 0 && !summary.all_verified);
    assert_eq!(files_of(&b.library).len() as i64, counts.selected);
}

/// The catalog and the follow-up are through with the library's files, which these tests do without.
fn cataloged(b: &Bench, id: i64) {
    b.db.conn().execute("UPDATE import_items SET followed_up = 1 WHERE run_id = ?1 AND copy_status = 'placed'", [id]).unwrap();
}

/// Take the card away for the length of `act`.
fn without_card<T>(b: &Bench, act: impl FnOnce() -> T) -> T {
    let drawer = b.base().join("card in a drawer");
    std::fs::rename(&b.card, &drawer).unwrap();
    let out = act();
    std::fs::rename(&drawer, &b.card).unwrap();
    out
}

// ---- the whole way ----

#[test]
fn every_file_goes_to_both_places_the_library_first() {
    let b = bench();
    let id = b.scan();
    let library: Rc<RefCell<Option<_>>> = Rc::default();
    let (seen, root, second) = (library.clone(), b.library.clone(), b.second.clone());
    let hook = at_library_done(move |_| {
        assert!(files_of(&second).is_empty(), "a second copy before the library was complete");
        *seen.borrow_mut() = Some(snapshot(&root));
        Ok(())
    });
    let conn = b.db.conn();
    run::start(&conn, id).unwrap();
    let mut told: Vec<ImportProgressEvent> = Vec::new();
    assert_eq!(run::run(&conn, id, &AtomicBool::new(false), &mut |p| told.push(p)).unwrap(), ImportRunStatus::Done);
    drop(hook);
    assert_both(&b, id, "the whole way");
    assert!(library.take().unwrap() == snapshot(&b.library), "the second copies changed the library");
    let conn = b.db.conn();
    let renamed: i64 =
        conn.query_row("SELECT COUNT(*) FROM import_items WHERE second_rel IS NOT NULL", [], |r| r.get(0)).unwrap();
    assert_eq!(renamed, 0, "the same names as in the library");

    // One count of bytes for both, one of files for each.
    let last = told.last().unwrap();
    let bytes: i64 = b.items(id).values().map(|i| i.size).sum();
    assert_eq!((last.current, last.total, last.bytes_done, last.bytes_total), (5, 5, 2 * bytes, 2 * bytes));
    assert!(told.windows(2).all(|w| w[0].bytes_done <= w[1].bytes_done && w[0].bytes_total == w[1].bytes_total));
    let at = told.iter().position(|p| p.place == Some(ImportPlace::Second)).unwrap();
    assert!(told[..at].iter().all(|p| p.place == Some(ImportPlace::Library)));
    assert!(told[at..].iter().all(|p| p.place == Some(ImportPlace::Second)));
    assert_eq!((told[at].current, told[at].bytes_done), (0, bytes));
}

// ---- a drive that goes ----

/// Pull the drive for good at every point of a second copy. Where Windows does not let its folder go, because a file of
/// it is open, every call from then on fails as on a drive that is gone.
#[test]
fn a_second_drive_pulled_at_any_point_is_finished_by_a_resume_without_the_card() {
    std::thread::scope(|scope| {
        for (point, nth) in STAGES {
            if point == Point::VerifiedStored {
                continue; // a state of the library's copy
            }
            // In the second file.
            let nth = if point == Point::SourceRead { 20 } else { nth };
            scope.spawn(move || {
                let when = format!("pulled at {point:?}");
                let b = bench();
                let id = b.scan();
                let (base, second, away) = (b.base().to_path_buf(), b.second.clone(), b.base().join("unplugged"));
                let (mut hits, mut failing) = (0, false);
                let hook = fault::install(move |p, path| {
                    if !is_second(&base, p, path) {
                        return Ok(());
                    }
                    hits += usize::from(p == point);
                    if p == point && hits == nth && std::fs::rename(&second, base.join("unplugged")).is_err() {
                        failing = true;
                    }
                    let not_ready = if cfg!(windows) { 21 } else { 19 };
                    if failing { Err(io::Error::from_raw_os_error(not_ready)) } else { Ok(()) }
                });
                assert_eq!(copy(&b, id), ImportRunStatus::Interrupted, "{when}");
                drop(hook);
                assert_library_only(&b, id, "The folder for the second copies");
                assert!(!(away.exists() && b.second.exists()), "{when}: a folder grew where the drive was");
                let placed = with(&b, id, ImportSecondStatus::Placed);
                assert!((1..5).contains(&placed), "{when}: {placed}");
                cataloged(&b, id);

                without_card(&b, || {
                    if away.exists() {
                        // Not back yet: refused, and nothing changes.
                        let refused = run::resume(&b.db.conn(), id, false);
                        assert!(matches!(refused, Err(ApiError::Invalid(m)) if m.contains("is not there")), "{when}");
                        assert!(stored(&b, id).error.unwrap().contains("The library is complete"), "{when}");
                        std::fs::rename(&away, &b.second).unwrap();
                    }
                    assert_eq!(resume(&b, id), ImportRunStatus::Done, "{when}");
                });
                assert_both(&b, id, &when);
            });
        }
    });
}

#[test]
fn a_second_drive_pulled_during_the_library_copy_does_not_disturb_it() {
    let b = bench();
    let id = b.scan();
    let (second, away) = (b.second.clone(), b.base().join("unplugged"));
    let away_too = away.clone();
    let hook = at(Point::BetweenFiles, 3, move |_| std::fs::rename(&second, &away_too));
    assert_eq!(copy(&b, id), ImportRunStatus::Interrupted);
    drop(hook);
    assert_library_only(&b, id, "is not available");
    assert!(!b.second.exists(), "a new folder grew where the drive was");
    std::fs::rename(&away, &b.second).unwrap();
    without_card(&b, || assert_eq!(resume(&b, id), ImportRunStatus::Done));
    assert_both(&b, id, "pulled early");
}

/// Files are missing in the library, and the second drive is not there: the library's go on all the same.
#[test]
fn a_missing_second_drive_does_not_keep_the_library_from_going_on() {
    let b = bench();
    let id = b.scan();
    let hook = at(Point::BetweenFiles, 3, |_| Err(io::ErrorKind::NotConnected.into()));
    assert_eq!(copy(&b, id), ImportRunStatus::Interrupted);
    drop(hook);
    assert_eq!(stored(&b, id).counts.to_copy, 3);
    assert!(files_of(&b.second).is_empty(), "the library was not complete");
    std::fs::remove_dir(&b.second).unwrap();
    assert_eq!(resume(&b, id), ImportRunStatus::Interrupted);
    assert_library_only(&b, id, "is not available");
    std::fs::create_dir(&b.second).unwrap();
    assert_eq!(resume(&b, id), ImportRunStatus::Done);
    assert_both(&b, id, "library first, then the rest");
}

/// Another drive under the same letter, before the first second copy and in the middle of them.
#[test]
fn another_drive_in_its_place_is_not_written_to() {
    for early in [true, false] {
        let b = bench();
        let id = b.scan();
        let second = b.second.clone();
        let swap = move |_: &Path| {
            copying::tests::ELSEWHERE.with(|e| *e.borrow_mut() = Some(second.clone()));
            Ok(())
        };
        let hook = if early { at_library_done(swap) } else { at_second(&b, Point::BetweenFiles, 3, swap) };
        assert_eq!(copy(&b, id), ImportRunStatus::Interrupted);
        drop(hook);
        copying::tests::ELSEWHERE.with(|e| *e.borrow_mut() = None);
        assert_library_only(&b, id, "another drive is there now");
        assert_eq!(files_of(&b.second).len(), if early { 0 } else { 2 });
        without_card(&b, || assert_eq!(resume(&b, id), ImportRunStatus::Done));
        assert_both(&b, id, "the right drive again");
    }
}

/// The empty folder an unmounted drive leaves behind is not filled.
#[test]
fn an_emptied_second_folder_is_a_lost_drive() {
    let b = bench();
    let id = b.scan();
    let hook = at_second(&b, Point::BetweenFiles, 3, |_| Err(io::ErrorKind::NotConnected.into()));
    assert_eq!(copy(&b, id), ImportRunStatus::Interrupted);
    drop(hook);
    let away = b.base().join("unplugged");
    std::fs::rename(&b.second, &away).unwrap();
    std::fs::create_dir(&b.second).unwrap();
    assert_eq!(resume(&b, id), ImportRunStatus::Interrupted);
    assert_library_only(&b, id, "it is empty");
    assert_eq!(std::fs::read_dir(&b.second).unwrap().count(), 0);
    std::fs::remove_dir(&b.second).unwrap();
    std::fs::rename(&away, &b.second).unwrap();
    assert_eq!(resume(&b, id), ImportRunStatus::Done);
    assert_both(&b, id, "mounted again");
}

#[test]
fn a_full_second_drive_interrupts_and_a_resume_finishes() {
    let b = bench();
    let id = b.scan();
    let hook = at_second(&b, Point::TempWrite, 20, |_| Err(io::ErrorKind::StorageFull.into()));
    assert_eq!(copy(&b, id), ImportRunStatus::Interrupted);
    drop(hook);
    assert_library_only(&b, id, "The second copy's drive is full");
    assert_eq!(files_of(&b.second).len(), 1, "no half file and no temp file");
    cataloged(&b, id);
    without_card(&b, || {
        let refused = with_free(Some(1024), || run::resume(&b.db.conn(), id, false));
        assert!(matches!(refused, Err(ApiError::Invalid(m)) if m.contains("the second copy needs")));
        assert_eq!(resume(&b, id), ImportRunStatus::Done);
    });
    assert_both(&b, id, "room again");
}

/// Refuse every write below `dir`, for real, or allow them again.
fn protect(dir: &Path, on: bool) {
    #[cfg(windows)]
    {
        let mut icacls = std::process::Command::new("icacls");
        icacls.arg(dir);
        match on {
            true => icacls.args(["/deny", "*S-1-1-0:(OI)(CI)(WD,AD)"]),
            false => icacls.args(["/remove:d", "*S-1-1-0"]),
        };
        assert!(icacls.stdout(std::process::Stdio::null()).status().unwrap().success());
    }
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(if on { 0o555 } else { 0o755 })).unwrap();
}

#[test]
fn a_second_drive_that_refuses_writes_interrupts() {
    let b = bench();
    let id = b.scan();
    protect(&b.second, true);
    let writes_anyway = std::fs::write(b.second.join("probe"), b"x").is_ok();
    if writes_anyway {
        // root on Linux
        protect(&b.second, false);
        return;
    }
    assert_eq!(copy(&b, id), ImportRunStatus::Interrupted);
    protect(&b.second, false);
    assert_library_only(&b, id, "Nothing can be written to");
    assert_eq!(with(&b, id, ImportSecondStatus::Failed), 0);
    assert_eq!(resume(&b, id), ImportRunStatus::Done);
    assert_both(&b, id, "writable again");

    // The switch on a card or a stick.
    let b = bench();
    let id = b.scan();
    let hook = at_second(&b, Point::TempCreated, 2, |_| Err(io::ErrorKind::ReadOnlyFilesystem.into()));
    assert_eq!(copy(&b, id), ImportRunStatus::Interrupted);
    drop(hook);
    assert_library_only(&b, id, "Nothing can be written to");
}

/// The library is no different: without this every file of a night would fail for itself.
#[test]
fn a_library_that_refuses_writes_interrupts() {
    let b = Bench::new();
    load(&b);
    let id = b.scan();
    protect(&b.library, true);
    if std::fs::write(b.library.join("probe"), b"x").is_ok() {
        // root on Linux
        protect(&b.library, false);
        return;
    }
    let status = copy(&b, id);
    protect(&b.library, false);
    assert_eq!(status, ImportRunStatus::Interrupted);
    let run = stored(&b, id);
    assert!(run.error.unwrap().contains("Nothing can be written to"));
    assert_eq!((run.counts.copied, run.counts.failed), (0, 0));
    assert_eq!(resume(&b, id), ImportRunStatus::Done);
    assert_eq!(stored(&b, id).counts.copied, 5);
}

/// One folder or file the drive refuses is that file's failure.
#[test]
fn one_second_copy_that_fails_does_not_stop_the_rest_and_can_be_tried_again() {
    let b = bench();
    let id = b.scan();
    let hook = at_second(&b, Point::TempCreated, 2, |_| Err(io::ErrorKind::PermissionDenied.into()));
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    drop(hook);
    let run = stored(&b, id);
    assert_eq!((run.counts.second_failed, run.counts.second_copied, run.counts.failed), (1, 4, 0));
    let summary = run.summary.unwrap();
    assert_eq!((summary.second_failed, summary.all_verified), (1, false));
    let failed = b.items(id).into_values().find(|i| i.second_status == Some(ImportSecondStatus::Failed)).unwrap();
    assert!(failed.second_error.unwrap().contains("could not be written"));
    assert_eq!(failed.copy_status, ImportCopyStatus::Placed);
    let conn = b.db.conn();
    let (only, n) = db::page_items(&conn, id, None, true, 0, 100).unwrap();
    assert_eq!((only[0].id, n), (failed.id, 1));

    assert!(matches!(run::resume(&conn, id, false), Err(ApiError::Conflict(_))));
    without_card(&b, || {
        run::resume(&conn, id, true).unwrap();
        assert_eq!(go_on(&b, id), ImportRunStatus::Done);
    });
    assert_both(&b, id, "tried again");
    assert!(matches!(run::resume(&conn, id, true), Err(ApiError::Conflict(_))), "nothing is left to do");
}

// ---- killed ----

const KILL_AT: &str = "ATHENAEUM_IMPORT_TEST_KILL_SECOND_AT";
const KILL_BASE: &str = "ATHENAEUM_IMPORT_TEST_SECOND_BASE";
const SURVIVED: i32 = 77;

/// The stages of a second copy, and the two moments between the phases.
fn deaths() -> Vec<(Point, usize)> {
    let mut out: Vec<_> = STAGES.into_iter().filter(|(p, _)| *p != Point::VerifiedStored).collect();
    out.extend([(Point::LibraryDone, 1), (Point::SecondDone, 1)]);
    out
}

/// The process that dies: started by the test below, a test that does nothing otherwise.
#[test]
fn child_that_is_killed_at_a_second_copy() {
    let (Ok(stage), Ok(base)) = (std::env::var(KILL_AT), std::env::var(KILL_BASE)) else { return };
    let (point, mut left) = deaths()[stage.parse::<usize>().unwrap()];
    let base = PathBuf::from(base);
    let b = Bench::of(&base);
    let conn = b.db.conn();
    let (id, status): (i64, String) =
        conn.query_row("SELECT id, status FROM import_runs", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    if status == "ready" {
        run::start(&conn, id).unwrap();
    } else {
        run::resume(&conn, id, false).unwrap();
        left = left.div_ceil(2);
    }
    let _hook = fault::install(move |p, path| {
        if p == point && (point == Point::SecondDone || is_second(&base, p, path)) {
            left -= 1;
            if left == 0 {
                std::process::abort();
            }
        }
        Ok(())
    });
    let _ = run::run(&conn, id, &AtomicBool::new(false), &mut |_| {});
    std::process::exit(SURVIVED);
}

#[test]
fn a_run_killed_at_any_stage_of_a_second_copy_twice_is_finished_by_a_resume() {
    std::thread::scope(|scope| {
        for (stage, (point, _)) in deaths().into_iter().enumerate() {
            scope.spawn(move || {
                let when = format!("killed at {point:?}");
                let b = bench();
                let originals: Vec<Vec<u8>> = snapshot(&b.card).into_values().filter_map(|s| s.bytes).collect();
                let foreign = format!("{FOLDER}/.99999-1.athimport");
                put(&b.second, &foreign, b"not yours");
                let id = b.scan();
                without_card_after_first_death(&b, id, stage, &when, &|files| {
                    let mut files = files_of(files);
                    assert_eq!(files.remove(&foreign).as_deref(), Some(&b"not yours"[..]), "{when}");
                    assert_no_half_file(&originals, &files, &when);
                    let temps = files.keys().filter(|rel| rel.ends_with(".athimport")).count();
                    let without = [Point::Unlinked, Point::BeforePlaced, Point::BetweenFiles, Point::LibraryDone, Point::SecondDone];
                    assert_eq!(temps, usize::from(!without.contains(&point)), "{when}: {:?}", files.keys());
                });
                std::fs::remove_file(below(&b.second, &foreign)).unwrap();
                assert_both(&b, id, &when);
            });
        }
    });
}

fn without_card_after_first_death(b: &Bench, id: i64, stage: usize, when: &str, look: &dyn Fn(&Path)) {
    let die = || {
        let end = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["import::second_tests::child_that_is_killed_at_a_second_copy", "--exact", "--test-threads=1"])
            .env(KILL_AT, stage.to_string())
            .env(KILL_BASE, b.base())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(!end.success() && end.code() != Some(SURVIVED) && end.code() != Some(101), "{when}: {end:?}");
        assert_eq!(stored(b, id).status, ImportRunStatus::Interrupted, "{when}");
        assert_eq!(stored(b, id).counts.to_copy, 0, "{when}: the library was complete");
        look(&b.second);
    };
    die();
    // The library has every file: the card is not needed any more.
    without_card(b, || {
        die();
        assert_eq!(resume(b, id), ImportRunStatus::Done, "{when}");
    });
}

// ---- damage and names ----

#[test]
fn a_damaged_second_copy_is_made_again_and_never_published() {
    let b = bench();
    let id = b.scan();
    let hook = at_second(&b, Point::Flushed, 2, flip_a_byte);
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    drop(hook);
    assert_both(&b, id, "damaged once");

    let b = bench();
    let id = b.scan();
    let base = b.base().to_path_buf();
    let mut hits = 0;
    let _hook = fault::install(move |p, path| {
        let here = p == Point::Flushed && is_second(&base, p, path);
        hits += usize::from(here);
        if here && (hits == 2 || hits == 3) { flip_a_byte(path) } else { Ok(()) }
    });
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    let items = b.items(id);
    let bad = items.values().find(|i| i.second_status == Some(ImportSecondStatus::Failed)).unwrap();
    let why = bad.second_error.as_deref().unwrap();
    assert!(why.contains("differed from the original twice. The second copy's drive"), "{why}");
    let files = files_of(&b.second);
    assert!(files.len() == 4 && !files.contains_key(dest(bad)), "{:?}", files.keys());
}

#[test]
fn files_the_second_folder_has_are_adopted_or_left_alone() {
    let b = bench();
    let theirs = put(&b.second, &format!("{FOLDER}/L_001.fits"), &frame("M31", 55));
    let same = put(&b.second, &format!("{FOLDER}/L_002.fits"), &frame("M31", 2));
    let id = b.scan();
    let before = snapshot(&b.second);
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    let now = snapshot(&b.second);
    assert!(before[&theirs] == now[&theirs] && before[&same] == now[&same]);
    let i = b.items(id);
    // `_2` is another item's by the plan.
    assert_eq!(copying::second_rel(&i["a/L_001.fits"]), Some(&*format!("{FOLDER}/L_001_3.fits")));
    assert_eq!(dest(&i["a/L_001.fits"]), format!("{FOLDER}/L_001.fits"));
    assert_eq!(i["a/L_002.fits"].second_rel, None);
    let files = files_of(&b.second);
    assert!(files[&format!("{FOLDER}/L_001_3.fits")] == frame("M31", 1));
    assert_eq!(files.len(), 6);
    let summary = stored(&b, id).summary.unwrap();
    assert_eq!((summary.second_copied, summary.adopted, summary.all_verified), (5, 0, true));
}

/// A name taken between the proof and the publishing.
#[test]
fn a_name_taken_during_the_second_copy_is_stepped_around() {
    let b = bench();
    let id = b.scan();
    let one = b.second.join(FOLDER).join("L_001.fits");
    let theirs = frame("M31", 77);
    let (one_too, theirs_too) = (one.clone(), theirs.clone());
    let _hook = fault::install(move |p, path| {
        if p == Point::HardLink && path == one_too { std::fs::write(&one_too, &theirs_too) } else { Ok(()) }
    });
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    assert!(std::fs::read(&one).unwrap() == theirs, "a file that was there was replaced");
    assert_eq!(b.items(id)["a/L_001.fits"].second_rel.as_deref(), Some(&*format!("{FOLDER}/L_001_3.fits")));
    assert_eq!(files_of(&b.library).len(), 5);
}

/// The library's file gets another name later; the second copy keeps the one it has.
#[test]
fn a_new_name_in_the_library_does_not_move_the_second_copy() {
    let b = bench();
    let id = b.scan();
    let hook = at(Point::SecondDone, 1, |_| Err(io::Error::other("stop here")));
    run::start(&b.db.conn(), id).unwrap();
    assert!(run::run(&b.db.conn(), id, &AtomicBool::new(false), &mut |_| {}).is_err());
    drop(hook);
    // The user put another file in its place before the run went on.
    let name = format!("{FOLDER}/L_001.fits");
    std::fs::write(below(&b.library, &name), b"something else").unwrap();
    assert_eq!(resume(&b, id), ImportRunStatus::Done);
    let i = &b.items(id)["a/L_001.fits"];
    assert_eq!(dest(i), format!("{FOLDER}/L_001_3.fits"));
    assert_eq!(copying::second_rel(i), Some(&*name));
    assert!(files_of(&b.second)[&name] == frame("M31", 1));
    assert_eq!(files_of(&b.second).len(), 5);
}

/// A link in the second folder must not lead a copy into the library.
#[test]
fn a_second_folder_that_links_into_the_library_is_refused() {
    let b = bench();
    let id = b.scan();
    let link = b.second.join("Lights");
    std::fs::create_dir(b.library.join("Lights")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(b.library.join("Lights"), &link).unwrap();
    #[cfg(windows)]
    {
        let mut mklink = std::process::Command::new("cmd");
        mklink.args(["/C", "mklink", "/J"]).arg(&link).arg(b.library.join("Lights"));
        assert!(mklink.stdout(std::process::Stdio::null()).status().unwrap().success());
    }
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    let i = b.items(id);
    assert!(i["a/L_001.fits"].second_error.as_deref().unwrap().contains("leads into the library"));
    assert_eq!(i["bias/B_1.fits"].second_status, Some(ImportSecondStatus::Placed));
    assert_eq!(files_of(&b.library).len(), 5);
    std::fs::remove_dir(&link).or_else(|_| std::fs::remove_file(&link)).unwrap();
}

// ---- a library that moves ----

/// Changed, moved and deleted in the library before their second copies were made.
fn spoil(library: &Path) -> io::Result<()> {
    let folder = library.join(FOLDER);
    std::fs::write(folder.join("L_001.fits"), frame("M31", 99))?;
    std::fs::rename(folder.join("L_002.fits"), library.join("elsewhere.fits"))?;
    std::fs::remove_file(folder.join("L 003 é.fits"))
}

#[test]
fn a_library_file_that_is_not_the_same_any_more_is_replaced_by_the_original() {
    let b = bench();
    let id = b.scan();
    let library = b.library.clone();
    let _hook = at_library_done(move |_| spoil(&library));
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    assert_eq!(with(&b, id, ImportSecondStatus::Placed), 5);
    let files = files_of(&b.second);
    for i in b.items(id).values() {
        assert!(files[dest(i)] == std::fs::read(&i.source_path).unwrap(), "{}", i.rel_path);
    }
}

#[test]
fn without_library_file_and_original_a_second_copy_fails_with_a_reason() {
    let b = bench();
    let id = b.scan();
    let (library, card, drawer) = (b.library.clone(), b.card.clone(), b.base().join("card in a drawer"));
    let drawer_too = drawer.clone();
    let _hook = at_library_done(move |_| {
        spoil(&library)?;
        std::fs::rename(&card, &drawer_too)
    });
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    std::fs::rename(&drawer, &b.card).unwrap();
    let items = b.items(id);
    let mut failed: Vec<&str> =
        items.values().filter(|i| i.second_status == Some(ImportSecondStatus::Failed)).map(|i| &*i.rel_path).collect();
    failed.sort();
    assert_eq!(failed, ["a/L_001.fits", "a/L_002.fits", "b/L 003 é.fits"]);
    let why = items["a/L_001.fits"].second_error.as_deref().unwrap();
    assert!(why.contains("no longer holds what was imported") && why.contains("nor the original"), "{why}");
    assert_eq!(files_of(&b.second).len(), 2);
}

/// A second copy that is there and right needs nothing to be read from.
#[test]
fn a_second_copy_that_was_published_before_a_kill_is_recognized_without_its_origins() {
    let b = bench();
    let id = b.scan();
    let hook = at_second(&b, Point::BeforePlaced, 1, |_| panic!("stop here"));
    run::start(&b.db.conn(), id).unwrap();
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| go_on(&b, id))).is_err());
    drop(hook);
    let there = files_of(&b.second).into_keys().next().unwrap();
    let item = b.items(id).into_values().find(|i| dest(i) == there).unwrap();
    db::set_cataloged(&b.db.conn(), item.id, 1, None).unwrap();
    std::fs::remove_file(below(&b.library, &there)).unwrap();
    without_card(&b, || assert_eq!(resume(&b, id), ImportRunStatus::Done));
    assert_eq!(with(&b, id, ImportSecondStatus::Placed), 5);
}

#[test]
fn a_second_copy_deleted_since_is_made_again() {
    let b = bench();
    let id = b.scan();
    let hook = at_second(&b, Point::BetweenFiles, 4, |_| Err(io::ErrorKind::NotConnected.into()));
    assert_eq!(copy(&b, id), ImportRunStatus::Interrupted);
    drop(hook);
    let gone = files_of(&b.second).into_keys().next().unwrap();
    std::fs::remove_file(below(&b.second, &gone)).unwrap();
    assert_eq!(resume(&b, id), ImportRunStatus::Done);
    assert_both(&b, id, "one was deleted");
}

// ---- cancel, and later ----

#[test]
fn a_cancel_during_the_second_copies_keeps_the_library_and_they_can_be_made_later() {
    let b = bench();
    let id = b.scan();
    let conn = b.db.conn();
    let worker = active::claim_run(b.db.path(), id).unwrap();
    run::start(&conn, id).unwrap();
    let path = b.db.path().to_path_buf();
    let hook = at_second(&b, Point::TempWrite, 18, move |_| {
        assert!(active::cancel(&path, id));
        Ok(())
    });
    assert_eq!(run::run(&conn, id, worker.cancel_flag(), &mut |_| {}).unwrap(), ImportRunStatus::Cancelled);
    drop((hook, worker));
    let run = stored(&b, id);
    assert_eq!((run.counts.copied, run.counts.second_copied, run.counts.second_to_copy), (5, 1, 4));
    assert_eq!(files_of(&b.second).len(), 1);
    assert!(run.finished_at.is_some());
    assert!(matches!(run::resume(&conn, id, false), Err(ApiError::Conflict(_))), "only when asked for");
    without_card(&b, || {
        run::resume(&conn, id, true).unwrap();
        assert_eq!(go_on(&b, id), ImportRunStatus::Done);
    });
    assert_both(&b, id, "made later");
}

/// A cancelled import never goes on to copy the files it left out, not even for its second copies.
#[test]
fn a_run_cancelled_at_the_library_gets_second_copies_of_what_it_has() {
    let b = bench();
    let id = b.scan();
    let conn = b.db.conn();
    let worker = active::claim_run(b.db.path(), id).unwrap();
    run::start(&conn, id).unwrap();
    let path = b.db.path().to_path_buf();
    let hook = at(Point::BetweenFiles, 3, move |_| {
        assert!(active::cancel(&path, id));
        Ok(())
    });
    assert_eq!(run::run(&conn, id, worker.cancel_flag(), &mut |_| {}).unwrap(), ImportRunStatus::Cancelled);
    drop((hook, worker));
    let counts = stored(&b, id).counts;
    let copied = counts.copied;
    assert_eq!((counts.second_copied, counts.second_to_copy, counts.to_copy), (0, copied, 0));
    assert!((1..5).contains(&copied));

    run::resume(&conn, id, true).unwrap();
    assert_eq!(go_on(&b, id), ImportRunStatus::Cancelled, "it did leave files out");
    let run = stored(&b, id);
    assert_eq!((run.counts.copied, run.counts.second_copied, run.counts.second_to_copy), (copied, copied, 0));
    assert_eq!(files_of(&b.library), files_of(&b.second));
    assert!(!run.summary.unwrap().all_verified);
    assert!(matches!(run::resume(&conn, id, true), Err(ApiError::Conflict(_))));
}

#[test]
fn failed_files_of_both_places_are_tried_again_together() {
    let b = bench();
    let id = b.scan();
    let base = b.base().to_path_buf();
    let seen = Cell::new(0);
    let hook = fault::install(move |p, path| {
        if p == Point::SourceRead && path.starts_with(base.join("card")) && path.ends_with("L_002.fits") {
            return Err(io::Error::other("a bad sector"));
        }
        if p == Point::TempCreated && is_second(&base, p, path) {
            seen.set(seen.get() + 1);
            if seen.get() == 2 {
                return Err(io::Error::other("a bad moment"));
            }
        }
        Ok(())
    });
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    drop(hook);
    let counts = stored(&b, id).counts;
    assert_eq!((counts.copied, counts.failed, counts.second_copied, counts.second_failed, counts.second_to_copy), (4, 1, 3, 1, 0));

    // Without the card the second copy is still made, and the other stays failed.
    let conn = b.db.conn();
    without_card(&b, || {
        run::resume(&conn, id, true).unwrap();
        assert_eq!(go_on(&b, id), ImportRunStatus::Done);
        let counts = stored(&b, id).counts;
        assert_eq!((counts.copied, counts.failed, counts.second_copied, counts.second_failed), (4, 1, 4, 0));
        assert!(b.items(id)["a/L_002.fits"].error.as_deref().unwrap().contains("a bad sector"));
        assert!(matches!(run::resume(&conn, id, true), Err(ApiError::Invalid(m)) if m.contains("source folder")));
    });
    run::resume(&conn, id, true).unwrap();
    assert_eq!(go_on(&b, id), ImportRunStatus::Done);
    assert_both(&b, id, "both tried again");
}

// ---- what stands in the way ----

#[test]
fn a_second_folder_the_app_watches_is_refused_whenever_it_would_be_used() {
    let b = bench();
    let id = b.scan();
    let conn = b.db.conn();
    let watch = |path: &Path| {
        conn.execute("DELETE FROM scan_roots", []).unwrap();
        crate::db::upsert_scan_root(&conn, path.to_str().unwrap(), "normal").unwrap();
    };
    let refused = |answer: Result<(), ApiError>, says: &str| match answer {
        Err(ApiError::Invalid(m)) => assert!(m.contains(says), "{m}"),
        other => panic!("{other:?}"),
    };
    let inner = b.second.join("2025");
    std::fs::create_dir(&inner).unwrap();
    for (root, says) in [(&b.second, "in the catalog twice"), (&inner, "which Athenaeum watches. Choose a folder beside it")] {
        watch(root);
        let page = b.page(id);
        assert_eq!(page.blockers, page.second_blockers, "gone without a second copy");
        assert!(page.blockers.len() == 1 && page.blockers[0].contains(says), "{:?}", page.blockers);
        refused(run::start(&conn, id), says);
    }
    let within = ImportOptions { second_copy_path: Some(inner.to_string_lossy().into_owned()), ..b.options() };
    watch(&b.second);
    plan::set_options(&conn, id, &within).unwrap();
    assert!(b.page(id).blockers[0].contains("in the catalog twice"));
    plan::set_options(&conn, id, &b.options()).unwrap();
    conn.execute("DELETE FROM scan_roots", []).unwrap();
    std::fs::remove_dir(&inner).unwrap();

    // Watched since the start: the library is finished, the second folder is left alone, at the resume too.
    let second = b.second.clone();
    let db = b.db.path().to_path_buf();
    let hook = at_library_done(move |_| {
        let conn = rusqlite::Connection::open(&db).unwrap();
        crate::db::upsert_scan_root(&conn, second.to_str().unwrap(), "normal").unwrap();
        Ok(())
    });
    assert_eq!(copy(&b, id), ImportRunStatus::Interrupted);
    drop(hook);
    assert_library_only(&b, id, "in the catalog twice");
    assert!(files_of(&b.second).is_empty());
    cataloged(&b, id);
    refused(run::resume(&conn, id, false), "in the catalog twice");
    conn.execute("DELETE FROM scan_roots", []).unwrap();
    assert_eq!(resume(&b, id), ImportRunStatus::Done);
    assert_both(&b, id, "not watched any more");
}

#[test]
fn what_only_the_second_copy_lacks_is_told_apart() {
    let b = bench();
    put(&b.card, "left.fits", &frame("M31", 9));
    let id = b.scan();
    b.edit(id, &["left.fits"], tick(false)).unwrap();
    let conn = b.db.conn();
    std::fs::remove_dir(&b.second).unwrap();
    let page = b.page(id);
    assert!(page.second_blockers.len() == 1 && page.second_blockers[0].contains("is not there"));
    assert_eq!(page.blockers, page.second_blockers);
    assert!(run::start(&conn, id).is_err());
    std::fs::create_dir(&b.second).unwrap();

    // Room for one copy and not for two: both folders are on one drive here.
    let needs = b.page(id).space.required_bytes;
    let page = with_free(Some(needs), || b.page(id));
    assert!(page.second_blockers.len() == 1 && page.second_blockers[0].contains("not enough free space"), "{:?}", page.blockers);
    let page = with_free(Some(needs - 1), || b.page(id));
    assert!(page.second_blockers.is_empty() && page.blockers.len() == 1);
    assert_eq!(copy(&b, id), ImportRunStatus::Done);
    let left = &b.items(id)["left.fits"];
    assert_eq!((left.second_status, stored(&b, id).summary.unwrap().second_copied), (None, 5));
}

// ---- the list of imports ----

/// Every run at once says what each says for itself, and quickly.
#[test]
fn five_hundred_imports_are_listed_in_one_pass() {
    let b = Bench::new();
    let conn = b.db.conn();
    conn.execute_batch(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 500)
         INSERT INTO import_runs (id, source_path, library_path, second_copy_path, options, status, created_at)
         SELECT i, 'E:/card ' || i, 'D:/library', 'F:/second', '{}', 'done', '2026-12-12T22:00:00.000Z' FROM n;
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 100000)
         INSERT INTO import_items (run_id, source_path, rel_path, file_name, size, modified_at, format, selected,
             copy_status, second_status, updated_at)
         SELECT 1 + i % 500, 'x' || i, 'x' || i, 'x', 1, '', 'FITS', i % 7 != 0,
             CASE i % 11 WHEN 0 THEN 'failed' WHEN 1 THEN 'pending' WHEN 2 THEN 'placed' ELSE 'cataloged' END,
             CASE i % 13 WHEN 0 THEN 'failed' WHEN 1 THEN 'pending' ELSE 'placed' END, '' FROM n;",
    )
    .unwrap();
    let begun = std::time::Instant::now();
    let runs = db::list_runs(&conn, &Default::default()).unwrap();
    let took = begun.elapsed();
    assert_eq!(runs.iter().map(|r| r.id).collect::<Vec<_>>(), (1..=500).rev().collect::<Vec<_>>());
    for run in runs.iter().step_by(83) {
        let own = db::get_run(&conn, run.id, &Default::default()).unwrap().unwrap();
        assert_eq!(serde_json::to_value(run).unwrap(), serde_json::to_value(own).unwrap());
    }
    let c = &runs[0].counts;
    assert!(c.found == 200 && c.copied > 0 && c.failed > 0 && c.second_failed > 0 && c.second_to_copy > 0, "{c:?}");
    // About 0.1 s in an unoptimized build; a look into the table for every item would be seen here.
    assert!(took.as_secs_f64() < 2.0, "{took:?}");
}
