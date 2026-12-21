import { useEffect, useRef } from 'react';
import { useLocation } from 'react-router-dom';
import { api } from '../api';
import { listImports } from '../api/import';
import { filesLeft, hasStarted } from '../components/import/runState';
import { plural } from '../components/import/importFormat';
import { useNotifications, type NotifyInput } from '../contexts/NotificationContext';
import type { ImportCompleteEvent, ImportRun } from '../types/import';

/** What to say about an import that ended; `null` for an end the user made or a source that was only read. */
export function importNotice(run: ImportRun): NotifyInput | null {
  const base = { kind: 'import' as const, link: '/import', dedupeKey: `import-${run.id}-${run.status}-${run.finishedAt ?? run.counts.copied}` };
  const copied = `${plural(run.counts.copied, 'file')} copied and checked`;
  if (run.status === 'done') {
    const good = run.summary?.allVerified ?? false;
    const detail = [run.counts.failed > 0 && `${plural(run.counts.failed, 'file')} failed`, run.summary?.secondFailed && `${plural(run.summary.secondFailed, 'second copy', 'second copies')} failed`,
      run.summary?.followUpErrors.length && 'some steps after the copy failed', run.sourcePath].filter(Boolean).join(' · ');
    return good
      ? { ...base, title: `Import finished: ${copied}`, detail, tone: 'success' }
      : { ...base, title: `Import finished, but not every file was copied: ${run.counts.copied} of ${run.counts.selected}`, detail, tone: 'warning', hasErrors: true };
  }
  if (run.status === 'interrupted' && hasStarted(run)) {
    return { ...base, title: `Import interrupted: ${plural(filesLeft(run), 'file')} left`, detail: run.error ?? run.sourcePath, tone: 'warning', hasErrors: true };
  }
  if (run.status === 'failed') {
    return { ...base, title: hasStarted(run) ? 'Import failed' : 'The import folder could not be read', detail: run.error ?? run.sourcePath, tone: 'warning', hasErrors: true };
  }
  return null;
}

/** Mounted once at the app root: tells of an import that ended while the user was somewhere else. */
export function useImportNotifications(): void {
  const { notify } = useNotifications();
  const { pathname } = useLocation();
  const latest = useRef({ notify, pathname });
  latest.current = { notify, pathname };
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    const tell = async ({ runId, status }: ImportCompleteEvent) => {
      if (status === 'ready' || status === 'cancelled') return;
      const watching = latest.current.pathname === '/import' && !document.hidden;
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
