//! Wire types of the import screen and the row states behind them (`docs/design/2026-12-21-import.md`).

use crate::models::{deserialize_double_option, FileFormat, ImageType};
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// An enum with one spelling for the wire, the database and TypeScript.
macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $text:tt),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ts_rs::TS)]
        pub enum $name {
            $($(#[$vmeta])* #[serde(rename = $text)] $variant,)+
        }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text,)+ }
            }

            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some(Self::$variant),)+ _ => None }
            }
        }

        impl ToSql for $name {
            fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
                Ok(ToSqlOutput::from(self.as_str()))
            }
        }

        impl FromSql for $name {
            fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
                let text = value.as_str()?;
                Self::parse(text).ok_or_else(|| {
                    FromSqlError::Other(format!("unknown {} \"{text}\"", stringify!($name)).into())
                })
            }
        }
    };
}

text_enum! {
    ImportRunStatus {
        Scanning => "scanning",
        Ready => "ready",
        Copying => "copying",
        Cataloging => "cataloging",
        FollowingUp => "following_up",
        Done => "done",
        Cancelled => "cancelled",
        /// Nothing could be done.
        Failed => "failed",
        /// Stopped part-way and resumable.
        Interrupted => "interrupted",
    }
}

impl ImportRunStatus {
    /// A state only a live worker can be in: stored without one, the run was interrupted.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Scanning | Self::Copying | Self::Cataloging | Self::FollowingUp)
    }
}

text_enum! {
    ImportCopyStatus {
        Pending => "pending",
        Copying => "copying",
        /// The temp file is proven, the real name is not taken yet.
        Verified => "verified",
        Placed => "placed",
        Cataloged => "cataloged",
        Failed => "failed",
    }
}

text_enum! {
    ImportSecondStatus {
        Pending => "pending",
        Placed => "placed",
        Failed => "failed",
    }
}

text_enum! {
    /// Whether the app has seen this frame before.
    ImportKnown {
        New => "new",
        InCatalog => "in_catalog",
        /// The catalog row is in the Black Hole.
        Rejected => "rejected",
        /// An earlier import copied these bytes and the catalog row is gone.
        ImportedBefore => "imported_before",
        DuplicateInSource => "duplicate_in_source",
        /// A calibrated or stacking product the scanner never catalogs.
        AppOutput => "app_output",
    }
}

text_enum! {
    ImportReviewReason {
        NoType => "no_type",
        TypeConflict => "type_conflict",
        NoTarget => "no_target",
        NoDate => "no_date",
        Unreadable => "unreadable",
        PossibleDuplicate => "possible_duplicate",
    }
}

text_enum! {
    ImportSection {
        Review => "review",
        New => "new",
        Known => "known",
    }
}

text_enum! {
    /// The parts of reading a source, in their order.
    ImportScanStep {
        Listing => "listing",
        Reading => "reading",
        /// With frames the app has seen before.
        Comparing => "comparing",
    }
}

text_enum! {
    /// Which copies a `copying` run is making: first all of the library's, then the second ones.
    ImportPlace {
        Library => "library",
        Second => "second",
    }
}

text_enum! {
    ImportMissingCalibration {
        Flat => "flat",
        Dark => "dark",
    }
}

/// One folder template per frame type; `master` serves every master form. Tokens: `import::template`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase", default)]
pub struct ImportTemplates {
    pub light: String,
    pub flat: String,
    pub dark_flat: String,
    pub dark: String,
    pub bias: String,
    pub master: String,
}

impl Default for ImportTemplates {
    fn default() -> Self {
        Self {
            light: "Lights/{target}/{night}/{filter}".into(),
            flat: "Flats/{camera}/{night}/{filter}".into(),
            dark_flat: "Dark flats/{camera}/{night}".into(),
            dark: "Darks/{camera}/{exposure}_gain{gain}_{temp}".into(),
            bias: "Bias/{camera}/gain{gain}".into(),
            master: "Masters/{camera}".into(),
        }
    }
}

/// What runs after the copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase", default)]
pub struct ImportFollowUp {
    pub group: bool,
    pub match_calibration: bool,
    pub analyze: bool,
}

