//! What an import does with the frames it cataloged: join and make frame sets, match calibration, analyze. Every part
//! calls the function the app's own button calls. A part that fails is a line in the summary and stops no other; a run
//! that died in here goes through all of it again, and each part finds its own work done.

use super::db::{self, NewFrame};
use super::models::*;
use super::run::Steps;
use crate::calibration::config::{CalibrationTypeConfig, MatchMode};
use crate::db::json_list;
use crate::models::ImageType;
use crate::services::ServiceContext;
use anyhow::Result;
use rusqlite::{params, Connection};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// Follow up the frames of the run that have had none, and say what did not work, in the user's words. `cancel` stops
/// what is left of the follow-up. `cancelled_before`: the run was cancelled in an earlier phase; the quick parts are
/// still done, so that what was copied is in its sets, and the analysis is not.
pub(super) fn follow_up(
    ctx: &ServiceContext,
    run: &ImportRun,
    cancel: &AtomicBool,
    cancelled_before: bool,
    steps: &Steps<'_>,
) -> Result<Vec<String>> {
    let database = crate::api::db(ctx)?;
    let frames = db::new_frames(&database.conn(), run.id)?;
    let options = &run.options.follow_up;
    let mut errors = Vec::new();
    if frames.is_empty() {
        return Ok(errors);
    }
    let stopped = || cancel.load(Ordering::SeqCst);
    // The grouping takes a frame of no known type for a light.
    let lights: Vec<&NewFrame> =
        frames.iter().filter(|f| matches!(f.image_type, None | Some(ImageType::Light))).collect();
    let light_ids: Vec<i64> = lights.iter().map(|f| f.frame_id).collect();
    let place = Path::new(&run.source_path);
    let mut not_done: Vec<&str> = Vec::new();
    let mut not_finished: Vec<&str> = Vec::new();

    if options.group && !lights.is_empty() {
        if stopped() {
            not_done.push("grouping the lights");
        } else {
            steps.tell(0, 0, "Grouping the lights");
            // A set of lights without a date would be made without members, by every run anew.
            let dated: Vec<i64> = lights.iter().filter(|f| f.dated).map(|f| f.frame_id).collect();
            let failures = errors.len();
            group(ctx, &dated, steps, &mut errors)?;
            fault!(Grouped, place)?;
            if errors.len() == failures {
                errors.extend(left_over(&database.conn(), &light_ids)?);
            }
        }
    }

    let sets = sets_of(&database.conn(), &light_ids)?;
    if options.match_calibration {
        let mut to_match = sets.clone();
        match sets_waiting_for(&database.conn(), &frames) {
            Ok(waiting) => to_match.extend(waiting),
            Err(e) => {
                tracing::error!(run_id = run.id, error = %format!("{e:#}"), "import could not find sets without calibration");
                errors.push(format!("Frame sets that were waiting for this calibration could not be looked up: {e:#}"));
            }
        }
        for (at, (set_id, name)) in to_match.iter().enumerate() {
            if stopped() {
                if at > 0 { &mut not_finished } else { &mut not_done }.push("matching calibration");
                break;
            }
            steps.tell(at as i64, to_match.len() as i64, &format!("Matching calibration: {name}"));
            if let Err(e) =
                crate::api::calibration::find_calibration_for_frame_set(ctx, *set_id, None, None, None, None)
            {
                tracing::error!(run_id = run.id, set_id, error = %e, "import calibration matching failed");
                errors.push(format!("Calibration could not be matched for {name}: {e}"));
            }
            fault!(SetMatched, place)?;
        }
    }

    if options.analyze && !sets.is_empty() {
        if cancelled_before {
            not_done.push("analyzing the lights");
        } else {
            match analyze(ctx, &sets, cancel, steps, place, &mut errors)? {
                Analyzed::ToTheEnd => {}
                Analyzed::InPart => not_finished.push("analyzing the lights"),
                Analyzed::Nothing => not_done.push("analyzing the lights"),
            }
        }
    }
    for (what, parts) in [("Not finished", not_finished), ("Not done", not_done)] {
        if !parts.is_empty() {
            tracing::info!(run_id = run.id, what, parts = %parts.join(", "), "import follow-up cancelled");
            errors.push(format!("{what} because the import was cancelled: {}.", parts.join(", ")));
        }
    }
    Ok(errors)
}

