import { vi } from 'vitest';
import { api } from '../api';
import { canBeTicked } from '../components/import/importFormat';
import { DEFAULT_IMPORT_TEMPLATES } from '../types/import';
import type {
  ImportCounts, ImportKnown,
  ImportEdit, ImportGroup, ImportItem, ImportOptions, ImportPlanPage, ImportRun, ImportRunStatus, ImportSection,
} from '../types/import';
import { routeInvoke } from './apiMock';

/** A small import backend for tests of the page: it plans, pages and edits like the real one, and events are sent by hand. */
export function makeItem(id: number, over: Partial<ImportItem> = {}): ImportItem {
  const fileName = over.fileName ?? `frame_${String(id).padStart(4, '0')}.fit`;
  return {
    id, fileName, sourcePath: `E:\\Night\\Light\\${fileName}`, relPath: `Light/${fileName}`, size: 50 * 1024 * 1024,
    modifiedAt: '2026-11-14T03:00:00Z', format: 'FITS', imageType: 'Light', object: 'M 31', filter: 'Ha',
    instrume: 'ASI2600MM', telescop: null, exptime: 300, gain: 100, offset: 50, binning: '1x1', ccdTemp: -10, setTemp: -10,
    dateObs: '2026-11-14T03:00:00Z', dateLoc: null, night: '2026-11-13', editType: null, editObject: null, editFilter: null,
    editInstrume: null, suggestedType: null, reviewReasons: [], reviewed: false, known: 'new', knownFileId: null,
    selected: true, destRel: `Lights/M 31/2026-11-13/Ha/${fileName}`, copyStatus: 'pending', secondStatus: null,
    fileId: null, error: null, secondError: null, ...over,
  };
}

export const makeOptions = (over: Partial<ImportOptions> = {}): ImportOptions => ({
  libraryPath: 'D:\\Library', secondCopyPath: null, timeZone: 'UTC', templates: { ...DEFAULT_IMPORT_TEMPLATES },
  followUp: { group: true, matchCalibration: true, analyze: true }, ...over,
});

export function makeRun(id: number, status: ImportRunStatus, over: Partial<ImportRun> = {}): ImportRun {
  return {
    id, sourcePath: 'E:\\Night', libraryPath: 'D:\\Library', secondCopyPath: null, options: makeOptions(), status,
    error: null, summary: null, otherFiles: {}, sourceErrors: [], createdAt: '2026-11-15T08:00:00Z',
    startedAt: status === 'scanning' || status === 'ready' ? null : '2026-11-15T08:05:00Z', finishedAt: null,
    computerTimeZone: 'UTC', counts: makeCounts(), edited: false, ...over,
  };
}

/** Counts that add up: what is ticked and neither copied nor failed is still to be copied, unless a test says otherwise. */
export function makeCounts(over: Partial<ImportCounts> = {}): ImportCounts {
  const { selected = 0, copied = 0, failed = 0 } = over;
  return {
    found: selected, selected, known: 0, needsReview: 0, copied, failed, toCopy: Math.max(0, selected - copied - failed),
    secondCopied: 0, secondFailed: 0, secondToCopy: 0, toCatalog: 0, ...over,
  };
}

const sectionOf = (i: ImportItem): ImportSection => (i.known !== 'new' ? 'known' : i.reviewReasons.length > 0 && !i.reviewed ? 'review' : 'new');
const KINDS: ImportKnown[] = ['new', 'in_catalog', 'rejected', 'imported_before', 'duplicate_in_source', 'app_output'];
const ORDER: ImportSection[] = ['review', 'new', 'known'];

export class ImportBackend {
  runs: ImportRun[] = [];
  items: ImportItem[] = [];
  options = makeOptions();
  blockers: string[] = [];
  /** Of the second folder, once one is chosen; told among the blockers too, as the real one does. */
  secondBlockers: string[] = [];
  /** Commands answered another way in one test. */
  routes: Record<string, (args: any) => unknown> = {};
  private listeners = new Map<string, Set<(p: unknown) => void>>();

  install(): void {
    const own: Record<string, (args: any) => unknown> = {
      list_imports: () => structuredClone(this.runs),
      get_import_options: () => structuredClone(this.options),
      get_import_plan: (a) => this.plan(a.runId, a.groupId, a.offset, a.limit, a.failedOnly),
      edit_import_items: (a) => { this.edit(a); this.run(a.runId).edited = true; return this.plan(a.runId); },
      set_import_options: (a) => {
        this.options = a.options;
        if (a.runId === null) return null;
        Object.assign(this.run(a.runId), { options: a.options, libraryPath: a.options.libraryPath, secondCopyPath: a.options.secondCopyPath });
        return this.plan(a.runId);
      },
      get_import_preview: () => new Uint8Array([1, 2, 3]),
    };
    const routed = (cmd: string) => (args: unknown) => {
      const route = this.routes[cmd] ?? own[cmd];
      if (!route) throw new Error(`unexpected ${cmd}`);
      return route(args);
    };
    const names = [...Object.keys(own), 'scan_import_source', 'start_import', 'cancel_import', 'resume_import'];
    routeInvoke(Object.fromEntries(names.map((n) => [n, routed(n)])));
    vi.mocked(api.listen).mockImplementation((async (event: string, handler: (p: unknown) => void) => {
      const set = this.listeners.get(event) ?? new Set();
      this.listeners.set(event, set.add(handler));
      return () => { set.delete(handler); };
    }) as never);
  }

