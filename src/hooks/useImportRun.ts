import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { api } from '../api';
import { cancelImport, listImports, resumeImport, scanImportSource, startImport } from '../api/import';
import { addSample, errorText, type ByteSample } from '../components/import/importFormat';
import { isActive, isResumable, landingRun } from '../components/import/runState';
import type { ImportCompleteEvent, ImportProgressEvent, ImportRun } from '../types/import';

/** Events can be lost (a dropped connection, a laptop asleep), so a running import is also asked about. */
const POLL_MS = 5_000;
const NO_RUNS: ImportRun[] = [];
const DISMISSED_KEY = 'athenaeum.import.dismissedRun';

function readDismissed(): number | null {
  try {
    const raw = localStorage.getItem(DISMISSED_KEY);
    return raw === null ? null : Number(raw);
  } catch (err) {
    console.error('[useImportRun] could not read the dismissed import:', err);
    return null;
  }
}

function writeDismissed(id: number): void {
  try {
    localStorage.setItem(DISMISSED_KEY, String(id));
  } catch (err) {
    console.error('[useImportRun] could not remember the dismissed import:', err);
  }
}

/**
 * The import the page shows. The backend's list of runs is the truth; events only carry it forward between two reads,
 * so leaving the page or reloading the window lands in the same state.
 */
