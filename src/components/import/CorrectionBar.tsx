import { useId, useState, type FormEvent } from 'react';
import type { ImageType } from '../../types/models';
import type { ImportEdit } from '../../types/import';
import type { ImportReviewApi } from '../../hooks/useImportReview';
import { Button, Select, TextInput } from '../ui';
import { plural, TYPES, typeName } from './importFormat';

/** What can be done with the selected frames, and the form that corrects them. */
export function CorrectionBar({ review }: { review: ImportReviewApi }) {
  const { selection, correcting } = review;
  return (
    <div className="border-t border-border bg-table-group px-4 py-2 text-[12px]" role="region" aria-label="Selected frames">
      <div className="flex flex-wrap items-center gap-2">
        <span className="mr-auto font-semibold tabular-nums text-content">{plural(selection.count, 'frame')} selected</span>
        <Button aria-expanded={correcting} onClick={() => review.setCorrecting(!correcting)}>Correct…</Button>
        <Button onClick={() => void review.editSelection({ selected: true })}>Tick</Button>
        <Button onClick={() => void review.editSelection({ selected: false })}>Untick</Button>
        <Button variant="link" onClick={review.clear}>Clear</Button>
      </div>
      {correcting && <CorrectionForm review={review} />}
    </div>
  );
}

const BLANK = { type: '', target: '', filter: '', camera: '' };

function CorrectionForm({ review }: { review: ImportReviewApi }) {
  const [draft, setDraft] = useState(BLANK);
  const [saving, setSaving] = useState(false);
  const id = useId();
  const { selection, groups } = review;
  // "Set the target" opens the form on the target, everything else on its first field.
  const forTarget = review.detail?.reviewReasons.includes('no_target') ?? false;
  const names = (of: (string | null)[]) => [...new Set(of.filter((v): v is string => !!v))].sort((a, b) => a.localeCompare(b));
  const cameras = names([...review.pages.values()].flatMap((p) => p.items.map((i) => i.editInstrume ?? i.instrume)));

  const send = async (edit: ImportEdit) => {
    setSaving(true);
    const ok = await review.editSelection(edit);
    setSaving(false);
    if (ok) review.setCorrecting(false);
  };
  const edit: ImportEdit = {
    ...(draft.type && { frameType: draft.type as ImageType }),
    ...(draft.target.trim() && { target: draft.target.trim() }),
    ...(draft.filter.trim() && { filter: draft.filter.trim() }),
    ...(draft.camera.trim() && { camera: draft.camera.trim() }),
  };
  const nothing = Object.keys(edit).length === 0;
  const submit = (e: FormEvent) => { e.preventDefault(); if (!nothing) void send(edit); };

  const text = (key: 'target' | 'filter' | 'camera', label: string, known: string[]) => (
    <label className="flex min-w-0 flex-col gap-0.5">
      <span className="text-content-faint">{label}</span>
      <TextInput
        autoFocus={key === 'target' && forTarget}
        className="w-full"
        placeholder="No change"
        list={`${id}-${key}`}
        value={draft[key]}
        onChange={(e) => setDraft({ ...draft, [key]: e.target.value })}
      />
      <datalist id={`${id}-${key}`}>{known.map((v) => <option key={v} value={v} />)}</datalist>
    </label>
  );

  return (
    <form
      onSubmit={submit}
      onKeyDown={(e) => { if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); review.setCorrecting(false); } }}
      className="mt-2 flex flex-col gap-2"
    >
      <div className="grid grid-cols-2 gap-x-3 gap-y-2">
        <label className="flex min-w-0 flex-col gap-0.5">
          <span className="text-content-faint">Type</span>
          <Select autoFocus={!forTarget} className="w-full" value={draft.type} onChange={(e) => setDraft({ ...draft, type: e.target.value })}>
            <option value="">No change</option>
            {TYPES.map((t) => <option key={t} value={t}>{typeName(t)}</option>)}
          </Select>
        </label>
        {text('target', 'Target', names(groups.map((g) => g.target)))}
        {text('filter', 'Filter', names(groups.map((g) => g.filter)))}
        {text('camera', 'Camera', cameras)}
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Button type="submit" variant="primary" disabled={nothing || saving}>Correct {plural(selection.count, 'frame')}</Button>
        <Button disabled={saving} onClick={() => void send({ frameType: null, target: null, filter: null, camera: null })}>Put back the header values</Button>
        <span className="min-w-[180px] flex-1 text-content-faint">Corrections are saved in the catalog, not in the files.</span>
      </div>
    </form>
  );
}
