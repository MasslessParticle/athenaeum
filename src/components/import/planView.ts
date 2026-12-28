// Which rows of the plan are open and selected, and how that follows frames that move to another group.
import type { ImportEditTarget } from '../../api/import';
import type { ImportGroup, ImportItem, ImportPlanPage } from '../../types/import';
import type { PlanChange } from '../../hooks/useImportPlan';

export interface RowRef { key: string; groupId: string; itemId: number | null }

export const groupKey = (id: string): string => `g:${id}`;
export const frameKey = (id: number): string => `f:${id}`;

export interface PlanView {
  /** Groups the user opened or closed; the others follow their section. */
  open: ReadonlyMap<string, boolean>;
  selected: ReadonlySet<string>;
  /** Where the keyboard is, and the frame the details show. */
  cursor: string | null;
  anchor: string | null;
}

export const EMPTY_VIEW: PlanView = { open: new Map(), selected: new Set(), cursor: null, anchor: null };

export const isOpen = (view: PlanView, g: ImportGroup): boolean => view.open.get(g.id) ?? g.section === 'review';

/** A click, a Ctrl/Cmd-click or a Shift-click on a row, or its equivalent on the keyboard. */
export function selectRow(view: PlanView, key: string, how: 'only' | 'toggle' | 'range', rows: RowRef[]): PlanView {
  if (how === 'toggle') {
    const selected = new Set(view.selected);
    if (!selected.delete(key)) selected.add(key);
    return { ...view, selected, cursor: key, anchor: key };
  }
  const from = rows.findIndex((r) => r.key === view.anchor);
  const to = rows.findIndex((r) => r.key === key);
  if (how === 'only' || from < 0 || to < 0) return { ...view, selected: new Set([key]), cursor: key, anchor: key };
  const range = rows.slice(Math.min(from, to), Math.max(from, to) + 1).map((r) => r.key);
  // An open group's row stands for all of its frames: a range that only passes over it means the frames it covers.
  const frames = new Set(range.filter((k) => k.startsWith('f:')));
  const openInRange = new Set(rows.filter((r) => r.itemId !== null && frames.has(r.key)).map((r) => groupKey(r.groupId)));
  return { ...view, selected: new Set(range.filter((k) => !openInRange.has(k))), cursor: key };
}

export interface SelectionSummary { targets: ImportEditTarget[]; count: number }

/** What an edit of the selection is sent for: whole groups, then the frames not already in one of them. */
export function selectionTargets(view: PlanView, groups: ImportGroup[], groupOf: (itemId: number) => string | null): SelectionSummary {
  const chosen = groups.filter((g) => view.selected.has(groupKey(g.id)));
  const ids = new Set(chosen.map((g) => g.id));
  const itemIds = [...view.selected].filter((k) => k.startsWith('f:')).map((k) => Number(k.slice(2)))
    .filter((id) => !ids.has(groupOf(id) ?? ''));
  return {
    targets: [...chosen.map((g) => ({ groupId: g.id })), ...(itemIds.length ? [{ itemIds }] : [])],
    count: chosen.reduce((n, g) => n + g.count, 0) + itemIds.length,
  };
}

/**
 * Keep open groups and the selection through a change of plan. A group's id holds its values, so correcting it gives
 * it another id, or puts its frames into a group that is already there. `framesOf`: the frames of a group that were on
 * screen, when those were all of them.
 */
export function followPlan(
  view: PlanView,
  before: ImportPlanPage,
  after: ImportPlanPage,
  change: PlanChange,
  framesOf: (groupId: string) => ImportItem[] | null,
): PlanView {
  const left = new Map(after.groups.map((g) => [g.id, g]));
  const old = new Map(before.groups.map((g) => [g.id, g]));
  const gone = before.groups.filter((g) => !left.has(g.id));
  if (gone.length === 0) return view;
  // Frames only ever land in a group that is new or that grew.
  const grown = after.groups.filter((g) => g.count > (old.get(g.id)?.count ?? 0));
  const open = new Map(view.open);
  const selected = new Set(view.selected);
  let { cursor, anchor } = view;
  for (const g of gone) {
    const heirs = grown.filter((h) => (change.kind === 'edit'
      ? h.night === g.night
      // Another time zone moves frames to other nights, all else equal.
      : h.section === g.section && h.target === g.target && h.frameType === g.frameType && h.filter === g.filter));
    const wasOpen = isOpen(view, g);
    open.delete(g.id);
    // Leaving review is the point of answering; opening where the frames went would only move the page.
    if (g.section !== 'review') for (const h of heirs) if (wasOpen) open.set(h.id, true);
    const key = groupKey(g.id);
    const same = heirs.length === 1 && heirs[0].count === g.count && !old.has(heirs[0].id) ? groupKey(heirs[0].id) : null;
    if (selected.delete(key)) {
      // Selecting the group they joined would take in frames nobody chose.
      if (same) selected.add(same);
      else for (const item of framesOf(g.id) ?? []) selected.add(frameKey(item.id));
    }
    if (cursor === key) cursor = same;
    if (anchor === key) anchor = same;
  }
  return { open, selected, cursor, anchor };
}
