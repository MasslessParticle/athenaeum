import { AlertCircle, Check, CheckCircle2, Loader2 } from 'lucide-react';
import type { ImportProgressEvent, ImportRun } from '../../types/import';
import { Button, Card, ProgressBar } from '../ui';
import { filesLeft, onlySecondLeft } from './runState';
import { count, followUpLabel, formatSize, plural, secondsLeft, timeLeftText, type ByteSample } from './importFormat';

/** An import at work: which step, how far, and Cancel. */
export function RunningView({ run, progress, samples, cancelling, lost, onCancel }: {
  run: ImportRun;
  progress: ImportProgressEvent | null;
  samples: ByteSample[];
  cancelling: boolean;
  /** Asking how far it is fails: what is on screen may be over. */
  lost: boolean;
  onCancel: () => void;
}) {
  const now = progress?.phase === run.status ? progress : null;
  const copying = run.status === 'copying';
  const hasSecond = run.secondCopyPath !== null;
  // Until the first event of this visit, the run's own counts say how far it is.
  const second = copying && hasSecond && (now ? now.place === 'second' : onlySecondLeft(run));
  // `counts` are as old as the last read; second copies are only made once the library has what it can get.
  const known = second && run.counts.toCopy === 0;
  const complete = known && filesLeft(run) === 0;
  // An ended import that was taken up again for its second copies has the rest behind it.
  const rest = !copying || run.counts.toCopy > 0 || run.counts.toCatalog > 0 || run.counts.copied === 0;
  const steps = [
    { id: 'copying', label: hasSecond ? 'Copying into the library and checking' : 'Copying and checking' },
    ...(hasSecond ? [{ id: 'second', label: 'Making the second copies and checking them' }] : []),
    ...(rest ? [{ id: 'cataloging', label: 'Adding to the catalog' }, { id: 'following_up', label: followUpLabel(run.options.followUp) }] : []),
  ];
  const at = steps.findIndex((s) => s.id === (second ? 'second' : run.status));
  const { counts } = run;
  const done = now?.current ?? (second ? counts.secondCopied : copying ? counts.copied : 0);
  const total = now?.total ?? (second ? counts.copied : copying ? counts.selected : 0);
  const byBytes = copying && now !== null && now.bytesTotal > 0;
  const percent = byBytes ? (now.bytesDone / now.bytesTotal) * 100 : total > 0 ? (done / total) * 100 : 0;
  const left = byBytes ? secondsLeft(samples, now.bytesTotal) : null;
  // After the copy the counts are of frames or of frame sets, as the line below them says.
  const unit = second ? ' second copies' : copying ? ' files' : run.status === 'cataloging' ? ' frames' : '';

  return (
    <Card className="mx-auto w-full max-w-[720px] !px-6 !py-5">
      <h3 className="text-[18px] font-semibold text-content">
        {cancelling ? 'Stopping the import…' : second ? 'Making the second copies' : copying ? `Importing ${plural(run.counts.selected, 'frame')}` : `${steps[Math.max(0, at)].label}…`}
      </h3>
      <p className="mt-1 break-all text-[12px] text-content-muted">
        From <span className="font-mono text-[11.5px] text-content">{run.sourcePath}</span>
        {run.libraryPath && <> to <span className="font-mono text-[11.5px] text-content">{run.libraryPath}</span></>}
        {hasSecond && <> and <span className="font-mono text-[11.5px] text-content">{run.secondCopyPath}</span></>}
      </p>
      {known && !cancelling && (
        <p role="status" className={`mt-3 flex items-start gap-2 text-[12.5px] ${complete ? 'text-success' : 'text-warning'}`}>
          {complete ? <CheckCircle2 size={16} className="mt-px shrink-0" /> : <AlertCircle size={16} className="mt-px shrink-0" />}
          {complete
            ? 'The library is complete: every file is copied and checked. The card is no longer needed for this import.'
            : counts.failed > 0
              ? `${plural(counts.failed, 'file')} could not be copied into the library. Keep the card: you can try ${counts.failed === 1 ? 'it' : 'them'} again when this is done.`
              : `${plural(filesLeft(run), 'file')} stayed on the card when this import was cancelled, and will not be copied now.`}
        </p>
      )}

      <div className="mt-5" aria-live="off">
        <ProgressBar percent={percent} className="!h-2" />
        <div className="mt-2 flex min-h-[19px] flex-wrap justify-between gap-x-4 text-[12.5px] tabular-nums text-content-muted">
          <span>
            {total > 0 && <><span className="font-semibold text-content">{count(done)}</span> of {count(total)}{unit}</>}
            {byBytes && <span className="ml-3">{formatSize(now.bytesDone)} of {formatSize(now.bytesTotal)}{hasSecond ? ' for both copies' : ''}</span>}
          </span>
          <span>{left !== null && !cancelling ? timeLeftText(left) : ''}</span>
        </div>
        <p className={`mt-1 h-[18px] truncate ${run.status === 'following_up' ? 'text-[12px] text-content-muted' : 'font-mono text-[11px] text-content-faint'}`} title={now?.currentFile ?? undefined}>{now?.currentFile ?? ''}</p>
      </div>

      <ol className="mt-4 flex flex-col gap-1.5 border-t border-line pt-4 text-[12.5px]">
        {steps.map((s, n) => (
          <li key={s.id} aria-current={n === at ? 'step' : undefined} className={`flex items-center gap-2 ${n === at ? 'font-semibold text-content' : 'text-content-faint'}`}>
            <span className="flex w-4 justify-center">
              {n < at ? <Check size={14} className="text-success" /> : n === at ? <Loader2 size={14} className={lost ? 'text-content-faint' : 'animate-spin text-accent'} /> : <span className="h-1.5 w-1.5 rounded-full bg-border" />}
            </span>
            {s.label}
            {n < at && <span className="sr-only">, done</span>}
          </li>
        ))}
      </ol>

      <div className="mt-5 flex flex-wrap items-center justify-between gap-3">
        {lost
          ? <p role="alert" className="min-w-0 flex-1 text-[12px] text-warning">Athenaeum does not answer, so these numbers may be old. Trying again every few seconds. The originals are safe.</p>
          : <p className="min-w-0 flex-1 text-[12px] text-content-faint">You can leave this page. The import goes on.{!copying && ' The files are copied; what is left does not need the source.'}</p>}
        <Button disabled={cancelling || lost} onClick={onCancel}>{copying ? 'Cancel import' : 'Cancel the rest'}</Button>
      </div>
    </Card>
  );
}
