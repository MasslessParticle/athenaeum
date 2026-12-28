import { useCallback, useEffect, useRef, useState } from 'react';
import { getImportPlan } from '../api/import';
import { errorText } from '../components/import/importFormat';
import type { ImportEdit, ImportItem } from '../types/import';

/** Frames of one group on screen at a time: a run can hold 10 000, and only open groups are asked for. */
export const PAGE_SIZE = 100;

export interface GroupPage {
  offset: number;
  items: ImportItem[];
  total: number;
  error: string | null;
}

/**
 * One page of frames per open group. Every new overview (`version`) reads the open pages again, with the old frames
 * left on screen meanwhile; an answer that is no longer the wanted one is dropped.
 */
export function useImportPages(runId: number | null, openGroupIds: string[], version: number) {
  const [pages, setPages] = useState<Map<string, GroupPage>>(new Map());
  const [offsets, setOffsets] = useState<Map<string, number>>(new Map());
  const wanted = useRef(new Map<string, string>());

  useEffect(() => {
    const asked = wanted.current;
    setPages(new Map());
    setOffsets(new Map());
    return () => { asked.clear(); };
  }, [runId]);

  const openKey = openGroupIds.join('\n');
  useEffect(() => {
    if (runId === null || version === 0) return;
    const open = openKey ? openKey.split('\n') : [];
    for (const id of [...wanted.current.keys()]) if (!open.includes(id)) wanted.current.delete(id);
    for (const groupId of open) {
      const offset = offsets.get(groupId) ?? 0;
      const want = `${version}:${offset}`;
      if (wanted.current.get(groupId) === want) continue;
      wanted.current.set(groupId, want);
      getImportPlan(runId, { groupId, offset, limit: PAGE_SIZE })
        .then((answer) => {
          if (wanted.current.get(groupId) !== want) return;
          // The group shrank below this page: go to its last one.
          if (answer.items.length === 0 && answer.itemsTotal > 0 && offset > 0) {
            setOffsets((m) => new Map(m).set(groupId, Math.floor((answer.itemsTotal - 1) / PAGE_SIZE) * PAGE_SIZE));
            return;
          }
          setPages((m) => new Map(m).set(groupId, { offset, items: answer.items, total: answer.itemsTotal, error: null }));
        })
        .catch((err) => {
          console.error('[useImportPages] get_import_plan failed:', err);
          if (wanted.current.get(groupId) !== want) return;
          // Asked again on the next overview or by the row's own button.
          wanted.current.delete(groupId);
          setPages((m) => {
            const old = m.get(groupId);
            return new Map(m).set(groupId, { offset, items: old?.items ?? [], total: old?.total ?? 0, error: errorText(err) });
          });
        });
    }
  }, [runId, openKey, version, offsets]);

  const goTo = useCallback((groupId: string, offset: number) => {
    setOffsets((m) => new Map(m).set(groupId, offset));
  }, []);

  const retry = useCallback((groupId: string) => {
    wanted.current.delete(groupId);
    setOffsets((m) => new Map(m));
  }, []);

  return { pages, goTo, retry };
}

/**
 * The frame as an accepted edit leaves it. The overview an edit answers with holds no frames, so the frame on show in
 * the details would keep its old values once it moved to a closed group.
 */
export function withEdit(item: ImportItem, edit: ImportEdit): ImportItem {
  const text = (v: string | null) => v?.trim() || null;
  const next = { ...item };
  if (edit.frameType !== undefined) next.editType = edit.frameType;
  if (edit.target !== undefined) next.editObject = text(edit.target);
  if (edit.filter !== undefined) next.editFilter = text(edit.filter);
  if (edit.camera !== undefined) next.editInstrume = text(edit.camera);
  if (edit.selected !== undefined && edit.selected !== null) next.selected = edit.selected;
  // Where it goes now is for the plan to say.
  next.destRel = null;
  return next;
}
