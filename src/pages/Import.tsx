import { useCallback, useState } from 'react';
import { ArrowLeft, History } from 'lucide-react';
import { useNavigate, useSearchParams } from 'react-router-dom';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { HistoryNav } from '../components/HistoryNav';
import { DestinationPanel } from '../components/import/DestinationPanel';
import { FramesPanel } from '../components/import/FramesPanel';
import { ImportFooter } from '../components/import/ImportFooter';
import { InterruptedView } from '../components/import/InterruptedView';
import { PastImports } from '../components/import/PastImports';
import { RunningView } from '../components/import/RunningView';
import { SourcePanel } from '../components/import/SourcePanel';
import { SummaryView } from '../components/import/SummaryView';
import { errorText } from '../components/import/importFormat';
import { isActive, modeOf, pastRuns, stoppedText } from '../components/import/runState';
import { Button, Card } from '../components/ui';
import { useImportReview } from '../hooks/useImportReview';
import { useImportRun, type ImportRunApi } from '../hooks/useImportRun';

/**
 * `/import`: copy a night from a card, drive or network folder into the library and catalog it. `?past` lists the
 * imports made so far, `?past=<id>` shows one of them; the import under way goes on behind both.
 */
export default function Import() {
  const state = useImportRun();
  const { run } = state;
  const mode = modeOf(run);
  /** The run whose failed files were tried again on this visit. */
  const [retried, setRetried] = useState<number | null>(null);
  const [params] = useSearchParams();
  const navigate = useNavigate();
  const past = params.get('past');
  /** Shown, not away: what a past import is told to do is done on the page itself. */
  const act = useCallback((command: () => Promise<boolean>) => {
    void command().then((done) => { if (done) navigate('/import'); });
  }, [navigate]);
  const openPast = () => { state.clearError(); navigate('/import?past'); };
  /** The read that waits until the user agrees to lose the ticks and corrections of the plan it replaces. */
  const [replace, setReplace] = useState<(() => void) | null>(null);
  const { dropsEdits } = state;
  /** Every read of a folder goes through here, whichever part of the page asks for it. */
  const onRead = useCallback((read: () => void, edits?: Promise<void>) => {
    void dropsEdits(edits).then((drops) => { if (drops) setReplace(() => read); else read(); });
  }, [dropsEdits]);
  return (
    <div className="flex h-full min-h-0 flex-col p-4 pt-3">
      <div className="mb-3 flex shrink-0 items-center gap-2">
        <HistoryNav fallback={past === null ? undefined : '/import'} />
        <h2 className="min-w-0 flex-1 text-2xl font-bold">
          Import
          <span className="ml-3 text-sm font-normal text-content-muted">Copy a night into your library and catalog it</span>
        </h2>
        {past !== '' && <Button className="!px-3 !py-1.5 !text-[13px]" onClick={openPast}><History size={14} /> Past imports</Button>}
        {past !== null
          && <Button className="!px-3 !py-1.5 !text-[13px]" onClick={() => { state.clearError(); navigate('/import'); }}><ArrowLeft size={14} /> {state.runs.some((r) => isActive(r.status)) ? 'Back to the running import' : 'Back to import'}</Button>}
      </div>

      {state.loading ? (
        <p className="py-6 text-center text-[12.5px] text-content-muted">Loading…</p>
      ) : state.loadError && !run ? (
        <Card className="mx-auto w-full max-w-[560px] text-[12.5px]">
          <p role="alert" className="mb-3 text-error">The imports could not be loaded: {state.loadError}</p>
          <Button onClick={() => void state.refresh()}>Try again</Button>
        </Card>
      ) : (
        <>
          {past !== null && <Past state={state} id={past === '' ? null : Number(past)} retried={retried} onRetried={setRetried} act={act} onRead={onRead} />}
          {/* Kept while a past import is looked at: open groups, a selection and typed text are not lost. */}
          <div className={past === null ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
          {state.interrupted && mode !== 'interrupted' && mode !== 'running' && (
            <div className="mb-3 flex shrink-0 items-center gap-3 rounded-lg border border-warning/40 bg-warning/10 px-4 py-2 text-[12.5px] text-content">
              <span className="min-w-0 flex-1 truncate" title={state.interrupted.sourcePath}>
                An earlier import {stoppedText(state.interrupted)}: <span className="font-mono text-[11.5px]">{state.interrupted.sourcePath}</span>
              </span>
              <Button onClick={() => state.show(state.interrupted!.id)}>Show it</Button>
            </div>
          )}
          {mode === 'setup' ? (
            <Setup state={state} onRead={onRead} />
          ) : (
            <div className="min-h-0 flex-1 overflow-auto pb-4">
              {run && mode === 'running' && (
                <>
                  <RunningView run={run} progress={state.progress} samples={state.samples} cancelling={state.cancelling} lost={state.loadError !== null} onCancel={() => void state.cancel(run.id)} />
                  {state.actionError && <p role="alert" className="mx-auto mt-3 max-w-[720px] text-[12.5px] text-error">{state.actionError}</p>}
                </>
              )}
              {run && mode === 'interrupted' && (
                <InterruptedView run={run} busy={state.busy} error={state.actionError} onResume={() => void state.resume(run.id, false)} onAnother={state.another} onEnd={() => void state.end(run.id)} />
              )}
              {run && mode === 'summary' && (
                <SummaryView
                  run={run}
                  retried={retried === run.id}
                  busy={state.busy}
                  error={state.actionError}
                  onRetry={() => { setRetried(run.id); void state.resume(run.id, true); }}
                  onAnother={state.another}
                  onReadAgain={() => onRead(() => void state.scan(run.sourcePath, run.libraryPath))}
                />
              )}
            </div>
          )}
          </div>
        </>
      )}
      <ConfirmDialog
        isOpen={replace !== null}
        title="Read the folder again?"
        message="Your ticks and corrections for the frames under review are dropped."
        confirmText="Read folder"
        onCancel={() => setReplace(null)}
        onConfirm={() => { setReplace(null); replace?.(); }}
      />
    </div>
  );
}

type OnRead = (read: () => void, edits?: Promise<void>) => void;

/** The list of past imports, or one of them. While an import runs they can only be looked at. */
function Past({ state, id, retried, onRetried, act, onRead }: {
  state: ImportRunApi;
  id: number | null;
  retried: number | null;
  onRetried: (id: number) => void;
  act: (command: () => Promise<boolean>) => void;
  onRead: OnRead;
}) {
  const locked = state.runs.some((r) => isActive(r.status));
  const run = id === null ? null : state.runs.find((r) => r.id === id) ?? null;
  const mode = modeOf(run);
  return (
    <div className="min-h-0 flex-1 overflow-auto pb-4">
      {id === null ? <PastImports runs={pastRuns(state.runs)} />
        : run && mode === 'summary' ? (
          <SummaryView
            run={run}
            retried={retried === run.id}
            busy={state.busy}
            locked={locked}
            error={state.actionError}
            onRetry={() => { onRetried(run.id); act(() => state.resume(run.id, true)); }}
            onReadAgain={() => onRead(() => act(() => state.scan(run.sourcePath, run.libraryPath)))}
          />
        ) : run && mode === 'interrupted' ? (
          <InterruptedView
            run={run}
            busy={state.busy || locked}
            error={state.actionError}
            onResume={() => act(() => state.resume(run.id, false))}
            onEnd={() => act(() => state.end(run.id))}
          />
        ) : <p className="py-6 text-center text-[12.5px] text-content-muted">{run ? 'This import is running now.' : 'This import is not in the list any more.'}</p>}
    </div>
  );
}

/** Source, frames and destination side by side; on a narrow page the source lies above the other two. */
function Setup({ state, onRead }: { state: ImportRunApi; onRead: OnRead }) {
  const { run } = state;
  const review = useImportReview(run);
  const { plan } = review;
  const [zoneError, setZoneError] = useState<string | null>(null);
  const [secondError, setSecondError] = useState<string | null>(null);
  const [starting, setStarting] = useState(false);

  const { scan } = state;
  const libraryPath = plan.options?.libraryPath ?? null;
  const { changeOptions, settled } = plan;
  const onScan = useCallback((path: string) => onRead(() => void scan(path, libraryPath), settled()), [onRead, scan, libraryPath, settled]);

  const onTimeZone = useCallback((timeZone: string | null) => {
    setZoneError(null);
    changeOptions((o) => ({ ...o, timeZone })).catch((err) => setZoneError(errorText(err)));
  }, [changeOptions]);

  const onWithoutSecond = useCallback(() => {
    setSecondError(null);
    changeOptions((o) => ({ ...o, secondCopyPath: null })).catch((err) => setSecondError(errorText(err)));
  }, [changeOptions]);

  const onImport = async () => {
    if (!run) return;
    setStarting(true);
    // What was ticked or chosen a moment ago is part of what starts.
    await plan.settled();
    await state.start(run.id);
    setStarting(false);
  };

  const ready = run?.status === 'ready';
  return (
    <>
      <div className="min-h-0 flex-1 [container-type:size]">
        <div className="grid h-full min-h-0 grid-cols-[minmax(0,1fr)_270px] grid-rows-[auto_minmax(0,1fr)] gap-3 [@container_(min-width:920px)]:grid-cols-[250px_minmax(0,1fr)_300px] [@container_(min-width:920px)]:grid-rows-[minmax(0,1fr)]">
          <SourcePanel
            className="col-span-2 max-h-[34cqh] [@container_(min-width:920px)]:col-span-1 [@container_(min-width:920px)]:max-h-none"
            run={run && plan.overview && ready ? plan.overview.run : run}
            progress={state.progress}
            cancelling={state.cancelling}
            busy={state.busy}
            timeZone={plan.options?.timeZone ?? null}
            zoneError={zoneError}
            onScan={onScan}
            onCancel={() => { if (run) void state.cancel(run.id); }}
            onTimeZone={onTimeZone}
          />
          {ready ? (
            <FramesPanel review={review} runId={run.id} zone={plan.options?.timeZone ?? run.computerTimeZone} />
          ) : (
            <Card title="Frames" className="min-h-0">
              <p className="py-6 text-center text-[12.5px] text-content-faint">
                {run?.status === 'scanning' ? 'The frames appear here when the folder has been read.' : 'Your frames appear here by night, target and filter, so you can check them before anything is copied.'}
              </p>
            </Card>
          )}
          <DestinationPanel options={plan.options} optionsError={plan.optionsError} overview={ready ? plan.overview : null} onChange={changeOptions} onReload={() => void plan.reloadOptions()} />
        </div>
      </div>
      <ImportFooter run={run} overview={plan.overview} updating={plan.updating} busy={state.busy} starting={starting} error={state.actionError ?? secondError} onImport={() => void onImport()} onWithoutSecond={onWithoutSecond} />
    </>
  );
}
