import { Fragment, type ReactNode } from 'react';
import { CheckCircle2, XCircle } from 'lucide-react';
import { Link } from 'react-router-dom';
import type { ImportRun, ImportSummary, ImportUncalibratedLights } from '../../types/import';
import { useImportFailures } from '../../hooks/useImportFailures';
import { formatTimestamp } from '../../utils/dateFormatting';
import { Button, Card, FilterDot } from '../ui';
import { count, formatSize, plural } from './importFormat';
import { filesLeft, secondMissing } from './runState';
import { NotFrames } from './SourcePanel';

/** What an ended import did. Its first line answers the question that matters before a card is wiped. */
export function SummaryView({ run, retried, busy, error, locked = false, onRetry, onAnother, onReadAgain }: {
  run: ImportRun;
  /** The failed files were tried again on this visit: a second failure must not look like a dead button. */
  retried: boolean;
  busy: boolean;
  error: string | null;
  /** Another import is at work: this one can only be looked at. */
  locked?: boolean;
  onRetry: () => void;
  /** Absent among the past imports. */
  onAnother?: () => void;
  onReadAgain: () => void;
}) {
  const s = run.summary;
  const good = s?.allVerified ?? false;
  const failed = run.counts.failed + run.counts.secondFailed;
  const lacksSecond = secondMissing(run);
  const canRetry = failed > 0 || lacksSecond > 0;
  // The library has everything: the card has no more to give.
  const libraryLacks = filesLeft(run) > 0;
  const off = busy || locked;
  return (
    <div className="mx-auto flex w-full max-w-[860px] flex-col gap-3">
      <Card className="!px-6 !py-5">
        <p className="text-[12px] text-content-faint">Was every selected file copied and checked{run.secondCopyPath ? ', in both places' : ''}?</p>
        <div className="mt-1.5 flex gap-3">
          {good ? <CheckCircle2 size={28} className="mt-0.5 shrink-0 text-success" /> : <XCircle size={28} className="mt-0.5 shrink-0 text-error" />}
          <div className="min-w-0 flex-1">
            <h3 className="text-[20px] font-semibold leading-snug text-content">{answer(run)}</h3>
            <p className="mt-1 text-[12.5px] text-content-muted">
              {good ? `Every copy was read back and matches its original.${notCopied(s)}`
                : run.error ?? (libraryLacks ? 'Keep the originals until the missing files are copied.' : 'Every file is in the library and checked. The missing second copies are made from there, without the card.')}
              {!good && libraryLacks && lacksSecond > 0 && ` ${plural(lacksSecond, 'second copy is', 'second copies are')} missing too.`}
            </p>
            <Places run={run} />
          </div>
        </div>
        <Numbers run={run} />
        {error && <p role="alert" className="mt-3 text-[12.5px] text-error">{error}</p>}
        <div className="mt-4 flex flex-wrap items-center gap-2">
          {canRetry && (
            <Button variant="primary" className="!px-4 !py-1.5 !text-[13px]" disabled={off} onClick={onRetry}>
              {failed > 0 ? 'Retry failed' : `Make ${plural(lacksSecond, 'missing second copy', 'missing second copies')}`}
            </Button>
          )}
          {!good && libraryLacks && <Button variant={canRetry ? 'default' : 'primary'} className="!px-4 !py-1.5 !text-[13px]" disabled={off} onClick={onReadAgain}>Read this folder again</Button>}
          <Link to="/objects" className={`inline-flex items-center rounded border px-3 py-1.5 text-[13px] leading-[1.4] transition-colors ${good ? 'border-accent bg-accent font-semibold text-surface hover:border-accent-hover hover:bg-accent-hover' : 'border-border text-content-secondary hover:bg-surface-hover'}`}>
            Open Objects
          </Link>
          {onAnother && <Button className="!px-3 !py-1.5 !text-[13px]" disabled={busy} onClick={onAnother}>Import another folder</Button>}
          {run.finishedAt && <span className="ml-auto text-[12px] tabular-nums text-content-faint">Finished {formatTimestamp(run.finishedAt)}</span>}
        </div>
        {locked && !good && <p className="mt-2 text-[12px] text-content-faint">Another import is running. When it is done, this one can go on.</p>}
      </Card>

      {failed > 0 && <Failures run={run} total={failed} retried={retried && !busy} />}
      {s && s.followUpErrors.length > 0 && (
        <Card className="!px-6" title="After the copy" subtitle="What did not go as planned. The copied files are not affected.">
          <ul className="flex flex-col gap-1 text-[12px] text-warning">
            {s.followUpErrors.map((e, n) => (
              <li key={n} className="break-words">
                {e}
                {NO_SET.test(e) && <> <Link to="/excluded" className="text-accent hover:underline">Show and correct</Link></>}
              </li>
            ))}
          </ul>
        </Card>
      )}
      {s && s.lightsWithoutCalibration.length > 0 && <Uncalibrated sets={s.lightsWithoutCalibration} />}
      <LeftOut run={run} summary={s} />
    </div>
  );
}