impl Default for ImportFollowUp {
    fn default() -> Self {
        Self { group: true, match_calibration: true, analyze: true }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase", default)]
pub struct ImportOptions {
    pub library_path: Option<String>,
    pub second_copy_path: Option<String>,
    /// IANA name; `null` = the computer's zone.
    pub time_zone: Option<String>,
    pub templates: ImportTemplates,
    pub follow_up: ImportFollowUp,
}

/// A file or folder of the source that could not be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportSourceError {
    pub path: String,
    pub error: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportCounts {
    pub found: i64,
    pub selected: i64,
    pub known: i64,
    pub needs_review: i64,
    pub copied: i64,
    pub failed: i64,
    /// Ticked files whose library copy a run that goes on still makes. Neither failed ones nor those a cancel left.
    pub to_copy: i64,
    pub second_copied: i64,
    pub second_failed: i64,
    /// Files in the library whose second copy is still to be made; 0 without a folder for them.
    pub second_to_copy: i64,
    /// Files in the library that are still to be cataloged and followed up. 0 = nothing but second copies is left.
    pub to_catalog: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportUncalibratedLights {
    pub frame_set_id: i64,
    pub name: String,
    pub filter: Option<String>,
    pub lights: i64,
    pub missing: Vec<ImportMissingCalibration>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase", default)]
pub struct ImportSummary {
    pub copied: i64,
    /// The same bytes were already at the destination; nothing was written.
    pub adopted: i64,
    pub skipped_known: i64,
    pub skipped_unticked: i64,
    pub skipped_review: i64,
    pub failed: i64,
    /// Size of the copied files, adopted ones included.
    pub bytes: i64,
    pub second_copied: i64,
    pub second_failed: i64,
    /// Every selected file was copied and checked, the second copy included.
    pub all_verified: bool,
    pub lights_without_calibration: Vec<ImportUncalibratedLights>,
    pub follow_up_errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportRun {
    pub id: i64,
    pub source_path: String,
    pub library_path: Option<String>,
    pub second_copy_path: Option<String>,
    pub options: ImportOptions,
    pub status: ImportRunStatus,
    pub error: Option<String>,
    pub summary: Option<ImportSummary>,
    /// Files that are not FITS/XISF, counted by lower-case extension.
    pub other_files: BTreeMap<String, i64>,
    pub source_errors: Vec<ImportSourceError>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    /// `null` when the computer's zone cannot be read; frames without `DATE-LOC` then need a zone.
    pub computer_time_zone: Option<String>,
    pub counts: ImportCounts,
    /// The user ticked, unticked or corrected frames of this plan, and reading a folder would drop that. Only a `ready`
    /// run can say so.
    pub edited: bool,
}

/// One frame of the source. The `skip` fields are row columns the screen has no use for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportItem {
    pub id: i64,
    pub source_path: String,
    pub rel_path: String,
    pub file_name: String,
    pub size: i64,
    /// RFC 3339, compared as text before the copy.
    pub modified_at: String,
    pub format: FileFormat,
    #[serde(skip)]
    pub header_fingerprint: Option<String>,
    #[serde(skip)]
    pub sample_hash: Option<String>,
    pub image_type: Option<ImageType>,
    pub object: Option<String>,
    pub filter: Option<String>,
    pub instrume: Option<String>,
    pub telescop: Option<String>,
    pub exptime: Option<f64>,
    pub gain: Option<f64>,
    pub offset: Option<f64>,
    pub binning: Option<String>,
    pub ccd_temp: Option<f64>,
    pub set_temp: Option<f64>,
    pub date_obs: Option<DateTime<Utc>>,
    /// Wall clock where the frame was taken (`DATE-LOC`).
    pub date_loc: Option<NaiveDateTime>,
    pub night: Option<NaiveDate>,
    pub edit_type: Option<ImageType>,
    pub edit_object: Option<String>,
    pub edit_filter: Option<String>,
    pub edit_instrume: Option<String>,
    pub suggested_type: Option<ImageType>,
    /// The reasons still open after the corrections.
    pub review_reasons: Vec<ImportReviewReason>,
    pub reviewed: bool,
    pub known: ImportKnown,
    pub known_file_id: Option<i64>,
    pub selected: bool,
    pub dest_rel: Option<String>,
    pub copy_status: ImportCopyStatus,
    /// The run was cancelled before this file was copied: going on with the run leaves it out.
    #[serde(skip)]
    pub given_up: bool,
    /// The catalog and the follow-up of a run that ended are through with it.
    #[serde(skip)]
    pub followed_up: bool,
    #[serde(skip)]
    pub full_hash: Option<String>,
    pub second_status: Option<ImportSecondStatus>,
    /// Where the second copy is below its folder; `None` = where the library has the file (`dest_rel`).
    #[serde(skip)]
    pub second_rel: Option<String>,
    pub file_id: Option<i64>,
    pub error: Option<String>,
    pub second_error: Option<String>,
}

impl ImportItem {
    /// The type after correction. A suggestion is never used by itself.
    pub fn effective_type(&self) -> Option<&ImageType> {
        self.edit_type.as_ref().or(self.image_type.as_ref())
    }

    pub fn effective_object(&self) -> Option<&str> {
        self.edit_object.as_deref().or(self.object.as_deref())
    }

    pub fn effective_filter(&self) -> Option<&str> {
        self.edit_filter.as_deref().or(self.filter.as_deref())
    }

    pub fn effective_instrume(&self) -> Option<&str> {
        self.edit_instrume.as_deref().or(self.instrume.as_deref())
    }

    /// Its copy reached its real name in the library.
    pub fn is_copied(&self) -> bool {
        matches!(self.copy_status, ImportCopyStatus::Placed | ImportCopyStatus::Cataloged)
    }

    /// Waiting in "Needs review".
    pub fn needs_review(&self) -> bool {
        self.known == ImportKnown::New && !self.reviewed && !self.review_reasons.is_empty()
    }

    pub fn has_reason(&self, reason: ImportReviewReason) -> bool {
        self.review_reasons.contains(&reason)
    }

    /// Unreadable files and the app's own products are never imported.
    pub fn can_be_ticked(&self) -> bool {
        self.known != ImportKnown::AppOutput && !self.has_reason(ImportReviewReason::Unreadable)
    }
}

/// Frames shown as one line: same section, night, target, type and filter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportGroup {
    /// Opaque; valid until the next edit of its frames.
    pub id: String,
    pub section: ImportSection,
    pub night: Option<NaiveDate>,
    /// Lights only: a target in a calibration frame's header means nothing.
    pub target: Option<String>,
    pub frame_type: Option<ImageType>,
    pub filter: Option<String>,
    pub count: i64,
    pub selected_count: i64,
    /// Frames a tick can reach; a group is fully ticked when `selected_count` is this.
    pub tickable_count: i64,
    /// Every `known` of its frames, each once, in the order `ImportKnown` lists them.
    pub known_kinds: Vec<ImportKnown>,
    pub total_exposure: f64,
    pub total_bytes: i64,
}

/// A folder the ticked frames will be copied into.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportFolder {
    /// Relative to the library, `/` separators.
    pub path: String,
    pub count: i64,
    pub bytes: i64,
    pub exists: bool,
}

/// Required bytes include the margin. A `null` free space is unknown and does not block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportSpace {
    pub required_bytes: i64,
    pub free_bytes: Option<i64>,
    /// `null` without a second copy.
    pub second_required_bytes: Option<i64>,
    pub second_free_bytes: Option<i64>,
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportPlanPage {
    pub run: ImportRun,
    pub groups: Vec<ImportGroup>,
    pub folders: Vec<ImportFolder>,
    pub space: ImportSpace,
    /// Why Import cannot start; empty when it can.
    pub blockers: Vec<String>,
    /// Those of `blockers` that are gone when the import makes no second copy.
    pub second_blockers: Vec<String>,
    pub items: Vec<ImportItem>,
    pub items_total: i64,
}

/// Absent = no change, `null` = drop the correction.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportEdit {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub selected: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_double_option", skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub frame_type: Option<Option<ImageType>>,
    #[serde(default, deserialize_with = "deserialize_double_option", skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub target: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option", skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub filter: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option", skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub camera: Option<Option<String>>,
}

/// `import-progress`, at most about ten a second. Files and bytes count the whole run, what an earlier start of it
/// copied included. While `copying`, the files are those of `place`, and the bytes those of both copies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportProgressEvent {
    pub run_id: i64,
    /// One of the active states.
    pub phase: ImportRunStatus,
    /// What a `scanning` run is doing; `null` in the other phases.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub step: Option<ImportScanStep>,
    /// Which copies are being made; `null` in the other phases.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub place: Option<ImportPlace>,
    /// Files done, failed ones included.
    pub current: i64,
    /// 0 while the source is listed: not known yet.
    pub total: i64,
    pub bytes_done: i64,
    pub bytes_total: i64,
    /// Relative to the source.
    pub current_file: Option<String>,
}

/// `import-complete`: a source read or an import ended, however it ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportCompleteEvent {
    pub run_id: i64,
    pub status: ImportRunStatus,
}
