import { useEffect, useState } from 'react';
import { getImportPlan } from '../api/import';
import { errorText } from '../components/import/importFormat';
import type { ImportItem, ImportRun } from '../types/import';

/** More than this is one cause, not many files; the count still says how many there are. */
const SHOWN = 200;

export interface ImportFailure { id: number; relPath: string; error: string; second: boolean }

const failuresOf = (i: ImportItem): ImportFailure[] => [
  ...(i.copyStatus === 'failed' ? [{ id: i.id, relPath: i.relPath, error: i.error ?? 'No reason was recorded.', second: false }] : []),
  ...(i.secondStatus === 'failed' ? [{ id: i.id, relPath: i.relPath, error: i.secondError ?? 'No reason was recorded.', second: true }] : []),
];

/** The files of an ended import that failed, with why; a run without failures reads nothing. */
export function useImportFailures(run: ImportRun): { failures: ImportFailure[]; loading: boolean; error: string | null } {
  const expected = run.counts.failed + (run.summary?.secondFailed ?? 0);
  const [state, setState] = useState<{ failures: ImportFailure[]; loading: boolean; error: string | null }>({ failures: [], loading: expected > 0, error: null });
  useEffect(() => {
    let cancelled = false;
    setState({ failures: [], loading: expected > 0, error: null });
    if (expected === 0) return undefined;
    getImportPlan(run.id, { failedOnly: true, offset: 0, limit: SHOWN })
      .then((page) => {
        if (!cancelled) setState({ failures: page.items.flatMap(failuresOf).slice(0, SHOWN), loading: false, error: null });
      })
      .catch((err) => {
        console.error('[useImportFailures] get_import_plan failed:', err);
        if (!cancelled) setState({ failures: [], loading: false, error: errorText(err) });
      });
    return () => { cancelled = true; };
  }, [run.id, run.finishedAt, expected]);
  return state;
}
