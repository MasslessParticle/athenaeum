import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  EMPTY_VIEW, followPlan, frameKey, groupKey, isOpen, selectionTargets, selectRow, type PlanView, type RowRef,
} from '../components/import/planView';
import type { ImportEdit, ImportGroup, ImportItem, ImportPlanPage, ImportRun } from '../types/import';
import { useImportPages, withEdit, type GroupPage } from './useImportPages';
import { useImportPlan, type PlanChange } from './useImportPlan';

/** The plan as the frames panel works with it: open groups, their frames, the selection, ticks and corrections. */
export function useImportReview(run: ImportRun | null) {
  const runId = run?.id ?? null;
  const status = run?.status ?? null;
  const [view, setView] = useState<PlanView>(EMPTY_VIEW);
  const [knownOpen, setKnownOpen] = useState(false);
  const [correcting, setCorrecting] = useState(false);
  /** The user ticked or corrected something in this plan. */
  const [edited, setEdited] = useState(false);
  /** The frame in the details, kept when its group closes or it moves to a closed one. */
  const [kept, setKept] = useState<{ item: ImportItem; groupId: string } | null>(null);
  const pagesRef = useRef<Map<string, GroupPage>>(new Map());

  const onChange = useCallback((before: ImportPlanPage, after: ImportPlanPage, change: PlanChange) => {
    setView((v) => followPlan(v, before, after, change, (id) => {
      const page = pagesRef.current.get(id);
      return page && page.items.length === page.total ? page.items : null;
    }));
    if (change.kind !== 'edit') return;
    const { target, edit } = change;
    setEdited(true);
    setKept((k) => {
      const touched = k && ('groupId' in target ? target.groupId === k.groupId : target.itemIds.includes(k.item.id));
      return k && touched ? { ...k, item: withEdit(k.item, edit) } : k;
    });
  }, []);

  const plan = useImportPlan(runId, status, onChange);
  const groups = useMemo(() => (status === 'ready' ? plan.overview?.groups ?? [] : []), [plan.overview, status]);
  const shownGroups = useMemo(() => groups.filter((g) => g.section !== 'known' || knownOpen), [groups, knownOpen]);
  const openIds = useMemo(() => shownGroups.filter((g) => isOpen(view, g)).map((g) => g.id), [shownGroups, view]);
  const { pages, goTo, retry } = useImportPages(runId, openIds, plan.version);
  pagesRef.current = pages;

  useEffect(() => { setView(EMPTY_VIEW); setKept(null); setKnownOpen(false); setCorrecting(false); setEdited(false); }, [runId]);

  /** Every row that can be selected, top to bottom. */
  const rows = useMemo<RowRef[]>(() => shownGroups.flatMap((g) => [
    { key: groupKey(g.id), groupId: g.id, itemId: null },
    ...(isOpen(view, g) ? (pages.get(g.id)?.items ?? []).map((i) => ({ key: frameKey(i.id), groupId: g.id, itemId: i.id })) : []),
  ]), [shownGroups, view, pages]);

  const loaded = useMemo(() => {
    const byId = new Map<number, { item: ImportItem; groupId: string }>();
    for (const g of groups) for (const item of pages.get(g.id)?.items ?? []) byId.set(item.id, { item, groupId: g.id });
    return byId;
  }, [groups, pages]);

  const cursorItem = view.cursor?.startsWith('f:') ? Number(view.cursor.slice(2)) : null;
  const found = cursorItem === null ? undefined : loaded.get(cursorItem);
  useEffect(() => { if (found) setKept(found); }, [found]);
  const detail = cursorItem === null ? null : found?.item ?? (kept?.item.id === cursorItem ? kept.item : null);

  const selection = useMemo(
    () => selectionTargets(view, shownGroups, (id) => loaded.get(id)?.groupId ?? null),
    [view, shownGroups, loaded],
  );

  const select = useCallback((key: string, how: 'only' | 'toggle' | 'range') => setView((v) => selectRow(v, key, how, rows)), [rows]);
  const clear = useCallback(() => {
    setCorrecting(false);
    setView((v) => ({ ...v, selected: new Set(), cursor: null, anchor: null }));
  }, []);
  /** Open the correction form for one row. */
  const correct = useCallback((key: string) => { select(key, 'only'); setCorrecting(true); }, [select]);
  const setOpen = useCallback((g: ImportGroup, open: boolean) =>
    setView((v) => ({ ...v, open: new Map(v.open).set(g.id, open) })), []);

  const groupTick = useCallback((g: ImportGroup): 'all' | 'some' | 'none' => {
    const pending = plan.pendingTick({ groupId: g.id });
    if (pending !== null) return pending ? 'all' : 'none';
    if (g.selectedCount === 0) return 'none';
    return g.selectedCount >= g.tickableCount ? 'all' : 'some';
  }, [plan.pendingTick]);
  const tickGroup = useCallback((g: ImportGroup) =>
    plan.edit([{ groupId: g.id }], { selected: groupTick(g) !== 'all' }), [groupTick, plan.edit]);

  const itemTick = useCallback((i: ImportItem, groupId: string): boolean =>
    plan.pendingTick({ itemId: i.id }) ?? plan.pendingTick({ groupId }) ?? i.selected, [plan.pendingTick]);
  const tickItem = useCallback((i: ImportItem, groupId: string) =>
    plan.edit([{ itemIds: [i.id] }], { selected: !itemTick(i, groupId) }), [itemTick, plan.edit]);

  const editItems = useCallback((itemIds: number[], edit: ImportEdit) => plan.edit([{ itemIds }], edit), [plan.edit]);
  const editSelection = useCallback((edit: ImportEdit) => plan.edit(selection.targets, edit), [plan.edit, selection]);

  return {
    plan, groups, knownOpen, setKnownOpen, view, rows, pages, goTo, retry, detail, selection,
    isOpen: (g: ImportGroup) => isOpen(view, g),
    edited, correcting, setCorrecting, correct,
    select, clear, setOpen, groupTick, tickGroup, itemTick, tickItem, editItems, editSelection,
  };
}

export type ImportReviewApi = ReturnType<typeof useImportReview>;
