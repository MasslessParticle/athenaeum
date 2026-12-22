import { useCallback, useState } from 'react';
import { AlertTriangle, FolderOpen, RotateCw } from 'lucide-react';
import type { ImportProgressEvent, ImportRun, ImportScanStep } from '../../types/import';
import { useFolderChoice } from '../../hooks/useFolderChoice';
import { FolderBrowserModal } from '../FolderBrowserModal';
import { Button, Card, ProgressBar, Select } from '../ui';
import { count, errorText, plural, timeZones } from './importFormat';

/** Left panel: the folder to import from, how its reading goes, and what was found in it. */
export function SourcePanel({ run, progress, cancelling, busy, timeZone, zoneError, onScan, onCancel, onTimeZone, className = '' }: {
  run: ImportRun | null;
  progress: ImportProgressEvent | null;
  cancelling: boolean;
  busy: boolean;
  /** The zone chosen, `null` = the computer's. */
  timeZone: string | null;
  zoneError: string | null;
  onScan: (path: string) => void;
  onCancel: () => void;
  onTimeZone: (zone: string | null) => void;
  className?: string;
}) {
  const [pickError, setPickError] = useState<string | null>(null);
  const onPickError = useCallback((err: unknown) => setPickError(`The folder dialog could not be opened: ${errorText(err)}`), []);
  const choose = useCallback((path: string) => { setPickError(null); onScan(path); }, [onScan]);
  const folder = useFolderChoice(choose, onPickError);
  const scanning = run?.status === 'scanning';
  const read = run?.status === 'ready';
  const stopped = run && !scanning && !read ? run : null;

  return (
    <Card title="Source" className={`flex min-h-0 flex-col overflow-auto ${className}`}>
      {/* Above the other panels (a narrow page) the parts lie side by side, so the frames keep the height. */}
      <div className={`gap-3 text-[12px] text-content-muted ${read ? 'grid grid-cols-[minmax(0,1.3fr)_minmax(0,1fr)_minmax(0,1.3fr)] gap-x-6 [@container_(min-width:920px)]:flex [@container_(min-width:920px)]:flex-col' : 'flex flex-col'}`}>
        <div className="flex min-w-0 flex-col gap-3">
          {run ? (
            <p className="break-all font-mono text-[11.5px] leading-[1.45] text-content" title={run.sourcePath}>{run.sourcePath}</p>
          ) : (
            <p>Choose the folder with your night: a memory card, a drive or a network folder. Its subfolders are read too.</p>
          )}

          {!scanning && (
            <div className="flex flex-wrap gap-2">
              <Button variant={run ? 'default' : 'primary'} disabled={busy} onClick={() => void folder.choose()}>
                <FolderOpen size={13} /> {run ? 'Choose another folder' : 'Choose folder'}
              </Button>
              {run && (
                <Button disabled={busy} onClick={() => onScan(run.sourcePath)}>
                  <RotateCw size={12} /> Read again
                </Button>
              )}
            </div>
          )}
          {!run && <p className="text-content-faint">Reading starts at once. It only reads the file headers; nothing is copied yet.</p>}
          {pickError && <p role="alert" className="text-error">{pickError}</p>}
        </div>

        {scanning && <Reading progress={progress} cancelling={cancelling} onCancel={onCancel} />}
        {stopped && <Stopped run={stopped} />}
        {read && (
          <>
            <Found run={run} />
            <TimeZone run={run} zone={timeZone} error={zoneError} onChange={onTimeZone} />
            <div className="col-span-3 empty:hidden"><NotFrames run={run} /></div>
          </>
        )}
      </div>
      <FolderBrowserModal {...folder.browser} scope="scan" title="Folder to import from" />
    </Card>
  );
}

const STEP: Record<ImportScanStep, string> = {
  listing: 'Looking for frames…',
  reading: 'Reading the headers…',
  comparing: 'Comparing with your catalog…',
};

function Reading({ progress, cancelling, onCancel }: { progress: ImportProgressEvent | null; cancelling: boolean; onCancel: () => void }) {
  const known = progress !== null && progress.total > 0;
  const step = progress?.step ?? null;
  return (
    <div className="flex flex-col gap-1.5">
      <p aria-live="polite" className="font-semibold text-content">{cancelling ? 'Stopping…' : step ? STEP[step] : 'Reading the folder…'}</p>
      <ProgressBar percent={known ? (progress.current / progress.total) * 100 : 0} />
      <p className="h-4 tabular-nums">
        {progress && (known ? `${count(progress.current)} of ${count(progress.total)} files` : `${plural(progress.current, 'file')} so far`)}
      </p>
      <p className="h-4 truncate font-mono text-[11px] text-content-faint" title={progress?.currentFile ?? undefined}>{progress?.currentFile ?? ''}</p>
      <p>Only the file headers are read. Nothing is copied yet.</p>
      <div><Button disabled={cancelling} onClick={onCancel}>Cancel</Button></div>
    </div>
  );
}

