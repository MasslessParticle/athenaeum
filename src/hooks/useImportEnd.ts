import { useEffect, useRef } from 'react';
import { api } from '../api';
import type { ImportCompleteEvent } from '../types/import';

/**
 * Calls `onEnd` when an import ended that may have changed the catalog, so that an open page shows it. An import sends
 * neither `scan-complete` nor `analysis-complete`. The callback may change on every render.
 */
export function useImportEnd(onEnd: () => void): void {
  const latest = useRef(onEnd);
  latest.current = onEnd;
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    api.listen<ImportCompleteEvent>('import-complete', ({ status }) => {
      // `ready` is a source that was only read.
      if (!cancelled && status !== 'ready') latest.current();
    })
      .then((fn) => { if (cancelled) fn(); else unlisten = fn; })
      .catch((err) => console.error('[useImportEnd] listen failed:', err));
    return () => { cancelled = true; unlisten?.(); };
  }, []);
}
