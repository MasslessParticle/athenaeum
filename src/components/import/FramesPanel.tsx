import { useEffect, useRef, type KeyboardEvent, type MouseEvent, type ReactNode } from 'react';
import { ChevronDown, ChevronRight } from 'lucide-react';
import type { ImportEdit, ImportGroup, ImportItem } from '../../types/import';
import type { ImageType } from '../../types/models';
import type { ImportReviewApi } from '../../hooks/useImportReview';
import { PAGE_SIZE } from '../../hooks/useImportPages';
import { Checkbox } from '../settings/Checkbox';
import { Button, Card, Chip, FilterDot, Select } from '../ui';
import { CorrectionBar } from './CorrectionBar';
import { FrameDetails } from './FrameDetails';
import {
  canBeTicked, corrections, count, effectiveType, formatExposure, formatTotalExposure, groupTitle, KNOWN_HELP, KNOWN_LABEL,
  localTime, plural, reviewSentences, splitName, typeName, typePlural, TYPES, typeWithArticle,
} from './importFormat';
import { frameKey, groupKey } from './planView';

/** Middle panel: the frames by night, target, type and filter, with what needs an answer on top. */
export function FramesPanel({ review, zone, runId, className = '' }: {
  review: ImportReviewApi;
  /** The zone the nights are counted in. */
  zone: string | null;
  runId: number;
  className?: string;
}) {
  const { groups, plan, view, rows } = review;
  const list = useRef<HTMLDivElement>(null);
  const overview = plan.overview;
  const inReview = groups.filter((g) => g.section === 'review');
  const fresh = groups.filter((g) => g.section === 'new');
  const known = groups.filter((g) => g.section === 'known');
  const total = (of: ImportGroup[]) => of.reduce((n, g) => n + g.count, 0);

  // After an answer or an arrow key the keyboard stays in the list, also when the focused button left with its frame.
  const refocus = useRef(false);
  useEffect(() => {
    if (!refocus.current || !view.cursor) return;
    const row = list.current?.querySelector<HTMLElement>(`[data-row="${CSS.escape(view.cursor)}"]`);
    if (!row) return;
    refocus.current = false;
    const at = document.activeElement;
    if (at === document.body || list.current?.contains(at)) row.focus();
  }, [view.cursor, rows]);

  // The details and the form take room from the list: the row they are about stays in sight.
  const withDetails = review.detail !== null && view.selected.size === 1;
  useEffect(() => {
    if (!view.cursor) return;
    list.current?.querySelector(`[data-row="${CSS.escape(view.cursor)}"]`)?.scrollIntoView?.({ block: 'nearest' });
  }, [view.cursor, withDetails, review.correcting]);

  const move = (to: number, extend: boolean) => {
    const row = rows[Math.max(0, Math.min(rows.length - 1, to))];
    if (!row) return;
    refocus.current = true;
    review.select(row.key, extend ? 'range' : 'only');
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const inControl = e.target instanceof Element && e.target.closest('button, input, select, a') !== null;
    const n = rows.findIndex((r) => r.key === view.cursor);
    const row = rows[n];
    const group = row && groups.find((g) => g.id === row.groupId);
    if (e.altKey || (e.key !== 'a' && (e.ctrlKey || e.metaKey))) return;
    switch (e.key) {
      case 'ArrowDown': move(n + 1, e.shiftKey); break;
      case 'ArrowUp': move(n < 0 ? 0 : n - 1, e.shiftKey); break;
      case 'Home': move(0, e.shiftKey); break;
      case 'End': move(rows.length - 1, e.shiftKey); break;
      case 'ArrowRight':
        if (!group || row.itemId !== null) return;
        if (review.isOpen(group)) move(n + 1, false);
        else review.setOpen(group, true);
        break;
      case 'ArrowLeft':
        if (!group) return;
        if (row.itemId !== null) move(rows.findIndex((r) => r.key === groupKey(group.id)), false);
        else review.setOpen(group, false);
        break;
      case 'Enter':
        if (inControl || !group || row.itemId !== null) return;
        review.setOpen(group, !review.isOpen(group));
        break;
      case ' ': {
        if (inControl || !group) return;
        const item = row.itemId === null ? null : review.pages.get(group.id)?.items.find((i) => i.id === row.itemId);
        if (row.itemId === null) { if (group.tickableCount > 0) void review.tickGroup(group); }
        else if (item && canBeTicked(item)) void review.tickItem(item, group.id);
        break;
      }
      case 'a':
        if (inControl || !(e.ctrlKey || e.metaKey) || rows.length === 0) return;
        review.select(rows[0].key, 'only');
        review.select(rows[rows.length - 1].key, 'range');
        break;
      case 'Escape':
        if (view.selected.size === 0) return;
        review.clear();
        break;
      default: return;
    }
    e.preventDefault();
  };

  /** Answer for one frame, then go on to the next one that waits for an answer; a file that cannot be read has none. */
  const answer = (item: ImportItem, edit: ImportEdit) => {
    const n = rows.findIndex((r) => r.key === frameKey(item.id));
    const waiting = new Set(inReview.filter((g) => g.tickableCount > 0).map((g) => g.id));
    const next = [...rows.slice(n + 1), ...rows.slice(0, Math.max(0, n))].find((r) => r.itemId !== null && waiting.has(r.groupId));
    void review.editItems([item.id], edit).then((ok) => {
      if (!ok || !next) return;
      refocus.current = true;
      review.select(next.key, 'only');
    });
  };

  const groupRows = (of: ImportGroup[]) => of.map((g, n) => (
    <GroupRows key={g.id} group={g} review={review} zone={zone} first={n === 0 && view.cursor === null} onAnswer={answer} />
  ));

  return (
    <Card
      flush
      className={`flex min-h-0 flex-col overflow-hidden ${className}`}
      title="Frames"
      subtitle={overview && overview.run.counts.found > 0 && `${count(overview.run.counts.selected)} of ${count(overview.run.counts.found)} ticked`}
    >
      {plan.loadError ? (
        <PanelNote tone="error" action={<Button onClick={plan.reload}>Try again</Button>}>The plan could not be loaded: {plan.loadError}</PanelNote>
      ) : !overview ? (
        <PanelNote>Loading the frames…</PanelNote>
      ) : groups.length === 0 ? (
        <PanelNote>There are no frames in this folder. Choose another one.</PanelNote>
      ) : (
        <div
          ref={list}
          role="treegrid"
          aria-label="Frames to import"
          aria-multiselectable="true"
          onKeyDown={onKeyDown}
          className="min-h-0 flex-1 overflow-auto border-t border-line text-[12px] text-content-muted"
        >
          {/* One box per section: its sticky head leaves with it, instead of lying under the next one's. */}
          {inReview.length > 0 && (
            <div role="rowgroup">
              <SectionHead tone="warning" title="Needs review" count={total(inReview)}>
                These are left out until you answer or tick them.
              </SectionHead>
              {groupRows(inReview)}
            </div>
          )}
          {[...new Set(fresh.map((g) => g.night))].map((night) => {
            const ofNight = fresh.filter((g) => g.night === night);
            return (
              <div key={night ?? 'undated'} role="rowgroup">
                <SectionHead title={night ? `Night ${night}` : 'Night unknown'} count={total(ofNight)} />
                {groupRows(ofNight)}
              </div>
            );
          })}
          {fresh.length === 0 && inReview.length === 0 && <p className="px-4 py-3">Nothing new here.</p>}
          {known.length > 0 && (
            <div role="rowgroup">
              <SectionHead title="You already have these" count={total(known)} open={review.knownOpen} onToggle={() => review.setKnownOpen(!review.knownOpen)}>
                Not copied again unless you tick them.
              </SectionHead>
              {review.knownOpen && groupRows(known)}
            </div>
          )}
        </div>
      )}
      {plan.editError && (
        <p role="alert" className="flex items-center gap-2 border-t border-line px-4 py-2 text-[12px] text-error">
          <span className="min-w-0 flex-1">{plan.editError}</span>
          <Button size="sm" onClick={plan.clearEditError}>Dismiss</Button>
        </p>
      )}
      {review.selection.count > 0 && <CorrectionBar review={review} />}
      {review.detail && withDetails && (
        <FrameDetails runId={runId} item={review.detail} zone={zone} small={review.correcting} onEdit={(edit) => void review.editItems([review.detail!.id], edit)} onClose={review.clear} />
      )}
    </Card>
  );
}

