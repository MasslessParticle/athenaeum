// AUTO-GENERATED from Rust by athenaeum-core/src/ts_export.rs — do not edit.
// Regenerate: TS_RS_WRITE=1 cargo test -p athenaeum-core --test ts_contract

import type { FileFormat, ImageType } from './models';

export type ImportRunStatus = "scanning" | "ready" | "copying" | "cataloging" | "following_up" | "done" | "cancelled" | "failed" | "interrupted";

export type ImportCopyStatus = "pending" | "copying" | "verified" | "placed" | "cataloged" | "failed";

export type ImportSecondStatus = "pending" | "placed" | "failed";

export type ImportKnown = "new" | "in_catalog" | "rejected" | "imported_before" | "duplicate_in_source" | "app_output";

export type ImportReviewReason = "no_type" | "type_conflict" | "no_target" | "no_date" | "unreadable" | "possible_duplicate";

export type ImportSection = "review" | "new" | "known";

export type ImportScanStep = "listing" | "reading" | "comparing";

export type ImportPlace = "library" | "second";

export type ImportMissingCalibration = "flat" | "dark";

export type ImportTemplates = { light: string, flat: string, darkFlat: string, dark: string, bias: string, master: string, };

export type ImportFollowUp = { group: boolean, matchCalibration: boolean, analyze: boolean, };

export type ImportOptions = { libraryPath: string | null, secondCopyPath: string | null, 
/**
 * IANA name; `null` = the computer's zone.
 */
timeZone: string | null, templates: ImportTemplates, followUp: ImportFollowUp, };

export type ImportSourceError = { path: string, error: string, };

export type ImportCounts = { found: number, selected: number, known: number, needsReview: number, copied: number, failed: number, 
/**
 * Ticked files whose library copy a run that goes on still makes. Neither failed ones nor those a cancel left.
 */
toCopy: number, secondCopied: number, secondFailed: number, 
/**
 * Files in the library whose second copy is still to be made; 0 without a folder for them.
 */
secondToCopy: number, 
/**
 * Files in the library that are still to be cataloged and followed up. 0 = nothing but second copies is left.
 */
toCatalog: number, };

export type ImportUncalibratedLights = { frameSetId: number, name: string, filter: string | null, lights: number, missing: Array<ImportMissingCalibration>, };

export type ImportSummary = { copied: number, 
/**
 * The same bytes were already at the destination; nothing was written.
 */
adopted: number, skippedKnown: number, skippedUnticked: number, skippedReview: number, failed: number, 
/**
 * Size of the copied files, adopted ones included.
 */
bytes: number, secondCopied: number, secondFailed: number, 
/**
 * Every selected file was copied and checked, the second copy included.
 */
allVerified: boolean, lightsWithoutCalibration: Array<ImportUncalibratedLights>, followUpErrors: Array<string>, };

export type ImportRun = { id: number, sourcePath: string, libraryPath: string | null, secondCopyPath: string | null, options: ImportOptions, status: ImportRunStatus, error: string | null, summary: ImportSummary | null, 
/**
 * Files that are not FITS/XISF, counted by lower-case extension.
 */
otherFiles: { [key in string]: number }, sourceErrors: Array<ImportSourceError>, createdAt: string, startedAt: string | null, finishedAt: string | null, 
/**
 * `null` when the computer's zone cannot be read; frames without `DATE-LOC` then need a zone.
 */
computerTimeZone: string | null, counts: ImportCounts, 
/**
 * The user ticked, unticked or corrected frames of this plan, and reading a folder would drop that. Only a `ready`
 * run can say so.
 */
edited: boolean, };

export type ImportItem = { id: number, sourcePath: string, relPath: string, fileName: string, size: number, 
/**
 * RFC 3339, compared as text before the copy.
 */
modifiedAt: string, format: FileFormat, imageType: ImageType | null, object: string | null, filter: string | null, instrume: string | null, telescop: string | null, exptime: number | null, gain: number | null, offset: number | null, binning: string | null, ccdTemp: number | null, setTemp: number | null, dateObs: string | null, 
/**
 * Wall clock where the frame was taken (`DATE-LOC`).
 */
dateLoc: string | null, night: string | null, editType: ImageType | null, editObject: string | null, editFilter: string | null, editInstrume: string | null, suggestedType: ImageType | null, 
/**
 * The reasons still open after the corrections.
 */
reviewReasons: Array<ImportReviewReason>, reviewed: boolean, known: ImportKnown, knownFileId: number | null, selected: boolean, destRel: string | null, copyStatus: ImportCopyStatus, secondStatus: ImportSecondStatus | null, fileId: number | null, error: string | null, secondError: string | null, };

export type ImportGroup = { 
/**
 * Opaque; valid until the next edit of its frames.
 */
id: string, section: ImportSection, night: string | null, 
/**
 * Lights only: a target in a calibration frame's header means nothing.
 */
target: string | null, frameType: ImageType | null, filter: string | null, count: number, selectedCount: number, 
/**
 * Frames a tick can reach; a group is fully ticked when `selected_count` is this.
 */
tickableCount: number, 
/**
 * Every `known` of its frames, each once, in the order `ImportKnown` lists them.
 */
knownKinds: Array<ImportKnown>, totalExposure: number, totalBytes: number, };

export type ImportFolder = { 
/**
 * Relative to the library, `/` separators.
 */
path: string, count: number, bytes: number, exists: boolean, };

export type ImportSpace = { requiredBytes: number, freeBytes: number | null, 
/**
 * `null` without a second copy.
 */
secondRequiredBytes: number | null, secondFreeBytes: number | null, ok: boolean, };

export type ImportPlanPage = { run: ImportRun, groups: Array<ImportGroup>, folders: Array<ImportFolder>, space: ImportSpace, 
/**
 * Why Import cannot start; empty when it can.
 */
blockers: Array<string>, 
/**
 * Those of `blockers` that are gone when the import makes no second copy.
 */
secondBlockers: Array<string>, items: Array<ImportItem>, itemsTotal: number, };

export type ImportEdit = { selected?: boolean | null, frameType?: ImageType | null, target?: string | null, filter?: string | null, camera?: string | null, };

export type ImportProgressEvent = { runId: number, 
/**
 * One of the active states.
 */
phase: ImportRunStatus, 
/**
 * What a `scanning` run is doing; `null` in the other phases.
 */
step?: ImportScanStep | null, 
/**
 * Which copies are being made; `null` in the other phases.
 */
place?: ImportPlace | null, 
/**
 * Files done, failed ones included.
 */
current: number, 
/**
 * 0 while the source is listed: not known yet.
 */
total: number, bytesDone: number, bytesTotal: number, 
/**
 * Relative to the source.
 */
currentFile: string | null, };

export type ImportCompleteEvent = { runId: number, status: ImportRunStatus, };

export const DEFAULT_IMPORT_TEMPLATES: ImportTemplates = {
  "light": "Lights/{target}/{night}/{filter}",
  "flat": "Flats/{camera}/{night}/{filter}",
  "darkFlat": "Dark flats/{camera}/{night}",
  "dark": "Darks/{camera}/{exposure}_gain{gain}_{temp}",
  "bias": "Bias/{camera}/gain{gain}",
  "master": "Masters/{camera}"
};
