// Which import the page shows, and in which of its forms.
import type { ImportRun, ImportRunStatus } from '../../types/import';
import { count, plural } from './importFormat';

/** How far a stopped import came, to follow "This import". */
export const stoppedText = (r: ImportRun): string =>
  onlySecondLeft(r) ? `stopped with ${plural(r.counts.secondToCopy, 'second copy', 'second copies')} left`
    : filesLeft(r) > 0 ? `stopped with ${plural(filesLeft(r), 'file')} left` : 'stopped after the copy, before it was finished';

export type ImportMode = 'setup' | 'running' | 'interrupted' | 'summary';

export const isActive = (s: ImportRunStatus): boolean =>
  s === 'scanning' || s === 'copying' || s === 'cataloging' || s === 'following_up';

/** The import went past its review: there is something copied, or it at least tried. */
export const hasStarted = (r: ImportRun): boolean => r.startedAt !== null || r.summary !== null || r.counts.copied > 0;

export const isResumable = (r: ImportRun): boolean => r.status === 'interrupted' && hasStarted(r);

export function modeOf(run: ImportRun | null): ImportMode {
  if (!run || run.status === 'scanning' || run.status === 'ready') return 'setup';
  if (isActive(run.status)) return 'running';
  if (!hasStarted(run)) return 'setup';
  return run.status === 'interrupted' ? 'interrupted' : 'summary';
}

/**
 * The run to land on. A running one first; then a plan under review that is newer than anything interrupted; then an
 * interrupted import; then the last one, unless its summary was put away. `runs` is newest first.
 */
export function landingRun(runs: ImportRun[], dismissedId: number | null): ImportRun | null {
  const running = runs.find((r) => isActive(r.status));
  if (running) return running;
  const newest = runs[0];
  if (!newest) return null;
  if (newest.status === 'ready') return newest;
  return runs.find(isResumable) ?? (newest.id === dismissedId ? null : newest);
}

export const filesLeft = (r: ImportRun): number => Math.max(0, r.counts.selected - r.counts.copied);

/** Imports that are over or stopped, for the list of past ones. */
export const pastRuns = (runs: ImportRun[]): ImportRun[] => runs.filter((r) => hasStarted(r) && !isActive(r.status));

/** Files the library has and the second folder has not: failed there, or not made yet. */
export const secondMissing = (r: ImportRun): number => r.counts.secondFailed + r.counts.secondToCopy;

/** The library got what it can get; what is left to copy are second copies, which do not need the source. */
export const onlySecondLeft = (r: ImportRun): boolean => r.counts.toCopy === 0 && r.counts.secondToCopy > 0;

/** What an import that stopped or ended has still to do, in a few words; `null` when nothing is open. */
export function openWork(r: ImportRun): string | null {
  // `toCopy` leaves out what a cancel left on the card.
  const uncopied = filesLeft(r) - r.counts.failed;
  const parts = [
    uncopied > 0 && `${plural(uncopied, 'file')} not copied`,
    r.counts.failed > 0 && `${count(r.counts.failed)} failed`,
    secondMissing(r) > 0 && `${plural(secondMissing(r), 'second copy', 'second copies')} missing`,
    r.status === 'interrupted' && r.counts.toCopy === 0 && r.counts.toCatalog > 0 && 'not in the catalog yet',
  ].filter(Boolean);
  return parts.length > 0 ? parts.join(', ') : null;
}
