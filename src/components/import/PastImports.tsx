import { useMemo } from 'react';
import { Link, useNavigate } from 'react-router-dom';
import type { ImportRun } from '../../types/import';
import { formatTimestamp } from '../../utils/dateFormatting';
import { Card, Chip, EmptyState, type ChipTone } from '../ui';
import { count, formatSize, plural } from './importFormat';
import { openWork } from './runState';

/** How an import ended, by what it left behind rather than by its status alone. */
function outcome(run: ImportRun): [string, ChipTone] {
  switch (run.status) {
    case 'done': return run.summary?.allVerified ? ['Complete', 'ok'] : ['Files missing', 'warn'];
    case 'cancelled': return ['Cancelled', 'mute'];
    case 'interrupted': return ['Stopped', 'warn'];
    default: return ['Failed', 'err'];
  }
}

/** Every import made so far, newest first; a row opens its summary. */
export function PastImports({ runs }: { runs: ImportRun[] }) {
  const navigate = useNavigate();
  const rows = useMemo(() => runs.map((run) => ({ run, outcome: outcome(run), open: openWork(run) })), [runs]);
  return (
    <Card flush title="Past imports" subtitle={runs.length > 0 ? plural(runs.length, 'import') : undefined} className="mx-auto w-full max-w-[1000px]">
      {rows.length === 0 ? <div className="px-4"><EmptyState>No imports yet. Each one is listed here once it has copied something.</EmptyState></div> : (
        <table className="w-full table-fixed text-[12.5px]">
          <thead>
            <tr className="border-b border-line text-left text-[12px] text-content-faint">
              <th className="w-[160px] py-1.5 pl-4 pr-2 font-medium">Date</th>
              <th className="px-2 py-1.5 font-medium">From</th>
              <th className="w-[130px] px-2 py-1.5 text-right font-medium">Files</th>
              <th className="w-[120px] px-2 py-1.5 font-medium">Outcome</th>
              <th className="w-[230px] py-1.5 pl-2 pr-4 font-medium">Still open</th>
            </tr>
          </thead>
          <tbody>
            {rows.map(({ run, outcome: [label, tone], open }) => {
              const to = `/import?past=${run.id}`;
              return (
                <tr key={run.id} className="cursor-pointer border-b border-line-soft last:border-b-0 hover:bg-surface-hover" onClick={() => navigate(to)}>
                  <td className="py-1.5 pl-4 pr-2 tabular-nums">
                    <Link to={to} onClick={(e) => e.stopPropagation()} className="text-content hover:underline">{formatTimestamp(run.startedAt ?? run.createdAt)}</Link>
                  </td>
                  <td className="truncate px-2 py-1.5 font-mono text-[11.5px] text-content-muted" title={run.sourcePath}>{run.sourcePath}</td>
                  <td className="whitespace-nowrap px-2 py-1.5 text-right tabular-nums text-content">
                    {count(run.counts.copied)}{run.summary && run.summary.bytes > 0 && <span className="ml-1.5 text-content-faint">{formatSize(run.summary.bytes)}</span>}
                  </td>
                  <td className="px-2 py-1.5"><Chip tone={tone}>{label}</Chip></td>
                  <td className="truncate py-1.5 pl-2 pr-4 text-content-muted" title={open ?? undefined}>{open ?? 'Nothing'}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      )}
    </Card>
  );
}