function Stopped({ run }: { run: ImportRun }) {
  if (run.status === 'failed') {
    return <p role="alert" className="text-error">The folder could not be read{run.error ? `: ${run.error}` : '.'}</p>;
  }
  return <p>{run.status === 'cancelled' ? 'Reading was cancelled.' : 'Reading stopped before it was done.'} Nothing was copied.</p>;
}

function Found({ run }: { run: ImportRun }) {
  const { found, known, needsReview } = run.counts;
  if (found === 0) {
    return (
      <div>
        <p className="text-[13px] font-semibold text-content">No frames found</p>
        <p>There is no FITS or XISF file in this folder or its subfolders.</p>
      </div>
    );
  }
  const lines: [string, number, string][] = [
    ['New', found - known - needsReview, 'text-success'],
    ['Need review', needsReview, needsReview > 0 ? 'text-warning' : 'text-content-muted'],
    ['Already have', known, 'text-content-muted'],
  ];
  return (
    <div>
      <p className="mb-1.5 text-[18px] font-semibold leading-none text-content">
        {count(found)} <span className="text-[12px] font-normal text-content-muted">{found === 1 ? 'frame' : 'frames'} found</span>
      </p>
      <dl className="grid max-w-[220px] grid-cols-[1fr_auto] gap-x-4 gap-y-0.5">
        {lines.map(([label, n, tone]) => (
          <div key={label} className="contents">
            <dt>{label}</dt>
            <dd className={`text-right font-semibold tabular-nums ${tone}`}>{count(n)}</dd>
          </div>
        ))}
      </dl>
    </div>
  );
}

function TimeZone({ run, zone, error, onChange }: { run: ImportRun; zone: string | null; error: string | null; onChange: (zone: string | null) => void }) {
  const computer = run.computerTimeZone;
  return (
    <label className="flex flex-col gap-1">
      <span className="font-semibold text-content">Time zone of the nights</span>
      <Select value={zone ?? ''} onChange={(e) => onChange(e.target.value || null)} className="w-full min-w-0 max-w-[280px]">
        <option value="">{computer ? `${computer.replace(/_/g, ' ')} (this computer)` : 'Choose a time zone'}</option>
        {timeZones(zone).map((z) => <option key={z} value={z}>{z.replace(/_/g, ' ')}</option>)}
      </Select>
      <span className="text-content-faint">A night runs from noon to noon and is named after its evening.</span>
      {!computer && !zone && (
        <span className="text-warning">The computer’s time zone could not be read, so some frames may have no night. Choose the zone you were in.</span>
      )}
      {error && <span role="alert" className="text-error">{error}</span>}
    </label>
  );
}

/** What is not on the frames list: other kinds of files, and what could not be opened. */
export function NotFrames({ run }: { run: ImportRun }) {
  const others = Object.entries(run.otherFiles).sort((a, b) => b[1] - a[1]);
  const total = others.reduce((n, [, c]) => n + c, 0);
  if (total === 0 && run.sourceErrors.length === 0) return null;
  return (
    <div className="flex flex-col gap-2">
      {total > 0 && (
        <p>
          <span className="font-semibold text-content">{plural(total, 'other file')}</span> left alone:{' '}
          {others.map(([ext, n]) => `${count(n)} ${ext ? `.${ext}` : 'without extension'}`).join(', ')}
        </p>
      )}
      {run.sourceErrors.length > 0 && (
        <details open={run.sourceErrors.length <= 3}>
          <summary className="cursor-pointer text-warning">
            <AlertTriangle size={12} className="mr-1 inline align-[-1px]" />
            {plural(run.sourceErrors.length, 'file or folder', 'files or folders')} could not be read
          </summary>
          <ul className="mt-1 flex max-h-[180px] flex-col gap-1.5 overflow-auto">
            {run.sourceErrors.map((e) => (
              <li key={e.path}>
                <span className="block break-all font-mono text-[11px] text-content">{e.path}</span>
                <span className="text-content-faint">{e.error}</span>
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}