/** The one remark with a page of its own; the texts are `import::follow_up`'s. Without a match only the link is missing. */
const NO_SET = /in no frame set/;

/** Said beside the yes: frames that stay on the card alone are the ones a wipe would lose. */
function notCopied(s: ImportSummary | null): string {
  const n = s ? s.skippedReview + s.skippedUnticked : 0;
  return n > 0 ? ` ${plural(n, 'other frame')} of this folder ${n === 1 ? 'was' : 'were'} left out and ${n === 1 ? 'is' : 'are'} not in the library.` : '';
}

function Places({ run }: { run: ImportRun }) {
  const places: [string, string | null][] = [['From', run.sourcePath], ['Library', run.libraryPath], ['Second copy', run.secondCopyPath]];
  return (
    <dl className="mt-3 grid grid-cols-[auto_1fr] gap-x-3.5 gap-y-1 text-[12px]">
      {places.filter(([, path]) => path !== null).map(([label, path]) => (
        <Fragment key={label}>
          <dt className="text-content-faint">{label}</dt>
          <dd className="break-all font-mono text-[11.5px] text-content">{path}</dd>
        </Fragment>
      ))}
    </dl>
  );
}

function answer(run: ImportRun): string {
  const { selected, copied } = run.counts;
  const s = run.summary;
  if (s?.allVerified) {
    // Files that were there before were compared, not copied.
    const [one, many, what] = s.adopted > 0 ? ['is', 'are', 'in the library and checked'] : ['was', 'were', 'copied and checked'];
    return `Yes, ${selected === 1 ? `the selected file ${one}` : `all ${count(selected)} selected files ${many}`} ${what}${run.secondCopyPath ? ', and so are the second copies' : ''}`;
  }
  // Never "No. 3 of 278", which reads as a number.
  const stopped = run.status === 'cancelled' ? 'No, the import was cancelled and ' : 'No, ';
  const left = filesLeft(run);
  if (left > 0) {
    return copied === 0
      ? `${stopped}${selected === 1 ? 'the selected file was not' : `none of the ${count(selected)} selected files were`} copied`
      : `${stopped}${count(left)} of ${plural(selected, 'selected file')} ${left === 1 ? 'is' : 'are'} missing`;
  }
  const second = secondMissing(run);
  if (second > 0) return `${stopped}the library has every file, but ${plural(second, 'second copy is', 'second copies are')} missing`;
  return `${stopped}not every file was checked`;
}

function Numbers({ run }: { run: ImportRun }) {
  const s = run.summary;
  const skipped = s ? s.skippedKnown + s.skippedUnticked + s.skippedReview : 0;
  const cells: [string, number, string, string?][] = [
    ['In the library', run.counts.copied, 'text-content', s ? formatSize(s.bytes) : undefined],
    ...(s && s.adopted > 0 ? [['Already there', s.adopted, 'text-content', 'of these'] as [string, number, string, string]] : []),
    ['Left out', skipped, 'text-content'],
    ['Failed', run.counts.failed, run.counts.failed > 0 ? 'text-error' : 'text-content'],
    ...(run.secondCopyPath ? [['Second copies', run.counts.secondCopied, 'text-content', `of ${count(run.counts.copied)}`] as [string, number, string, string]] : []),
  ];
  return (
    <dl className="mt-4 flex flex-wrap gap-x-10 gap-y-2 border-t border-line pt-3.5">
      {cells.map(([label, n, tone, sub]) => (
        <div key={label} className="flex flex-col">
          <dt className="text-[12px] text-content-faint">{label}</dt>
          <dd className={`text-[18px] font-semibold leading-tight tabular-nums ${tone}`}>
            {count(n)}{sub && n > 0 && <span className="ml-1.5 text-[12px] font-normal text-content-muted">{sub}</span>}
          </dd>
        </div>
      ))}
    </dl>
  );
}

