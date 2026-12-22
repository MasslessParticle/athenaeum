// Which import the page shows, and in which of its forms.
import type { ImportRun, ImportRunStatus } from '../../types/import';
import { plural } from './importFormat';

/** How far a stopped import came, to follow "This import". */
export const stoppedText = (r: ImportRun): string =>
  filesLeft(r) > 0 ? `stopped with ${plural(filesLeft(r), 'file')} left` : 'stopped after the copy, before it was finished';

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