function PanelNote({ children, tone, action }: { children: ReactNode; tone?: 'error'; action?: ReactNode }) {
  return (
    <div className="border-t border-line px-4 py-6 text-center text-[12.5px]">
      <p role={tone === 'error' ? 'alert' : undefined} className={tone === 'error' ? 'text-error' : 'text-content-muted'}>{children}</p>
      {action && <div className="mt-3">{action}</div>}
    </div>
  );
}

function SectionHead({ title, count: n, tone, open, onToggle, children }: {
  title: string;
  count: number;
  tone?: 'warning';
  open?: boolean;
  onToggle?: () => void;
  children?: ReactNode;
}) {
  const heading = <span className={`font-semibold ${tone === 'warning' ? 'text-warning' : 'text-content'}`}>{title}</span>;
  return (
    <div className="sticky top-0 z-10 flex flex-wrap items-baseline gap-x-2 border-b border-line bg-table-head px-4 py-1.5">
      {onToggle ? (
        <button type="button" aria-expanded={open} onClick={onToggle} className="inline-flex items-center gap-1 self-center">
          {open ? <ChevronDown size={13} /> : <ChevronRight size={13} />}{heading}
        </button>
      ) : heading}
      <span className="tabular-nums text-content-faint">{plural(n, 'frame')}</span>
      {children && <span className="text-content-faint">{children}</span>}
    </div>
  );
}

