import type { ReactNode } from 'react';
import { Loader2, X } from 'lucide-react';
import type { ImportEdit, ImportItem } from '../../types/import';
import { useImportPreview } from '../../hooks/useImportPreview';
import { Button, KV } from '../ui';
import { corrections, effectiveType, formatExposure, formatSize, localTime, typeName, type CorrectionField } from './importFormat';

/** The frame under the cursor: its stretched preview beside the values the plan uses. */
export function FrameDetails({ runId, item, zone, small, onEdit, onClose }: {
  runId: number;
  item: ImportItem;
  zone: string | null;
  /** The correction form is open above it: leave the list some rows. */
  small: boolean;
  onEdit: (edit: ImportEdit) => void;
  onClose: () => void;
}) {
  const unreadable = item.reviewReasons.includes('unreadable');
  const preview = useImportPreview(unreadable ? null : runId, unreadable ? null : item.id);
  const changed = new Map(corrections(item).map((c) => [c.field, c]));
  const value = (field: CorrectionField, now: string | null): ReactNode => {
    const c = changed.get(field);
    if (!c) return now;
    return (
      <span>
        <span className={c.confirmed ? '' : 'font-semibold text-info'}>{now}</span>
        <span className="text-content-faint">{c.confirmed ? ' (confirmed by you)' : ` (was ${c.was})`}</span>
        <Button variant="link" size="sm" aria-label={`Put back the ${c.label.toLowerCase()}`} onClick={() => onEdit({ [field]: null })}>Put back</Button>
      </span>
    );
  };
  const temperature = item.setTemp ?? item.ccdTemp;
  const rows: [string, ReactNode][] = [
    ['Type', value('frameType', effectiveType(item) && typeName(effectiveType(item)))],
    ['Target', value('target', item.editObject ?? item.object)],
    ['Filter', value('filter', item.editFilter ?? item.filter)],
    ['Camera', value('camera', item.editInstrume ?? item.instrume)],
    ['Telescope', item.telescop],
    ['Exposure', formatExposure(item.exptime)],
    ['Gain, offset', [item.gain, item.offset].filter((v) => v !== null).join(', ')],
    ['Binning', item.binning],
    ['Temperature', temperature === null ? null : `${temperature.toFixed(1)} °C`],
    ['Taken', localTime(item, zone)],
    ['Night', item.night],
    ['Size', formatSize(item.size)],
    ['Goes to', item.destRel && <span className="break-all font-mono text-[11px]">{item.destRel}</span>],
  ];
  return (
    <section aria-label={`Details of ${item.fileName}`} className={`flex ${small ? 'h-[150px]' : 'max-h-[42%] min-h-[180px]'} shrink-0 gap-3 border-t border-border bg-surface px-4 py-2.5 text-[12px]`}>
      <div className="flex w-[38%] max-w-[300px] shrink-0 items-center justify-center overflow-hidden rounded border border-line bg-surface-elevated">
        {preview.url ? (
          <img src={preview.url} alt={`Preview of ${item.fileName}`} className="max-h-full max-w-full object-contain" />
        ) : preview.error ? (
          <span role="alert" className="p-2 text-center text-error">No preview: {preview.error}</span>
        ) : unreadable ? (
          <span className="p-2 text-center text-content-faint">No preview: the file cannot be read</span>
        ) : (
          <span className="inline-flex items-center gap-1.5 p-2 text-content-faint"><Loader2 size={13} className="animate-spin" /> Preview</span>
        )}
      </div>
      <div className="flex min-w-0 flex-1 flex-col">
        <div className="mb-1.5 flex items-start gap-2">
          <h3 className="min-w-0 flex-1 truncate font-mono text-[11.5px] text-content" title={item.sourcePath}>{item.fileName}</h3>
          <Button size="sm" aria-label="Close the details" onClick={onClose}><X size={12} /></Button>
        </div>
        <div className="min-h-0 flex-1 overflow-auto">
          <KV items={rows.filter(([, v]) => v !== null && v !== '')} />
        </div>
      </div>
    </section>
  );
}