function Failures({ run, total, retried }: { run: ImportRun; total: number; retried: boolean }) {
  const { failures, loading, error } = useImportFailures(run);
  return (
    <Card className="!px-6" title="Failed" subtitle={retried ? `Tried again, ${plural(total, 'file')} still failed` : plural(total, 'file')}>
      {error ? <p role="alert" className="text-[12px] text-error">The list could not be loaded: {error}</p>
        : loading ? <p className="text-[12px] text-content-faint">Loading…</p>
          : (
            <ul className="flex max-h-[260px] flex-col gap-2 overflow-auto text-[12px]">
              {failures.map((f) => (
                <li key={`${f.id}-${f.second}`}>
                  <span className="block break-all font-mono text-[11.5px] text-content">{f.relPath}</span>
                  <span className="text-error">{f.second && 'Second copy: '}{f.error}</span>
                </li>
              ))}
              {failures.length < total && <li className="text-content-faint">and {count(total - failures.length)} more</li>}
            </ul>
          )}
      <p className="mt-3 text-[12px] text-content-muted">
        Retry helps when a drive, a connection or another program was the cause.{run.counts.failed > 0 && ' For a file that has changed, read the folder again; what was copied is not copied twice.'}
      </p>
    </Card>
  );
}

const MISSING = { flat: 'flats', dark: 'darks' } as const;

function Uncalibrated({ sets }: { sets: ImportUncalibratedLights[] }) {
  return (
    <Card className="!px-6" title="Lights still without calibration" subtitle="Import the missing frames later and they are matched then.">
      <ul className="text-[12px]">
        {sets.map((l) => (
          <li key={`${l.frameSetId}-${l.filter}`} className="flex items-center gap-3 border-t border-line-soft py-1.5 first:border-t-0">
            <Link to={`/objects/${l.frameSetId}?tab=calibration`} className="min-w-0 flex-1 truncate font-semibold text-accent hover:underline">{l.name}</Link>
            <span className="w-[80px] shrink-0 truncate text-content-muted">{l.filter && <><FilterDot filter={l.filter} />{l.filter}</>}</span>
            <span className="w-[80px] shrink-0 text-right tabular-nums text-content-muted">{plural(l.lights, 'light')}</span>
            <span className="w-[130px] shrink-0 text-warning">no {l.missing.map((m) => MISSING[m]).join(' or ')}</span>
          </li>
        ))}
      </ul>
    </Card>
  );
}

/** Every file of the source that is not in the library, with the reason. */
function LeftOut({ run, summary }: { run: ImportRun; summary: ImportSummary | null }) {
  const reasons: [number, ReactNode][] = summary ? [
    [summary.skippedKnown, 'you already have'],
    [summary.skippedReview, 'still needed review or could not be read'],
    [summary.skippedUnticked, 'unticked by you'],
  ] : [];
  const shown = reasons.filter(([n]) => n > 0);
  const others = Object.keys(run.otherFiles).length > 0 || run.sourceErrors.length > 0;
  if (shown.length === 0 && !others) return null;
  return (
    <Card className="!px-6" title="Left out">
      <div className="flex flex-col gap-2 text-[12px] text-content-muted">
        {shown.length > 0 && (
          <ul className="flex flex-col gap-0.5">
            {shown.map(([n, why], k) => <li key={k}><span className="font-semibold tabular-nums text-content">{plural(n, 'frame')}</span> {why}</li>)}
          </ul>
        )}
        <NotFrames run={run} />
      </div>
    </Card>
  );
}
