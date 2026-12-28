import { useEffect, useRef } from 'react';
import { useLocation } from 'react-router-dom';
import { api } from '../api';
import { listImports } from '../api/import';
import { filesLeft, hasStarted, secondMissing, stoppedText } from '../components/import/runState';
import { plural } from '../components/import/importFormat';
import { useNotifications, type NotifyInput } from '../contexts/NotificationContext';
import type { ImportCompleteEvent, ImportRun } from '../types/import';

/** What to say about an import that ended; `null` for an end the user made or a source that was only read. */
export function importNotice(run: ImportRun): NotifyInput | null {
  const base = { kind: 'import' as const, link: '/import', dedupeKey: `import-${run.id}-${run.status}-${run.finishedAt ?? run.counts.copied}` };
  const copied = `${plural(run.counts.copied, 'file')} copied and checked`;
  if (run.status === 'done') {
    const good = run.summary?.allVerified ?? false;
    const detail = [run.counts.failed > 0 && `${plural(run.counts.failed, 'file')} failed`, secondMissing(run) > 0 && `${plural(secondMissing(run), 'second copy is', 'second copies are')} missing`,
      run.summary?.followUpErrors.length && 'not everything after the copy went as planned', run.sourcePath].filter(Boolean).join(' · ');
    return good
      ? { ...base, title: `Import finished: ${copied}`, detail, tone: 'success' }
      : { ...base, title: filesLeft(run) === 0 && secondMissing(run) > 0 ? `Import finished: ${copied}, but not every second copy was made` : `Import finished, but not every file was copied: ${run.counts.copied} of ${run.counts.selected}`, detail, tone: 'warning', hasErrors: true };
  }
  if (run.status === 'interrupted' && hasStarted(run)) {
    return { ...base, title: `An import ${stoppedText(run)}`, detail: run.error ?? run.sourcePath, tone: 'warning', hasErrors: true };
  }
  if (run.status === 'failed') {
    return { ...base, title: hasStarted(run) ? 'Import failed' : 'The import folder could not be read', detail: run.error ?? run.sourcePath, tone: 'warning', hasErrors: true };
  }
  return null;
}

/** Mounted once at the app root: tells of an import that ended while the user was somewhere else. */
export function useImportNotifications(): void {
  const { notify } = useNotifications();
  const { pathname, search } = useLocation();
  // Among the past imports the end of this one is not on screen.
  const onPage = pathname === '/import' && !new URLSearchParams(search).has('past');
  const latest = useRef({ notify, onPage });
  latest.current = { notify, onPage };
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    const tell = async ({ runId, status }: ImportCompleteEvent) => {
      if (status === 'ready' || status === 'cancelled') return;
      const watching = latest.current.onPage && !document.hidden;
      if (watching) return;
      const run = (await listImports()).find((r) => r.id === runId);
      const notice = run && importNotice(run);
      if (!cancelled && notice) latest.current.notify(notice);
    };
    api.listen<ImportCompleteEvent>('import-complete', (p) => {
      if (cancelled) return;
      tell(p).catch((err) => console.error('[useImportNotifications] list_imports failed:', err));
    })
      .then((fn) => { if (cancelled) fn(); else unlisten = fn; })
      .catch((err) => console.error('[useImportNotifications] listen failed:', err));
    return () => { cancelled = true; unlisten?.(); };
  }, []);
}
