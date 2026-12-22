import { PauseCircle } from 'lucide-react';
import type { ImportRun } from '../../types/import';
import { Button, Card, ProgressBar } from '../ui';
import { count, plural } from './importFormat';
import { filesLeft, onlySecondLeft, stoppedText } from './runState';

/** An import that stopped part-way: what is done, what is left, and Resume. */
export function InterruptedView({ run, busy, error, onResume, onAnother, onEnd }: {
  run: ImportRun;
  busy: boolean;
  error: string | null;
  onResume: () => void;
  /** Absent among the past imports. */
  onAnother?: () => void;
  /** End it as it is: for a second drive that never comes back. */
  onEnd: () => void;
}) {
  const left = filesLeft(run);
  const { copied, selected, failed, secondCopied, secondToCopy, toCatalog } = run.counts;
  const second = onlySecondLeft(run);
  const percent = second ? (secondCopied / Math.max(1, copied)) * 100 : selected > 0 ? (copied / selected) * 100 : 0;
  return (
    <Card className="mx-auto w-full max-w-[720px] !px-6 !py-5">
      <div className="flex gap-3">
        <PauseCircle size={26} className="mt-0.5 shrink-0 text-warning" />
        <div className="min-w-0 flex-1">
          <h3 className="text-[18px] font-semibold leading-snug text-content">
            {second ? `${left === 0 ? 'The library is complete, ' : ''}${plural(secondToCopy, 'second copy is', 'second copies are')} missing` : `This import ${stoppedText(run)}`}
          </h3>
          <p className="mt-1 text-[12.5px] text-content-muted">
            {second
              ? `${count(copied)} of ${plural(selected, 'file')} are in the library and checked${toCatalog === 0 ? ', and in the catalog' : ''}. ${left === 0 ? 'The card is not needed any more. ' : ''}Resume makes only the missing second copies${toCatalog > 0 ? ' and adds the files to the catalog' : ''}.`
              : left > 0
              ? `${count(copied)} of ${plural(selected, 'file')} are copied and checked. Resume copies only the rest.`
              : `All ${plural(copied, 'file')} are copied and checked. Resume does the rest: the catalog, the objects and their calibration. It does not need the source.`}
            {failed > 0 && ` ${plural(failed, 'file')} failed; you can try ${failed === 1 ? 'it' : 'them'} again when the rest is done.`}
          </p>
          <ProgressBar percent={percent} className="mt-4 !h-2" />
          {run.error && !error && <p className="mt-3 text-[12.5px] text-warning">{run.error}</p>}
          <dl className="mt-4 grid grid-cols-[auto_1fr] gap-x-3.5 gap-y-1 text-[12px]">
            <dt className="text-content-faint">From</dt>
            <dd className="break-all font-mono text-[11.5px] text-content">{run.sourcePath}</dd>
            <dt className="text-content-faint">To</dt>
            <dd className="break-all font-mono text-[11.5px] text-content">{run.libraryPath}</dd>
            {run.secondCopyPath && <>
              <dt className="text-content-faint">Second copy</dt>
              <dd className="break-all font-mono text-[11.5px] text-content">{run.secondCopyPath}</dd>
            </>}
          </dl>
          {(second || left > 0) && !run.error && !error && <p className="mt-2 text-[12px] text-content-faint">{second ? 'Make sure the drive for the second copy is connected before you resume.' : 'Make sure both folders are connected before you resume.'}</p>}
          {error && <p role="alert" className="mt-3 text-[12.5px] text-error">{error}</p>}
          <div className="mt-4 flex flex-wrap gap-2">
            <Button variant="primary" className="!px-4 !py-1.5 !text-[13px]" disabled={busy} onClick={onResume}>
              {second ? `Resume, ${plural(secondToCopy, 'second copy', 'second copies')} left` : left > 0 ? `Resume, ${plural(left, 'file')} left` : 'Resume'}
            </Button>
            {onAnother && <Button className="!px-3 !py-1.5 !text-[13px]" disabled={busy} onClick={onAnother}>Import another folder</Button>}
            {second && <Button className="!px-3 !py-1.5 !text-[13px]" disabled={busy} title="They can still be made later, from Past imports." onClick={onEnd}>End without them</Button>}
          </div>
        </div>
      </div>
    </Card>
  );
}
