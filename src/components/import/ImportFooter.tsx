import { AlertCircle } from 'lucide-react';
import type { ImportPlanPage, ImportRun } from '../../types/import';
import { Button } from '../ui';
import { formatSize, plural } from './importFormat';

/** The one primary action of the plan, with what stands in its way beside it. */
export function ImportFooter({ run, overview, updating, starting, error, onImport }: {
  run: ImportRun | null;
  overview: ImportPlanPage | null;
  /** Edits are still on their way, so the numbers are about to change. */
  updating: boolean;
  starting: boolean;
  error: string | null;
  onImport: () => void;
}) {
  const plan = run?.status === 'ready' ? overview : null;
  const selected = plan?.run.counts.selected ?? 0;
  const review = plan?.run.counts.needsReview ?? 0;
  const bytes = plan?.folders.reduce((n, f) => n + f.bytes, 0) ?? 0;
  const blockers = plan?.blockers ?? [];
  const ready = plan !== null && blockers.length === 0;
  const waiting = run?.status === 'scanning' ? 'The import can start when the folder has been read.' : !run ? 'Choose the folder to import from first.' : null;
  return (
    <div className="mt-3 flex shrink-0 items-center gap-4 rounded-lg border border-line bg-surface-elevated px-4 py-2.5">
      <div className="min-w-0 flex-1 text-[12.5px]" aria-live="polite">
        {error && <p role="alert" className="text-error">{error}</p>}
        {blockers.length > 0 && (
          <ul aria-label="Why the import cannot start" className="flex flex-col gap-0.5">
            {blockers.map((b) => (
              <li key={b} className="flex items-start gap-1.5 text-warning"><AlertCircle size={14} className="mt-[2px] shrink-0" /><span className="min-w-0 break-words">{b}</span></li>
            ))}
          </ul>
        )}
        {ready && !error && (
          <p className="text-content-muted">
            {review > 0 ? `${plural(review, 'frame')} in review will be left out. ` : ''}The originals stay where they are and are never changed.
          </p>
        )}
        {waiting && !error && <p className="text-content-faint">{waiting}</p>}
      </div>
      <Button variant="primary" className="!px-5 !py-2 !text-[14px]" disabled={!ready || updating || starting} onClick={onImport}>
        {starting ? 'Starting…' : selected > 0 ? `Import ${plural(selected, 'frame')}, ${formatSize(bytes)}` : 'Import'}
      </Button>
    </div>
  );
}