/// Lights the grouping had to leave out, which the app lists on its Excluded Frames page.
fn left_over(conn: &Connection, lights: &[i64]) -> Result<Option<String>> {
    let loose: i64 = conn.query_row(
        "SELECT COUNT(*) FROM json_each(?1) WHERE value NOT IN (SELECT frame_id FROM session_members)",
        [json_list(lights)],
        |r| r.get(0),
    )?;
    Ok(match loose {
        0 => None,
        1 => Some("1 light is in no frame set: it has no usable coordinates or no date.".into()),
        n => Some(format!("{n} lights are in no frame set: they have no usable coordinates or no date.")),
    })
}

/// Id and name of the sets holding `frames`, but for the archived ones, which are parked.
fn sets_of(conn: &Connection, frames: &[i64]) -> Result<BTreeMap<i64, String>> {
    named(conn, &crate::db::calibration_links::frame_set_ids_for_frames(conn, frames)?)
}

fn named(conn: &Connection, sets: &[i64]) -> Result<BTreeMap<i64, String>> {
    Ok(conn
        .prepare(
            "SELECT id, COALESCE(name, 'Frame set ' || id) FROM frames_set
             WHERE is_archived = 0 AND id IN (SELECT value FROM json_each(?1))",
        )?
        .query_map([json_list(sets)], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

/// The sets that lack exactly what this import brought: a light without a flat when it brought flats, without a dark
/// when it brought darks, and a set whose raw flats (or darks, where the settings want bias under them) have nothing of
/// their own yet when it brought that. Of the same camera, where the matching settings insist on it. A set declared
/// calibrated elsewhere waits for nothing.
fn sets_waiting_for(conn: &Connection, frames: &[NewFrame]) -> Result<BTreeMap<i64, String>> {
    use ImageType::*;
    let cameras = |kinds: &[ImageType]| -> Option<Vec<&str>> {
        let of_kind = || frames.iter().filter(|f| f.image_type.as_ref().is_some_and(|t| kinds.contains(t)));
        of_kind().next()?;
        Some(of_kind().filter_map(|f| f.instrume.as_deref()).collect())
    };
    let any_camera =
        |rules: &Option<CalibrationTypeConfig>| rules.as_ref().is_some_and(|r| r.instrume.mode != MatchMode::Exact);
    let config = crate::calibration::configurable_matcher::load_config(conn);
    let lights = format!(
        "SELECT DISTINCT n.frames_set_id FROM frames f
         JOIN session_members sm ON sm.frame_id = f.id
         JOIN sessions s ON s.id = sm.session_id
         JOIN imaging_nights n ON n.id = s.imaging_night_id
         JOIN frames_set fs ON fs.id = n.frames_set_id
         LEFT JOIN calibration_set_to_frames l
           ON l.source_type = 'frame' AND l.source_id = f.id AND l.calibration_type = ?1
         LEFT JOIN calibration_set cs ON cs.id = l.calibration_set_id
         WHERE f.imagetyp = 'Light' AND fs.is_archived = 0 AND fs.calibrated_externally = 0 AND {}
           AND (?2 OR f.instrume IN (SELECT value FROM json_each(?3)))",
        crate::db::FRAME_NOT_IN_BLACK_HOLE_SQL
    );
    let mut found: Vec<i64> = Vec::new();
    let mut ask = |condition: &str, link: &str, any: bool, cameras: Vec<&str>| -> Result<()> {
        let mut stmt = conn.prepare(&format!("{lights} AND {condition}"))?;
        let ids = stmt.query_map(params![link, any, json_list(&cameras)], |r| r.get::<_, i64>(0))?;
        for id in ids {
            found.push(id?);
        }
        Ok(())
    };
    const NO_LINK: &str = "l.id IS NULL";
    const RAW_SET_WITHOUT_ITS_OWN: &str = "l.id IS NOT NULL AND cs.is_master_library = 0
         AND NOT EXISTS (SELECT 1 FROM calibration_set_to_frames sub
                         WHERE sub.source_type = 'calibration_set' AND sub.source_id = cs.id)";
    if let Some(cameras) = cameras(&[Flat, MasterFlat]) {
        ask(NO_LINK, "Flat", any_camera(&config.lights.flat), cameras)?;
    }
    if let Some(cameras) = cameras(&[Dark, MasterDark]) {
        ask(NO_LINK, "Dark", any_camera(&config.lights.dark), cameras)?;
    }
    if let Some(cameras) = cameras(&[Dark, MasterDark, DarkFlat, MasterDarkFlat, Bias, MasterBias]) {
        let any = [&config.flats.dark, &config.flats.darkflat, &config.flats.bias].into_iter().any(any_camera);
        ask(RAW_SET_WITHOUT_ITS_OWN, "Flat", any, cameras)?;
    }
    if config.get_behavioral_options("darks").is_some_and(|o| o.use_bias_for_dark_optimization) {
        if let Some(cameras) = cameras(&[Bias, MasterBias]) {
            ask(RAW_SET_WITHOUT_ITS_OWN, "Dark", any_camera(&config.darks.bias), cameras)?;
        }
    }
    named(conn, &found)
}

/// The lights join the sets that already cover them, in the order and by the rules of the folder monitor's pass; what is
/// left over forms sets of its own. Lights that were loose before the import stay loose.
#[cfg(all(feature = "render", feature = "solver"))]
fn group(ctx: &ServiceContext, lights: &[i64], steps: &Steps<'_>, errors: &mut Vec<String>) -> Result<()> {
    use crate::api::frame_sets::{auto_generate_frame_sets_among, auto_merge_new_frames_for_set};
    use crate::events::NullEmitter;

    let database = crate::api::db(ctx)?;
    let (threshold_deg, sets) = {
        let conn = database.conn();
        (ctx.settings.get_grouping_threshold_deg(&conn)?, crate::db::get_frames_sets_by_project(&conn, 1)?)
    };
    let mine: std::collections::HashSet<i64> = lights.iter().copied().collect();
    let sets = sets.into_iter().map(|(set, _)| set);
    for set in sets.filter(|s| !s.is_archived && s.objctra.is_some() && s.objctdec.is_some()) {
        let Some(set_id) = set.id else { continue };
        let name = set.name.unwrap_or_else(|| format!("Frame set {set_id}"));
        let candidates = {
            let conn = database.conn();
            crate::auto_merge::find_candidates_for_set(&conn, set_id, threshold_deg)
        };
        let ids: Vec<i64> = match candidates {
            Ok(found) => found.into_iter().map(|c| c.frame_id).filter(|id| mine.contains(id)).collect(),
            // Nothing says that this import has lights for it; if it has, they form a set of their own.
            Err(e) => {
                tracing::warn!(set_id, error = %format!("{e:#}"), "frame set cannot be compared with import lights");
                continue;
            }
        };
        // A merge of nothing would still leave a row in the set's merge log.
        if ids.is_empty() {
            continue;
        }
        if let Err(e) = auto_merge_new_frames_for_set(ctx, set_id, &ids, "button", &NullEmitter) {
            tracing::error!(set_id, error = %e, "import lights could not join a frame set");
            errors.push(format!("New lights could not be added to {name}: {e}"));
        }
    }
    fault!(Joined, Path::new(""))?;

    if let Err(e) = auto_generate_frame_sets_among(ctx, None, None, Some(lights), steps.emitter()) {
        tracing::error!(error = %format!("{e:#}"), "import lights could not be grouped");
        errors.push(format!("The lights could not be grouped into frame sets: {e:#}"));
    }
    Ok(())
}

#[cfg(not(all(feature = "render", feature = "solver")))]
fn group(_: &ServiceContext, _: &[i64], _: &Steps<'_>, errors: &mut Vec<String>) -> Result<()> {
    tracing::warn!("import cannot group lights in this build");
    errors.push("The lights were not grouped into frame sets: this version of Athenaeum cannot do that.".into());
    Ok(())
}

/// How far the analysis came before a cancel. What it finished is kept.
enum Analyzed {
    ToTheEnd,
    #[cfg_attr(not(feature = "render"), allow(dead_code))]
    InPart,
    #[cfg_attr(not(feature = "render"), allow(dead_code))]
    Nothing,
}

/// One set after the other through the app's own analysis, which waits its turn in the compute queue. Lights that have a
/// current analysis are skipped by it.
#[cfg(feature = "render")]
fn analyze(
    ctx: &ServiceContext,
    sets: &BTreeMap<i64, String>,
    cancel: &AtomicBool,
    steps: &Steps<'_>,
    place: &Path,
    errors: &mut Vec<String>,
) -> Result<Analyzed> {
    use crate::api::analysis::{analyze_frame_set, cancel_analysis};
    use crate::api::ApiError;
    use std::sync::mpsc::{channel, RecvTimeoutError};

    let mut analyzed = 0;
    let cancelled = |analyzed: usize| Ok(if analyzed > 0 { Analyzed::InPart } else { Analyzed::Nothing });
    for (&set_id, name) in sets {
        if cancel.load(Ordering::SeqCst) {
            return cancelled(analyzed);
        }
        steps.tell(0, 0, &format!("Analyzing {name}"));
        let relay = steps.relay("analysis-progress", "analysis-complete", &format!("Analyzing {name}: "));
        let result = std::thread::scope(|scope| {
            // The analysis has a cancel flag of its own, also while it waits in the queue and tells nothing.
            let (_done, ended) = channel::<()>();
            scope.spawn(move || {
                while ended.recv_timeout(std::time::Duration::from_millis(100)) == Err(RecvTimeoutError::Timeout) {
                    if cancel.load(Ordering::SeqCst) {
                        if let Err(e) = cancel_analysis(ctx, set_id) {
                            tracing::debug!(set_id, error = %e, "analysis to cancel is not running");
                        }
                    }
                }
            });
            analyze_frame_set(ctx, set_id, None, ctx.image_pool.current_num_threads(), &relay)
        });
        match result {
            Ok(r) => {
                analyzed += r.analyzed;
                if r.failed > 0 {
                    let first = r.errors.first().map(|e| by_name(e)).unwrap_or_default();
                    errors.push(format!("{} of {name} could not be analyzed. {first}", lights_text(r.failed)));
                }
                if r.cancelled && cancel.load(Ordering::SeqCst) {
                    return cancelled(analyzed);
                }
                if r.cancelled {
                    errors.push(format!("The analysis of {name} was cancelled."));
                }
            }
            Err(ApiError::Conflict(_)) => {
                tracing::warn!(set_id, "import analysis skipped: the set is being analyzed");
                errors.push(format!("{name} was already being analyzed. Analyze it again to include the new lights."));
            }
            Err(e) => {
                tracing::error!(set_id, error = %e, "import analysis failed");
                errors.push(format!("{name} could not be analyzed: {e}"));
            }
        }
        fault!(SetAnalyzed, place)?;
    }
    Ok(Analyzed::ToTheEnd)
}

/// An error line of the analysis, `path: path: reason`, with the file's name in place of its path. A file that ends
/// before its pixels do is said in plain words; the analysis has logged the technical text.
#[cfg(feature = "render")]
fn by_name(line: &str) -> String {
    let Some((path, mut reason)) = line.split_once(": ") else { return line.to_string() };
    while let Some(rest) = reason.strip_prefix(path).and_then(|r| r.strip_prefix(": ")) {
        reason = rest;
    }
    if reason.ends_with("failed to fill whole buffer") {
        reason = "the file is incomplete or damaged";
    }
    format!("{}: {reason}", path.rsplit(['/', '\\']).next().unwrap_or(path))
}

#[cfg(feature = "render")]
fn lights_text(n: usize) -> String {
    if n == 1 { "1 light".into() } else { format!("{n} lights") }
}

#[cfg(not(feature = "render"))]
fn analyze(
    _: &ServiceContext,
    _: &BTreeMap<i64, String>,
    _: &AtomicBool,
    _: &Steps<'_>,
    _: &Path,
    errors: &mut Vec<String>,
) -> Result<Analyzed> {
    tracing::warn!("import cannot analyze lights in this build");
    errors.push("The lights were not analyzed: this version of Athenaeum cannot do that.".into());
    Ok(Analyzed::ToTheEnd)
}
