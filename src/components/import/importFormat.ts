// The words and numbers of the import page.
import type { ImageType } from '../../types/models';
import type { ImportFollowUp, ImportGroup, ImportItem, ImportKnown, ImportTemplates } from '../../types/import';

export const TYPES: ImageType[] = [
  'Light', 'Flat', 'DarkFlat', 'Dark', 'Bias', 'MasterLight', 'MasterFlat', 'MasterDarkFlat', 'MasterDark', 'MasterBias',
];

const ONE: Record<ImageType, string> = {
  Light: 'Light', Flat: 'Flat', DarkFlat: 'Dark flat', Dark: 'Dark', Bias: 'Bias',
  MasterLight: 'Master light', MasterFlat: 'Master flat', MasterDarkFlat: 'Master dark flat',
  MasterDark: 'Master dark', MasterBias: 'Master bias',
};

export const typeName = (t: ImageType | null): string => (t ? ONE[t] : 'No type');

export function typePlural(t: ImageType | null): string {
  if (!t) return 'No type';
  return t === 'Bias' ? 'Bias' : t === 'MasterBias' ? 'Master bias' : `${ONE[t]}s`;
}

/** "a flat", for a sentence. */
export const typeWithArticle = (t: ImageType): string => `a ${ONE[t].toLowerCase()}`;

export const count = (n: number): string => n.toLocaleString('en-US');
export const plural = (n: number, one: string, many = `${one}s`): string => `${count(n)} ${n === 1 ? one : many}`;

/** Binary units like the rest of the app, one decimal from a gigabyte up. */
export function formatSize(bytes: number): string {
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) { value /= 1024; unit += 1; }
  return `${unit >= 3 ? value.toFixed(1) : Math.round(value)} ${units[unit]}`;
}

/** One frame's exposure: `300 s`, `0.5 s`, `32 µs`. */
export function formatExposure(seconds: number | null): string {
  if (seconds === null) return '';
  if (seconds > 0 && seconds < 0.001) return `${Math.round(seconds * 1e6)} µs`;
  return `${Number(seconds.toFixed(3))} s`;
}