  run(id: number): ImportRun {
    const run = this.runs.find((r) => r.id === id);
    if (!run) throw new Error(`Import ${id} was not found`);
    return run;
  }

  emit(event: string, payload: unknown): void {
    for (const handler of [...(this.listeners.get(event) ?? [])]) handler(payload);
  }

  listening(event: string): number {
    return this.listeners.get(event)?.size ?? 0;
  }

  /** The arguments of every call of a command so far. */
  calls(cmd: string): any[] {
    return vi.mocked(api.invoke).mock.calls.filter((c) => c[0] === cmd).map((c) => c[1]);
  }

  groupId(i: ImportItem): string {
    const type = i.editType ?? i.imageType;
    const target = type === null || type === 'Light' || type === 'MasterLight' ? i.editObject ?? i.object : null;
    const filter = target !== null || type === null || /^(Master)?(Light|Flat)$/.test(type) ? i.editFilter ?? i.filter : null;
    return JSON.stringify([sectionOf(i), i.night, target, type, filter]);
  }

  plan(runId: number, groupId: string | null = null, offset = 0, limit = 0, failedOnly = false): ImportPlanPage {
    const run = this.run(runId);
    const groups = new Map<string, ImportGroup>();
    for (const i of this.items) {
      const id = this.groupId(i);
      const [section, night, target, frameType, filter] = JSON.parse(id);
      const g: ImportGroup = groups.get(id) ?? { id, section, night, target, frameType, filter, count: 0, selectedCount: 0, tickableCount: 0, knownKinds: [], totalExposure: 0, totalBytes: 0 };
      g.count += 1;
      g.selectedCount += i.selected ? 1 : 0;
      g.tickableCount += canBeTicked(i) ? 1 : 0;
      g.knownKinds = KINDS.filter((k) => k === i.known || g.knownKinds.includes(k));
      g.totalExposure += i.exptime ?? 0;
      g.totalBytes += i.size;
      groups.set(id, g);
    }
    const ticked = this.items.filter((i) => i.selected);
    const bytes = ticked.reduce((n, i) => n + i.size, 0);
    run.counts = {
      ...run.counts, found: this.items.length, selected: ticked.length, known: this.items.filter((i) => i.known !== 'new').length,
      needsReview: this.items.filter((i) => sectionOf(i) === 'review').length,
    };
    const second = run.options.secondCopyPath !== null;
    const secondBlockers = second ? this.secondBlockers : [];
    const wanted = this.items.filter((i) => (groupId === null || this.groupId(i) === groupId)
      && (!failedOnly || i.copyStatus === 'failed' || i.secondStatus === 'failed'));
    return structuredClone({
      run,
      groups: [...groups.values()].sort((a, b) => ORDER.indexOf(a.section) - ORDER.indexOf(b.section)),
      folders: ticked.length ? [{ path: 'Lights/M 31/2026-11-13/Ha', count: ticked.length, bytes, exists: false }] : [],
      space: { requiredBytes: bytes, freeBytes: 1e12, secondRequiredBytes: second ? bytes : null, secondFreeBytes: second ? 1e12 : null, ok: true },
      blockers: [...this.blockers, ...secondBlockers],
      secondBlockers,
      items: wanted.slice(offset, offset + limit),
      itemsTotal: wanted.length,
    });
  }

  private edit({ groupId, itemIds, edit }: { groupId?: string; itemIds?: number[]; edit: ImportEdit }): void {
    const chosen = this.items.filter((i) => (groupId !== undefined ? this.groupId(i) === groupId : itemIds?.includes(i.id)));
    if (chosen.length === 0) throw new Error('These frames are no longer in this group; the plan has changed');
    for (const i of chosen) {
      const wasWaiting = i.reviewReasons.length > 0;
      if (edit.frameType !== undefined) {
        i.editType = edit.frameType;
        i.reviewReasons = i.reviewReasons.filter((r) => r !== 'type_conflict' && r !== 'no_type');
        // A frame that turns out to be a light is then asked for its target.
        if (edit.frameType === 'Light' && !(i.editObject ?? i.object) && !i.reviewReasons.includes('no_target')) i.reviewReasons.push('no_target');
      }
      if (edit.target !== undefined) {
        i.editObject = edit.target;
        i.reviewReasons = i.reviewReasons.filter((r) => r !== 'no_target');
      }
      if (edit.filter !== undefined) i.editFilter = edit.filter;
      if (edit.camera !== undefined) i.editInstrume = edit.camera;
      if (wasWaiting && i.reviewReasons.length === 0) i.selected = true;
      if (typeof edit.selected === 'boolean' && canBeTicked(i)) { i.selected = edit.selected; i.reviewed ||= edit.selected; }
    }
  }
}

/** A promise settled by the test, for answers that come late or out of order. */
export function deferred<T>() {
  let resolve!: (v: T) => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<T>((ok, no) => { resolve = ok; reject = no; });
  return { promise, resolve, reject };
}
