import { useEffect, useState } from 'react';
import { getImportPlan } from '../api/import';
import { errorText } from '../components/import/importFormat';
import type { ImportItem, ImportRun } from '../types/import';

const PAGE = 500;
/** More than this is one cause, not many files; the count still says how many there are. */
const SHOWN = 200;

export interface ImportFailure { id: number; relPath: string; error: string; second: boolean }

const failuresOf = (i: ImportItem): ImportFailure[] => [
  ...(i.copyStatus === 'failed' ? [{ id: i.id, relPath: i.relPath, error: i.error ?? 'No reason was recorded.', second: false }] : []),
  ...(i.secondStatus === 'failed' ? [{ id: i.id, relPath: i.relPath, error: i.secondError ?? 'No reason was recorded.', second: true }] : []),
];

/**
 * The files of an ended import that failed, with why. No command asks for failed frames alone, so the frames are read
 * page by page until every failure is found; a run without failures reads nothing.
 */
export function useImportFailures(run: ImportRun): { failures: ImportFailure[]; loading: boolean; error: string | null } {
  const expected = run.counts.failed + (run.summary?.secondFailed ?? 0);
  const [state, setState] = useState<{ failures: ImportFailure[]; loading: boolean; error: string | null }>({ failures: [], loading: expected > 0, error: null });
  useEffect(() => {
    let cancelled = false;
    setState({ failures: [], loading: expected > 0, error: null });
    if (expected === 0) return undefined;
    const read = async () => {
      const found: ImportFailure[] = [];
      for (let offset = 0; !cancelled && found.length < Math.min(expected, SHOWN); offset += PAGE) {
        const page = await getImportPlan(run.id, { offset, limit: PAGE });
        found.push(...page.items.flatMap(failuresOf));
        if (page.items.length === 0 || offset + page.items.length >= page.itemsTotal) break;
      }
      if (!cancelled) setState({ failures: found.slice(0, SHOWN), loading: false, error: null });
    };
    read().catch((err) => {
      console.error('[useImportFailures] get_import_plan failed:', err);
      if (!cancelled) setState({ failures: [], loading: false, error: errorText(err) });
    });
    return () => { cancelled = true; };
  }, [run.id, run.finishedAt, expected]);
  return state;
}