export function useImportRun() {
  const [runs, setRuns] = useState<ImportRun[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [progress, setProgress] = useState<ImportProgressEvent | null>(null);
  const [samples, setSamples] = useState<ByteSample[]>([]);
  /** The run chosen on this visit; `'none'` = the user asked for another folder. */
  const [chosen, setChosen] = useState<number | 'none' | null>(null);
  const [dismissed, setDismissed] = useState(readDismissed);

  const run = useMemo(() => {
    if (!runs) return null;
    if (chosen === 'none') return runs.find((r) => isActive(r.status)) ?? null;
    return runs.find((r) => r.id === chosen) ?? landingRun(runs, dismissed);
  }, [runs, chosen, dismissed]);

  const runRef = useRef(run);
  runRef.current = run;
  const placeRef = useRef<ImportProgressEvent['place']>(null);
  // Only the newest answer about the runs is used; a command's own answer also outdates a list still on its way.
  const ticket = useRef(0);
  // Runs that ended while a command was in flight: its answer would put them back to running.
  const ended = useRef(new Set<number>());

  const refresh = useCallback(async () => {
    const mine = ++ticket.current;
    try {
      const list = await listImports();
      if (mine !== ticket.current) return;
      setRuns(list);
      setLoadError(null);
    } catch (err) {
      console.error('[useImportRun] list_imports failed:', err);
      if (mine === ticket.current) setLoadError(errorText(err));
    }
  }, []);

  useEffect(() => {
    void refresh();
    return () => { ticket.current += 1; };
  }, [refresh]);

  useEffect(() => {
    let cancelled = false;
    let unlistenProgress: (() => void) | undefined;
    let unlistenComplete: (() => void) | undefined;
    api.listen<ImportProgressEvent>('import-progress', (p) => {
      if (cancelled) return;
      const shown = runRef.current;
      // An event that overtook its command's answer, or that trails the end of its run, changes nothing.
      if (!shown || shown.id !== p.runId || !isActive(shown.status)) return;
      setProgress(p);
      // The library's last word, how many files failed, is in its counts: whether the card is still needed hangs on it.
      if (p.place === 'second' && placeRef.current !== 'second') void refresh();
      placeRef.current = p.place ?? null;
      if (p.phase === 'copying') setSamples((s) => addSample(s, { at: Date.now(), bytes: p.bytesDone }));
      if (p.phase !== shown.status) {
        setRuns((list) => list?.map((r) => (r.id === p.runId ? { ...r, status: p.phase } : r)) ?? null);
      }
    })
      .then((fn) => { if (cancelled) fn(); else unlistenProgress = fn; })
      .catch((err) => console.error('[useImportRun] listen failed:', err));
    api.listen<ImportCompleteEvent>('import-complete', (p) => {
      if (cancelled) return;
      ended.current.add(p.runId);
      setCancelling(false);
      void refresh();
    })
      .then((fn) => { if (cancelled) fn(); else unlistenComplete = fn; })
      .catch((err) => console.error('[useImportRun] listen failed:', err));
    return () => { cancelled = true; unlistenProgress?.(); unlistenComplete?.(); };
  }, [refresh]);

  const active = run !== null && isActive(run.status);
  const runId = run?.id ?? null;
  useEffect(() => {
    if (!active) {
      setProgress(null);
      placeRef.current = null;
      setSamples([]);
      setCancelling(false);
      return undefined;
    }
    const timer = setInterval(() => void refresh(), POLL_MS);
    return () => clearInterval(timer);
  }, [active, runId, refresh]);

  /** Run a command that answers with the run it acted on, and show that run. */
  const act = useCallback(async (what: string, command: () => Promise<ImportRun>): Promise<boolean> => {
    setBusy(true);
    setActionError(null);
    ended.current.clear();
    try {
      const next = await command();
      ticket.current += 1;
      setChosen(next.id);
      if (!ended.current.has(next.id)) {
        setRuns((list) => [next, ...(list ?? []).filter((r) => r.id !== next.id)].sort((a, b) => b.id - a.id));
      } else {
        await refresh();
      }
      return true;
    } catch (err) {
      console.error(`[useImportRun] ${what} failed:`, err);
      setActionError(errorText(err));
      void refresh();
      return false;
    } finally {
      setBusy(false);
    }
  }, [refresh]);

  const scan = useCallback((sourcePath: string, libraryPath: string | null) =>
    act('scan_import_source', () => scanImportSource(sourcePath, libraryPath)), [act]);
  /**
   * Whether reading a folder now would delete ticks or corrections: it replaces every plan that was not started, whichever
   * one is on screen. The backend is asked, once `edits` still on their way are in; without an answer, better ask the user.
   */
  const dropsEdits = useCallback(async (edits?: Promise<void>): Promise<boolean> => {
    setBusy(true);
    try {
      await edits;
      return (await listImports()).some((r) => r.edited);
    } catch (err) {
      console.error('[useImportRun] list_imports failed:', err);
      return true;
    } finally {
      setBusy(false);
    }
  }, []);
  const start = useCallback((id: number) => act('start_import', () => startImport(id)), [act]);
  const resume = useCallback((id: number, retryFailed: boolean) =>
    act('resume_import', () => resumeImport(id, retryFailed)), [act]);

  const cancel = useCallback(async (id: number) => {
    setCancelling(true);
    setActionError(null);
    try {
      await cancelImport(id);
    } catch (err) {
      console.error('[useImportRun] cancel_import failed:', err);
      setActionError(errorText(err));
      setCancelling(false);
    }
  }, []);

  /** End an interrupted run as it is. A worker still catalogs what was copied, so it runs once more. */
  const end = useCallback(async (id: number): Promise<boolean> => {
    setBusy(true);
    setActionError(null);
    try {
      await cancelImport(id);
      setChosen(id);
      await refresh();
      return true;
    } catch (err) {
      console.error('[useImportRun] cancel_import failed:', err);
      setActionError(errorText(err));
      return false;
    } finally {
      setBusy(false);
    }
  }, [refresh]);

  /** Put the shown run away and offer a new source. A finished one stays away; an interrupted one is only set aside. */
  const another = useCallback(() => {
    const shown = runRef.current;
    if (shown && !isResumable(shown)) {
      writeDismissed(shown.id);
      setDismissed(shown.id);
    }
    setActionError(null);
    setChosen('none');
  }, []);

  const clearError = useCallback(() => setActionError(null), []);
  const show = useCallback((id: number) => { setActionError(null); setChosen(id); }, []);

  return {
    loading: runs === null && loadError === null,
    loadError,
    run,
    /** Every import, newest first. */
    runs: runs ?? NO_RUNS,
    /** An interrupted import that is not the one on screen. */
    interrupted: runs?.find((r) => isResumable(r) && r.id !== run?.id) ?? null,
    progress,
    samples,
    busy,
    cancelling,
    actionError,
    refresh,
    scan,
    dropsEdits,
    start,
    resume,
    cancel,
    end,
    another,
    show,
    clearError,
  };
}

export type ImportRunApi = ReturnType<typeof useImportRun>;