/** A group's exposure in all: `3 h 20 min`, `12 min`, `45 s`. Empty when it rounds to nothing (bias). */
export function formatTotalExposure(seconds: number): string {
  if (seconds < 1) return '';
  if (seconds < 60) return `${Math.round(seconds)} s`;
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes} min`;
  return minutes % 60 ? `${Math.floor(minutes / 60)} h ${minutes % 60} min` : `${minutes / 60} h`;
}

export const effectiveType = (i: ImportItem): ImageType | null => i.editType ?? i.imageType;

const isLight = (t: ImageType | null) => t === null || t === 'Light' || t === 'MasterLight';

/** What a group is called: a light by its target, everything else by its type. */
export function groupTitle(g: ImportGroup): { title: string; type: string | null } {
  // In review only a file that cannot be read cannot be ticked.
  if (g.section === 'review' && g.tickableCount === 0) return { title: 'Cannot be read', type: null };
  if (g.frameType === null) return { title: g.target ?? 'No type', type: g.target ? 'No type' : null };
  if (isLight(g.frameType)) return { title: g.target ?? 'No target', type: typePlural(g.frameType) };
  return { title: typePlural(g.frameType), type: null };
}

export const KNOWN_LABEL: Record<ImportKnown, string> = {
  new: 'New',
  in_catalog: 'In the catalog',
  rejected: 'Rejected earlier',
  imported_before: 'Imported before',
  duplicate_in_source: 'Twice in this folder',
  app_output: 'Made by Athenaeum',
};

export const KNOWN_HELP: Record<ImportKnown, string> = {
  new: '',
  in_catalog: 'The same frame is already in the catalog.',
  rejected: 'You moved this frame to the Black Hole earlier.',
  imported_before: 'An earlier import copied this file. It is no longer in the catalog.',
  duplicate_in_source: 'Another file in this folder is the same frame.',
  app_output: 'A calibrated or stacked file Athenaeum made. It cannot be imported.',
};

/** A file name in two parts: what differs between frames is at its end, so the end stays when the start is cut. */
export function splitName(name: string): [string, string] {
  const cut = name.length > 24 ? name.length - 12 : name.length;
  return [name.slice(0, cut), name.slice(cut)];
}

export const canBeTicked = (i: ImportItem): boolean => i.known !== 'app_output' && !i.reviewReasons.includes('unreadable');

/** Why a frame waits in review, one sentence per open reason. */
export function reviewSentences(i: ImportItem): string[] {
  return i.reviewReasons.map((reason) => {
    switch (reason) {
      case 'no_type':
        return i.suggestedType
          ? `The header gives no type; the file or folder name says ${typeName(i.suggestedType)}.`
          : 'Neither the header nor the names say what type of frame this is.';
      case 'type_conflict':
        return `The header says ${typeName(i.imageType)}, the file or folder name says ${typeName(i.suggestedType)}.`;
      case 'no_target':
        return 'The header names no target.';
      case 'no_date':
        return 'The header has no usable date, so the night is unknown.';
      case 'unreadable':
        return `This file cannot be read and will not be imported${i.error ? `: ${i.error}` : '.'}`;
      case 'possible_duplicate':
        return 'It may already be in the catalog, but the catalog’s file cannot be reached to compare.';
    }
  });
}

export type CorrectionField = 'frameType' | 'target' | 'filter' | 'camera';

export interface Correction { field: CorrectionField; label: string; was: string; now: string; confirmed: boolean }

/** The corrections a frame carries. `confirmed`: the user settled a question by keeping the header's value. */
export function corrections(i: ImportItem): Correction[] {
  const text = (field: CorrectionField, label: string, edit: string | null, header: string | null) =>
    edit === null ? [] : [{ field, label, was: header ?? 'nothing', now: edit, confirmed: edit === header }];
  return [
    ...(i.editType === null ? [] : [{
      field: 'frameType' as const, label: 'Type', was: i.imageType ? typeName(i.imageType) : 'nothing', now: typeName(i.editType),
      confirmed: i.editType === i.imageType,
    }]),
    ...text('target', 'Target', i.editObject, i.object),
    ...text('filter', 'Filter', i.editFilter, i.filter),
    ...text('camera', 'Camera', i.editInstrume, i.instrume),
  ];
}

/** When the frame was taken, on the clock of the place: `DATE-LOC` as written, else `DATE-OBS` in the run's zone. */
export function localTime(i: ImportItem, zone: string | null): string | null {
  if (i.dateLoc) return i.dateLoc.replace('T', ' ').slice(0, 19);
  if (!i.dateObs || !zone) return null;
  const at = new Date(i.dateObs);
  if (Number.isNaN(at.getTime())) return null;
  try {
    return at.toLocaleString('sv-SE', { timeZone: zone });
  } catch (err) {
    console.error('[import] time zone not known to this browser:', zone, err);
    return null;
  }
}

/** Every zone name the browser knows, with `current` kept even when it is not one of them. */
export function timeZones(current: string | null): string[] {
  const known = (Intl as unknown as { supportedValuesOf?: (key: string) => string[] }).supportedValuesOf?.('timeZone') ?? [];
  return current && !known.includes(current) ? [current, ...known] : known;
}

// ---- folder templates ----

export const TEMPLATE_FIELDS: { key: keyof ImportTemplates; label: string }[] = [
  { key: 'light', label: 'Lights' },
  { key: 'flat', label: 'Flats' },
  { key: 'darkFlat', label: 'Dark flats' },
  { key: 'dark', label: 'Darks' },
  { key: 'bias', label: 'Bias' },
  { key: 'master', label: 'Masters' },
];

const TYPE_EXAMPLE: Record<keyof ImportTemplates, string> = {
  light: 'Light', flat: 'Flat', darkFlat: 'Dark flat', dark: 'Dark', bias: 'Bias', master: 'Master flat',
};

/** The tokens of `import::template`, with the value the example shows. */
export const TEMPLATE_TOKENS: { token: string; example: string }[] = [
  { token: 'target', example: 'M 31' },
  { token: 'night', example: '2026-11-14' },
  { token: 'filter', example: 'Ha' },
  { token: 'camera', example: 'ZWO ASI2600MM Pro' },
  { token: 'exposure', example: '300s' },
  { token: 'gain', example: '100' },
  { token: 'temp', example: '-10C' },
  { token: 'offset', example: '50' },
  { token: 'binning', example: '1x1' },
  { token: 'telescope', example: 'FSQ-106' },
  { token: 'type', example: 'Light' },
];

export function templateExample(key: keyof ImportTemplates, template: string): string {
  return template.replace(/\{(\w+)\}/g, (whole, token: string) =>
    token === 'type' ? TYPE_EXAMPLE[key] : (TEMPLATE_TOKENS.find((t) => t.token === token)?.example ?? whole));
}

// ---- folders of the plan ----

export interface FolderNode {
  name: string;
  path: string;
  count: number;
  bytes: number;
  /** `null`: the plan does not say, for a folder that only holds folders and none of them is there yet. */
  exists: boolean | null;
  children: FolderNode[];
}

export function folderTree(folders: { path: string; count: number; bytes: number; exists: boolean }[]): FolderNode[] {
  const root: FolderNode = { name: '', path: '', count: 0, bytes: 0, exists: null, children: [] };
  for (const folder of folders) {
    let at = root;
    for (const name of folder.path.split('/')) {
      const path = at.path ? `${at.path}/${name}` : name;
      let next = at.children.find((c) => c.path === path);
      if (!next) {
        next = { name, path, count: 0, bytes: 0, exists: null, children: [] };
        at.children.push(next);
      }
      next.count += folder.count;
      next.bytes += folder.bytes;
      // A folder that exists proves the ones above it.
      if (folder.exists) next.exists = true;
      at = next;
    }
    if (!folder.exists) at.exists = false;
  }
  return root.children;
}

// ---- progress ----

export interface ByteSample { at: number; bytes: number }

const RATE_WINDOW_MS = 60_000;
const RATE_MIN_MS = 5_000;

export function addSample(samples: ByteSample[], next: ByteSample): ByteSample[] {
  return [...samples.filter((s) => next.at - s.at <= RATE_WINDOW_MS && s.bytes <= next.bytes), next];
}

/** Seconds left at the last minute's rate; `null` until there is enough of it to say. */
export function secondsLeft(samples: ByteSample[], total: number): number | null {
  if (samples.length < 2) return null;
  const first = samples[0];
  const last = samples[samples.length - 1];
  const ms = last.at - first.at;
  const bytes = last.bytes - first.bytes;
  if (ms < RATE_MIN_MS || bytes <= 0) return null;
  return Math.max(0, ((total - last.bytes) / bytes) * (ms / 1000));
}

export function timeLeftText(seconds: number): string {
  if (seconds < 60) return 'less than a minute left';
  const minutes = Math.ceil(seconds / 60);
  if (minutes < 60) return `about ${minutes} min left`;
  return `about ${Math.floor(minutes / 60)} h ${minutes % 60} min left`;
}

/** "Grouping, matching calibration and analyzing", from what the user left on. */
export function followUpLabel(f: ImportFollowUp): string {
  const parts = [f.group && 'grouping lights', f.matchCalibration && 'matching calibration', f.analyze && 'analyzing'].filter(Boolean) as string[];
  if (parts.length === 0) return 'Finishing';
  const text = parts.length === 1 ? parts[0] : `${parts.slice(0, -1).join(', ')} and ${parts[parts.length - 1]}`;
  return text.charAt(0).toUpperCase() + text.slice(1);
}

export const errorText = (err: unknown): string => (err instanceof Error ? err.message : String(err));
