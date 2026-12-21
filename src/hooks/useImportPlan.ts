import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { editImportItems, getImportOptions, getImportPlan, setImportOptions, type ImportEditTarget } from '../api/import';
import { errorText } from '../components/import/importFormat';
import type { ImportEdit, ImportOptions, ImportPlanPage, ImportRunStatus } from '../types/import';

export type PlanChange = { kind: 'edit'; target: ImportEditTarget; edit: ImportEdit } | { kind: 'options' };

interface PendingTick { token: number; target: ImportEditTarget; selected: boolean }
interface PendingOptions { token: number; patch: (o: ImportOptions) => ImportOptions }

/**
 * The plan under review: its overview, the edits and the options.
 *
 * Everything that answers with an overview goes through one queue. The backend plans the whole run again for each
 * edit, so two at once could answer in the wrong order; an answer for a run that is no longer shown is dropped.
 */
export function useImportPlan(
  runId: number | null,
  status: ImportRunStatus | null,
  onChange: (before: ImportPlanPage, after: ImportPlanPage, change: PlanChange) => void,
) {
  const [overview, setOverview] = useState<ImportPlanPage | null>(null);
  /** Goes up with every overview, so the pages of frames know when to read again. */
  const [version, setVersion] = useState(0);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [editError, setEditError] = useState<string | null>(null);
  const [ticks, setTicks] = useState<PendingTick[]>([]);
  const [waiting, setWaiting] = useState(0);
  const [savedOptions, setSavedOptions] = useState<ImportOptions | null>(null);
  const [optionPatches, setOptionPatches] = useState<PendingOptions[]>([]);
  const [optionsError, setOptionsError] = useState<string | null>(null);

  const overviewRef = useRef<ImportPlanPage | null>(null);
  const optionsRef = useRef<ImportOptions | null>(null);
  const changeRef = useRef(onChange);
  changeRef.current = onChange;
  const queue = useRef<Promise<void>>(Promise.resolve());
  const generation = useRef(0);
  const token = useRef(0);

  const keepOptions = useCallback((o: ImportOptions) => { optionsRef.current = o; setSavedOptions(o); }, []);

  const apply = useCallback((page: ImportPlanPage, change: PlanChange | null) => {
    const before = overviewRef.current;
    overviewRef.current = page;
    setOverview(page);
    setVersion((v) => v + 1);
    setLoadError(null);
    keepOptions(page.run.options);
    if (before && change) changeRef.current(before, page, change);
  }, [keepOptions]);

  /** Rejects with the command's error; resolves `false` when the page moved on to another run meanwhile. */
  const enqueue = useCallback((job: () => Promise<ImportPlanPage | null>, change: PlanChange | null): Promise<boolean> => {
    const mine = generation.current;
    setWaiting((n) => n + 1);
    const result = queue.current.then(async () => {
      if (mine !== generation.current) return false;
      const page = await job();
      if (mine !== generation.current) return false;
      if (page) apply(page, change);
      return true;
    });
    queue.current = result.then(() => undefined, () => undefined).then(() => setWaiting((n) => n - 1));
    return result;
  }, [apply]);

  const load = useCallback((id: number) => {
    const mine = generation.current;
    enqueue(() => getImportPlan(id), null).catch((err) => {
      console.error('[useImportPlan] get_import_plan failed:', err);
      if (mine === generation.current) setLoadError(errorText(err));
    });
  }, [enqueue]);

  // Another run: what is shown, and what is still on its way, belongs to the old one.
  useEffect(() => {
    generation.current += 1;
    overviewRef.current = null;
    setOverview(null);
    setLoadError(null);
    setEditError(null);
    setTicks([]);
    return () => { generation.current += 1; };
  }, [runId]);

  useEffect(() => {
    if (runId !== null && status === 'ready') load(runId);
  }, [runId, status, load]);

  const loadOptions = useCallback(async () => {
    setOptionsError(null);
    try {
      const saved = await getImportOptions();
      // A run's own options came first: they are the ones on screen.
      if (!overviewRef.current) keepOptions(saved);
    } catch (err) {
      console.error('[useImportPlan] get_import_options failed:', err);
      setOptionsError(errorText(err));
    }
  }, [keepOptions]);
  useEffect(() => { void loadOptions(); }, [loadOptions, runId]);

  /** One edit after the other, each for a group or a list of frames. Stops at the first one the backend refuses. */
  const edit = useCallback(async (targets: ImportEditTarget[], change: ImportEdit): Promise<boolean> => {
    if (runId === null) return false;
    const mine = generation.current;
    setEditError(null);
    const tokens: number[] = [];
    const { selected } = change;
    if (selected === true || selected === false) {
      const pending = targets.map((target) => ({ token: ++token.current, target, selected }));
      tokens.push(...pending.map((p) => p.token));
      setTicks((list) => [...list, ...pending]);
    }
    const settle = (list: number[]) => setTicks((all) => all.filter((t) => !list.includes(t.token)));
    try {
      // Queued together, so an edit asked for later cannot land between two of these.
      const answers = targets.map((target, n) =>
        enqueue(() => editImportItems(runId, target, change), { kind: 'edit', target, edit: change })
          .finally(() => settle(tokens.slice(n, n + 1))));
      const results = await Promise.allSettled(answers);
      const refused = results.find((r) => r.status === 'rejected');
      if (refused) throw refused.reason;
      return results.every((r) => r.status === 'fulfilled' && r.value);
    } catch (err) {
      console.error('[useImportPlan] edit_import_items failed:', err);
      if (mine === generation.current) {
        setEditError(errorText(err));
        load(runId);
      }
      return false;
    }
  }, [runId, enqueue, load]);

  /** Change the options: of the run while it can still be changed, and always of the next import. Rejects when refused. */
  const changeOptions = useCallback(async (patch: (o: ImportOptions) => ImportOptions): Promise<void> => {
    const mine = ++token.current;
    const target = status === 'ready' || status === 'scanning' ? runId : null;
    setOptionPatches((list) => [...list, { token: mine, patch }]);
    setOptionsError(null);
    try {
      await enqueue(async () => {
        const base = optionsRef.current;
        if (!base) throw new Error('The import options are not loaded yet.');
        const next = patch(base);
        const page = await setImportOptions(target, next);
        if (!page) keepOptions(next);
        return page;
      }, { kind: 'options' });
    } catch (err) {
      console.error('[useImportPlan] set_import_options failed:', err);
      throw err;
    } finally {
      setOptionPatches((list) => list.filter((p) => p.token !== mine));
    }
  }, [runId, status, enqueue, keepOptions]);

  const options = useMemo(
    () => (savedOptions ? optionPatches.reduce((o, p) => p.patch(o), savedOptions) : null),
    [savedOptions, optionPatches],
  );

  /** The tick still on its way to the backend, for a box that answers at once. */
  const pendingTick = useCallback((target: { groupId: string } | { itemId: number }): boolean | null => {
    for (let n = ticks.length - 1; n >= 0; n -= 1) {
      const t = ticks[n].target;
      if ('groupId' in target ? 'groupId' in t && t.groupId === target.groupId : 'itemIds' in t && t.itemIds.includes(target.itemId)) {
        return ticks[n].selected;
      }
    }
    return null;
  }, [ticks]);

  /** Wait for everything asked for so far. */
  const settled = useCallback(() => queue.current, []);

  return {
    overview, version, loadError, editError, options, optionsError, updating: waiting > 0,
    reload: () => { if (runId !== null) load(runId); },
    reloadOptions: loadOptions,
    clearEditError: () => setEditError(null),
    edit, changeOptions, pendingTick, settled,
  };
}

export type ImportPlanApi = ReturnType<typeof useImportPlan>;