const ROW = 'flex scroll-mt-9 gap-2 border-b border-line-soft px-4 outline-none focus-visible:outline focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent';
const rowTone = (selected: boolean) => (selected ? 'bg-accent/[0.14]' : 'hover:bg-table-row-hover');

/** A click that is for a control of the row, not for the row. */
const own = { onClick: (e: MouseEvent) => e.stopPropagation() };

function GroupRows({ group, review, zone, first, onAnswer }: {
  group: ImportGroup;
  review: ImportReviewApi;
  zone: string | null;
  first: boolean;
  onAnswer: (item: ImportItem, edit: ImportEdit) => void;
}) {
  const key = groupKey(group.id);
  const open = review.isOpen(group);
  const page = review.pages.get(group.id);
  const tick = review.groupTick(group);
  const selected = review.view.selected.has(key);
  const { title, type } = groupTitle(group);
  const name = [title, type, group.filter, group.section === 'known' ? group.night : null].filter(Boolean).join(' ');
  const exposure = group.frameType === 'Bias' ? '' : formatTotalExposure(group.totalExposure);
  const quiet = group.section === 'known';
  const alike = open && page && group.section === 'review' ? sameSuggestion(page.items) : null;
  const select = (e: MouseEvent) => review.select(key, e.shiftKey ? 'range' : e.ctrlKey || e.metaKey ? 'toggle' : 'only');

  return (
    <>
      <div
        role="row"
        aria-level={1}
        aria-expanded={open}
        aria-selected={selected}
        aria-label={name}
        data-row={key}
        tabIndex={review.view.cursor === key || first ? 0 : -1}
        onClick={select}
        onDoubleClick={() => review.setOpen(group, !open)}
        className={`${ROW} min-h-[30px] items-center py-1 cursor-default select-none ${rowTone(selected)}`}
      >
        <span role="gridcell" className="shrink-0" {...own} onDoubleClick={(e) => e.stopPropagation()}>
          <Checkbox size="sm" tabIndex={-1} ariaLabel={`Import ${name}`} disabled={group.tickableCount === 0} checked={tick === 'all'} indeterminate={tick === 'some'} onChange={() => void review.tickGroup(group)} />
        </span>
        <span role="gridcell" className="shrink-0" {...own} onDoubleClick={(e) => e.stopPropagation()}>
          <button type="button" tabIndex={-1} aria-label={`${open ? 'Close' : 'Open'} ${name}`} onClick={() => review.setOpen(group, !open)} className="flex h-5 w-5 items-center justify-center rounded text-content-faint hover:bg-surface-hover hover:text-content">
            {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
          </button>
        </span>
        {/* Without room the type goes on a second line: M 31 lights and M 31 flats must not read the same. */}
        <span role="gridcell" className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-2" title={name}>
          <span className={`max-w-full truncate ${quiet ? 'text-content-muted' : 'font-semibold text-content'}`}>{title}</span>
          {type && <span className="text-content-faint">{type}</span>}
          {quiet && group.night && <span className="text-content-faint">{group.night}</span>}
          {quiet && (
            <span className="text-content-faint" title={group.knownKinds.map((k) => KNOWN_HELP[k]).join('\n')}>
              {group.knownKinds.map((k) => KNOWN_LABEL[k]).join(', ')}
            </span>
          )}
        </span>
        <span role="gridcell" className="w-[56px] shrink-0 truncate" title={group.filter ?? undefined}>
          {group.filter && <><FilterDot filter={group.filter} />{group.filter}</>}
        </span>
        <span role="gridcell" className="w-[58px] shrink-0 text-right tabular-nums">
          {tick === 'some' && <span className="text-content">{count(group.selectedCount)} of </span>}{count(group.count)}
        </span>
        <span role="gridcell" className="w-[66px] shrink-0 text-right tabular-nums text-content-faint">{exposure}</span>
      </div>
      {open && !page && <p className="border-b border-line-soft py-1.5 pl-[68px] text-content-faint">Loading…</p>}
      {open && page?.error && (
        <p role="alert" className="flex items-center gap-2 border-b border-line-soft py-1.5 pl-[68px] pr-4 text-error">
          <span className="min-w-0 flex-1">These frames could not be loaded: {page.error}</span>
          <Button size="sm" onClick={() => review.retry(group.id)}>Try again</Button>
        </p>
      )}
      {alike && page && <SameQuestion group={group} review={review} items={page.items} total={page.total} suggested={alike} />}
      {open && page?.items.map((item) => (
        <FrameRow key={item.id} item={item} group={group} review={review} zone={zone} quiet={!!alike} onAnswer={(edit) => onAnswer(item, edit)} />
      ))}
      {open && page && page.total > PAGE_SIZE && (
        <div className="flex items-center gap-2 border-b border-line-soft py-1.5 pl-[68px] pr-4 tabular-nums">
          <span className="flex-1 text-content-faint">
            {count(page.offset + 1)} to {count(page.offset + page.items.length)} of {count(page.total)}
          </span>
          <Button size="sm" disabled={page.offset === 0} onClick={() => review.goTo(group.id, Math.max(0, page.offset - PAGE_SIZE))}>Previous {PAGE_SIZE}</Button>
          <Button size="sm" disabled={page.offset + page.items.length >= page.total} onClick={() => review.goTo(group.id, page.offset + PAGE_SIZE)}>Next {PAGE_SIZE}</Button>
        </div>
      )}
    </>
  );
}

/** The type suggested for every one of these frames, when there are several and that is what each of them asks. */
function sameSuggestion(items: ImportItem[]): ImageType | null {
  const suggested = items[0]?.suggestedType ?? null;
  const same = items.length > 1
    && items.every((i) => i.suggestedType === suggested && i.reviewReasons.some((r) => r === 'type_conflict' || r === 'no_type'));
  return same ? suggested : null;
}

/** One answer for a whole group whose frames all ask the same: 300 flats in a folder of lights are not 300 clicks. */
function SameQuestion({ group, review, items, total, suggested }: { group: ImportGroup; review: ImportReviewApi; items: ImportItem[]; total: number; suggested: ImageType }) {
  // Frames of other pages were not looked at, so they are not answered for.
  const all = items.length === total;
  const answer = (edit: ImportEdit) => void (all ? review.plan.edit([{ groupId: group.id }], edit) : review.editItems(items.map((i) => i.id), edit));
  return (
    <div className="flex flex-wrap items-center gap-1.5 border-b border-line-soft bg-warning/[0.06] py-1.5 pl-[68px] pr-4">
      <span className="mr-1 text-content-secondary">{all ? `All ${count(total)} ask the same.` : `The ${count(items.length)} shown ask the same.`}</span>
      <Button size="sm" variant="primary" onClick={() => answer({ frameType: suggested })}>They are {typePlural(suggested).toLowerCase()}</Button>
      {group.frameType && <Button size="sm" onClick={() => answer({ frameType: group.frameType })}>Keep {typePlural(group.frameType).toLowerCase()}</Button>}
    </div>
  );
}

function FrameRow({ item, group, review, zone, quiet, onAnswer }: {
  item: ImportItem;
  group: ImportGroup;
  review: ImportReviewApi;
  zone: string | null;
  /** The group has one answer for all: the frame's own steps back. */
  quiet: boolean;
  onAnswer: (edit: ImportEdit) => void;
}) {
  const key = frameKey(item.id);
  const selected = review.view.selected.has(key);
  const tickable = canBeTicked(item);
  const changed = corrections(item).filter((c) => !c.confirmed);
  const waits = group.section === 'review';
  const [start, end] = splitName(item.fileName);
  const folder = item.relPath.slice(0, Math.max(0, item.relPath.length - item.fileName.length - 1));
  const select = (e: MouseEvent) => review.select(key, e.shiftKey ? 'range' : e.ctrlKey || e.metaKey ? 'toggle' : 'only');
  return (
    <div
      role="row"
      aria-level={2}
      aria-selected={selected}
      aria-label={item.fileName}
      data-row={key}
      tabIndex={review.view.cursor === key ? 0 : -1}
      onClick={select}
      className={`${ROW} cursor-default select-none ${waits ? 'flex-wrap items-baseline gap-y-0 py-1.5' : 'h-[26px] items-center'} ${rowTone(selected)} ${item.known === 'new' ? '' : 'text-content-faint'}`}
    >
      <span role="gridcell" className="ml-[28px] shrink-0" {...own}>
        <Checkbox size="sm" tabIndex={-1} ariaLabel={`Import ${item.fileName}`} disabled={!tickable} checked={tickable && review.itemTick(item, group.id)} onChange={() => void review.tickItem(item, group.id)} />
      </span>
      <span role="gridcell" className="min-w-0 flex-1">
        {/* Without room for some of the folder it wraps out of sight. */}
        <span className="flex h-[18px] min-w-0 flex-wrap items-baseline gap-x-2 overflow-hidden">
          <span className="flex min-w-0 max-w-full font-mono text-[11.5px]" title={item.relPath}><span className="truncate">{start}</span><span className="shrink-0">{end}</span></span>
          {waits && folder && <span className="min-w-0 flex-1 basis-[72px] truncate text-[11px] text-content-faint" title={folder}>in {folder}</span>}
        </span>
      </span>
      {changed.length > 0 && (
        <span role="gridcell" className="shrink-0">
          <Chip tone="info" title={changed.map((c) => `${c.label}: ${c.now} (was ${c.was})`).join('\n')}>Corrected</Chip>
        </span>
      )}
      {group.knownKinds.length > 1 && (
        <span role="gridcell" className="shrink-0"><Chip tone="mute" title={KNOWN_HELP[item.known]}>{KNOWN_LABEL[item.known]}</Chip></span>
      )}
      <span role="gridcell" className="w-[58px] shrink-0 text-right text-[11.5px] tabular-nums text-content-faint">{localTime(item, zone)?.slice(11) ?? ''}</span>
      <span role="gridcell" className="w-[56px] shrink-0 text-right text-[11.5px] tabular-nums text-content-faint">{formatExposure(item.exptime)}</span>
      {waits && <Questions item={item} quiet={quiet} onAnswer={onAnswer} onCorrect={() => review.correct(key)} />}
    </div>
  );
}

/** Why the frame waits, in words, and the answers that settle it with one click. */
function Questions({ item, quiet, onAnswer, onCorrect }: { item: ImportItem; quiet: boolean; onAnswer: (edit: ImportEdit) => void; onCorrect: () => void }) {
  const has = (r: ImportItem['reviewReasons'][number]) => item.reviewReasons.includes(r);
  const type = effectiveType(item);
  const asksType = has('type_conflict') || has('no_type');
  return (
    <span role="gridcell" className="mt-0.5 block basis-full pl-[50px]">
      {reviewSentences(item).map((s) => <span key={s} className="block text-content-secondary">{s}</span>)}
      {!has('unreadable') && (
        <span className="mt-1 flex w-fit flex-wrap items-center gap-1.5" {...own}>
          {asksType && item.suggestedType && (
            <Button size="sm" variant={quiet ? 'default' : 'primary'} onClick={() => onAnswer({ frameType: item.suggestedType })}>It is {typeWithArticle(item.suggestedType)}</Button>
          )}
          {has('type_conflict') && type && (
            <Button size="sm" onClick={() => onAnswer({ frameType: type })}>Keep {typeName(type)}</Button>
          )}
          {asksType && !item.suggestedType && (
            <Select
              aria-label={`Type of ${item.fileName}`}
              value=""
              onChange={(e) => { const chosen = TYPES.find((t) => t === e.target.value); if (chosen) onAnswer({ frameType: chosen }); }}
            >
              <option value="">Choose the type</option>
              {TYPES.map((t) => <option key={t} value={t}>{typeName(t)}</option>)}
            </Select>
          )}
          {has('no_target') && !asksType && <Button size="sm" variant="primary" onClick={onCorrect}>Set the target</Button>}
          {!asksType && <Button size="sm" onClick={() => onAnswer({ selected: true })}>Import anyway</Button>}
        </span>
      )}
    </span>
  );
}
