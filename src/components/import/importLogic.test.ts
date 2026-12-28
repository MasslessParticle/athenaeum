import { describe, expect, it } from 'vitest';
import { makeItem, makeRun } from '../../test/importBackend';
import type { ImportGroup, ImportPlanPage } from '../../types/import';
import { addSample, corrections, folderTree, localTime, reviewSentences, secondsLeft, splitName, type ByteSample } from './importFormat';
import { EMPTY_VIEW, followPlan, frameKey, groupKey, selectionTargets, selectRow, type RowRef } from './planView';
import { landingRun, modeOf } from './runState';

const group = (id: string, count: number, over: Partial<ImportGroup> = {}): ImportGroup => ({
  id, section: 'new', night: 'n1', target: 'M 31', frameType: 'Light', filter: 'Ha', count, selectedCount: count, tickableCount: count, knownKinds: ['new'], totalExposure: 0, totalBytes: 0, ...over,
});
const plan = (...groups: ImportGroup[]) => ({ groups }) as ImportPlanPage;
const rows: RowRef[] = [
  { key: 'g:a', groupId: 'a', itemId: null }, { key: 'f:1', groupId: 'a', itemId: 1 }, { key: 'f:2', groupId: 'a', itemId: 2 },
  { key: 'g:b', groupId: 'b', itemId: null },
];

it('keeps the end of a long file name, where the frames differ', () => {
  expect(splitName('light_0001.fit')).toEqual(['light_0001.fit', '']);
  const [start, end] = splitName('Light_NGC2244_120.0s_Bin1_OIII_0024.fit');
  expect(start + end).toBe('Light_NGC2244_120.0s_Bin1_OIII_0024.fit');
  expect(end).toBe('III_0024.fit');
});

describe('selection', () => {
  it('covers whole closed groups and only the frames passed over in an open one', () => {
    const from = selectRow(EMPTY_VIEW, 'f:2', 'only', rows);
    expect([...selectRow(from, 'g:b', 'range', rows).selected]).toEqual(['f:2', 'g:b']);
    const up = selectRow(selectRow(EMPTY_VIEW, 'f:1', 'only', rows), 'g:a', 'range', rows);
    expect([...up.selected]).toEqual(['f:1']);
  });

  it('counts a frame inside a selected group once', () => {
    const view = { ...EMPTY_VIEW, selected: new Set(['g:a', 'f:1', 'f:9']) };
    expect(selectionTargets(view, [group('a', 2)], (id) => (id === 1 ? 'a' : 'b'))).toEqual({
      targets: [{ groupId: 'a' }, { itemIds: [9] }], count: 3,
    });
  });
});

describe('followPlan', () => {
  const edit = { kind: 'edit', target: { groupId: 'a' }, edit: { target: 'M 33' } } as const;
  const view = { ...EMPTY_VIEW, open: new Map([['a', true]]), selected: new Set([groupKey('a')]), cursor: groupKey('a') };

  it('moves an open, selected group to its new id', () => {
    const next = followPlan(view, plan(group('a', 2)), plan(group('c', 2, { target: 'M 33' })), edit, () => null);
    expect(next.open.get('c')).toBe(true);
    expect([...next.selected]).toEqual(['g:c']);
    expect(next.cursor).toBe('g:c');
  });

  it('never selects frames nobody chose when the group joins another', () => {
    const before = plan(group('a', 2), group('b', 5, { target: 'M 33' }));
    const after = plan(group('b', 7, { target: 'M 33' }));
    expect([...followPlan(view, before, after, edit, () => null).selected]).toEqual([]);
    expect([...followPlan(view, before, after, edit, () => [makeItem(1), makeItem(2)]).selected]).toEqual([frameKey(1), frameKey(2)]);
  });
});

describe('time left', () => {
  const run = (rate: number, seconds: number) => {
    let s: ByteSample[] = [];
    for (let t = 0; t <= seconds; t += 1) s = addSample(s, { at: t * 1000, bytes: t * rate });
    return s;
  };
  it('says nothing before it has seen enough, then follows the speed', () => {
    expect(secondsLeft(run(100, 3), 10_000)).toBeNull();
    expect(secondsLeft(run(100, 20), 10_000)).toBeCloseTo(80, 0);
  });
});

describe('where the page lands', () => {
  it('puts a running import first, then a newer plan, then an interrupted one', () => {
    const stopped = makeRun(1, 'interrupted');
    expect(landingRun([makeRun(3, 'ready'), makeRun(2, 'copying'), stopped], null)?.id).toBe(2);
    expect(landingRun([makeRun(3, 'ready'), stopped], null)?.id).toBe(3);
    expect(landingRun([makeRun(3, 'done'), stopped], null)?.id).toBe(1);
    expect(landingRun([makeRun(3, 'done')], 3)).toBeNull();
  });
  it('treats a reading that was interrupted as a folder to read again', () => {
    expect(modeOf(makeRun(1, 'interrupted', { startedAt: null }))).toBe('setup');
  });
});

describe('words and values', () => {
  it('shows a correction with what the header said', () => {
    expect(corrections(makeItem(1, { editFilter: 'OIII' }))).toEqual([
      expect.objectContaining({ field: 'filter', was: 'Ha', now: 'OIII', confirmed: false }),
    ]);
  });
  it('gives every review reason a sentence', () => {
    for (const reason of ['no_type', 'type_conflict', 'no_target', 'no_date', 'unreadable', 'possible_duplicate'] as const) {
      const said = reviewSentences(makeItem(1, { reviewReasons: [reason], suggestedType: 'Flat' })).join(' ');
      expect(said.length).toBeGreaterThan(10);
      expect(said).not.toMatch(/[_!]/);
    }
  });
  it('shows the time at the telescope', () => {
    expect(localTime(makeItem(1), 'America/Denver')).toContain('2026-11-13 20:00');
  });
  it('nests folders and adds up their frames', () => {
    const tree = folderTree([
      { path: 'Lights/M 31/Ha', count: 2, bytes: 2, exists: true }, { path: 'Lights/M 31/L', count: 3, bytes: 3, exists: false },
    ]);
    expect(tree).toHaveLength(1);
    expect(tree[0]).toMatchObject({ name: 'Lights', count: 5 });
    expect(tree[0].children[0].children.map((c) => c.exists)).toEqual([true, false]);
  });
});
