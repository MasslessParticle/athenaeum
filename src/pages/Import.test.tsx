import { StrictMode } from 'react';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ImportItem, ImportRun, ImportRunStatus, ImportSummary } from '../types/import';
import { deferred, ImportBackend, makeCounts, makeItem, makeRun } from '../test/importBackend';
import { NavHistoryProvider } from '../contexts/NavHistoryContext';
import Import from './Import';

vi.mock('../api');

let backend: ImportBackend;

beforeEach(() => {
  localStorage.clear();
  URL.createObjectURL = vi.fn(() => 'blob:preview');
  URL.revokeObjectURL = vi.fn();
  // jsdom has neither.
  Element.prototype.scrollIntoView = vi.fn();
  vi.stubGlobal('CSS', { escape: (s: string) => s.replace(/["\\]/g, '\\$&') });
  backend = new ImportBackend();
  backend.install();
});
afterEach(() => { cleanup(); vi.clearAllMocks(); vi.unstubAllGlobals(); });

const page = (strict = false) => {
  const tree = <MemoryRouter><NavHistoryProvider><Import /></NavHistoryProvider></MemoryRouter>;
  return render(strict ? <StrictMode>{tree}</StrictMode> : tree);
};
const review = (items: ImportItem[]) => { backend.items = items; backend.runs = [makeRun(1, 'ready')]; };
const row = (name: string | RegExp) => screen.findByRole('row', { name });
const box = (name: string) => screen.findByRole('checkbox', { name });
const button = (name: string | RegExp) => screen.findByRole('button', { name });
const edits = () => backend.calls('edit_import_items');

const summary = (over: Partial<ImportSummary> = {}): ImportSummary => ({
  copied: 5, adopted: 0, skippedKnown: 0, skippedUnticked: 0, skippedReview: 0, failed: 0, bytes: 250_000_000,
  secondCopied: 0, secondFailed: 0, allVerified: true, lightsWithoutCalibration: [], followUpErrors: [], ...over,
});
const counts = (over: Partial<ImportRun['counts']> = {}) => makeCounts({ found: 5, selected: 5, copied: 5, ...over });

const conflict = (id: number): ImportItem => makeItem(id, {
  fileName: `odd_${id}.fit`, relPath: `Flat/odd_${id}.fit`, suggestedType: 'Flat', reviewReasons: ['type_conflict'], selected: false, exptime: 2,
});

describe('review', () => {
  it('takes the suggestion with one click and imports the frame as what it is', async () => {
    review([makeItem(1), conflict(2)]);
    page();
    expect(await screen.findByText(/The header says Light, the file or folder name says Flat/)).toBeTruthy();
    expect(await button('Import 1 frame, 50 MB')).toBeTruthy();
    fireEvent.click(await button('It is a flat'));
    expect(await button('Import 2 frames, 100 MB')).toBeTruthy();
    expect(edits()).toEqual([{ runId: 1, itemIds: [2], edit: { frameType: 'Flat' } }]);
    expect(screen.queryByText('Needs review')).toBeNull();
  });

  it('keeps the header type when the user says so', async () => {
    review([makeItem(1), conflict(2)]);
    page();
    fireEvent.click(await button('Keep Light'));
    await waitFor(() => expect(edits()).toEqual([{ runId: 1, itemIds: [2], edit: { frameType: 'Light' } }]));
    await waitFor(() => expect(screen.queryByText('Needs review')).toBeNull());
  });

  it('answers for a whole group that asks the same', async () => {
    review([conflict(1), conflict(2), conflict(3)]);
    page();
    fireEvent.click(await button('They are flats'));
    await waitFor(() => expect(edits()).toHaveLength(1));
    expect(edits()[0]).toMatchObject({ groupId: expect.any(String), edit: { frameType: 'Flat' } });
    expect(await button('Import 3 frames, 150 MB')).toBeTruthy();
  });

  it('opens the correction form for a light without a target', async () => {
    review([makeItem(1, { object: null, reviewReasons: ['no_target'], selected: false })]);
    page();
    fireEvent.click(await button('Set the target'));
    expect(document.activeElement).toBe(await screen.findByLabelText('Target'));
    fireEvent.change(await screen.findByLabelText('Target'), { target: { value: 'M 33' } });
    fireEvent.click(await button('Correct 1 frame'));
    expect(await row('M 33 Lights Ha')).toBeTruthy();
    expect(edits()[0]).toEqual({ runId: 1, itemIds: [1], edit: { target: 'M 33' } });
  });

  it('goes from an answer to the next question, never to a file that cannot be read', async () => {
    review([
      conflict(1),
      makeItem(2, { imageType: null, object: null, filter: null, night: null, reviewReasons: ['unreadable'], error: 'no END card', selected: false }),
      makeItem(3, { object: null, filter: 'L', reviewReasons: ['no_target'], selected: false }),
    ]);
    page();
    expect((await box('Import Cannot be read') as HTMLInputElement).disabled).toBe(true);
    fireEvent.click(await button('It is a flat'));
    await waitFor(async () => expect((await row('frame_0003.fit')).getAttribute('aria-selected')).toBe('true'));
    expect((await row('frame_0002.fit')).getAttribute('aria-selected')).toBe('false');
    fireEvent.click(await button('Import anyway'));
    expect(await button('Import 2 frames, 100 MB')).toBeTruthy();
    expect((await row('frame_0002.fit')).getAttribute('aria-selected')).toBe('false');
  });
});

describe('ticks', () => {
  it('shows none, some and all, and answers before the backend does', async () => {
    review([makeItem(1), makeItem(2)]);
    page();
    const all = await box('Import M 31 Lights Ha') as HTMLInputElement;
    const mixed = () => all.indeterminate || all.getAttribute('aria-checked') === 'mixed';
    expect(all.checked).toBe(true);
    fireEvent.click(await screen.findByRole('button', { name: 'Open M 31 Lights Ha' }));
    fireEvent.click(await box('Import frame_0001.fit'));
    await waitFor(() => expect(mixed()).toBe(true));
    expect(screen.getByText('1 of 2 ticked')).toBeTruthy();
    fireEvent.click(all);
    await waitFor(() => expect(screen.getByText('2 of 2 ticked')).toBeTruthy());

    const answer = deferred<unknown>();
    backend.routes.edit_import_items = () => answer.promise;
    fireEvent.click(all);
    expect(all.checked).toBe(false);
    expect((await button(/^Import 2 frames/)).hasAttribute('disabled')).toBe(true);
  });

  it('keeps known frames unticked at the bottom, tickable except what Athenaeum made', async () => {
    review([
      makeItem(1),
      makeItem(2, { known: 'in_catalog', selected: false }),
      makeItem(3, { known: 'app_output', selected: false }),
    ]);
    page();
    fireEvent.click(await button(/You already have these/));
    fireEvent.click(await button(/^Open M 31 Lights Ha 2026-11-13/));
    expect((await box('Import frame_0003.fit') as HTMLInputElement).disabled).toBe(true);
    expect(screen.getByText('In the catalog, Made by Athenaeum')).toBeTruthy();
    expect(screen.getByText('In the catalog')).toBeTruthy();
    fireEvent.click(await box('Import frame_0002.fit'));
    expect(await button('Import 2 frames, 100 MB')).toBeTruthy();
    // Everything that can be ticked is: the group reads as full.
    expect((await box('Import M 31 Lights Ha 2026-11-13') as HTMLInputElement).checked).toBe(true);
  });

  it('cannot tick a group of nothing but files Athenaeum made', async () => {
    review([makeItem(1), makeItem(2, { known: 'app_output', selected: false })]);
    page();
    fireEvent.click(await button(/You already have these/));
    expect((await box('Import M 31 Lights Ha 2026-11-13') as HTMLInputElement).disabled).toBe(true);
  });
});

describe('corrections', () => {
  it('corrects a selection, marks it, and puts the header value back', async () => {
    review([makeItem(1), makeItem(2), makeItem(3)]);
    page();
    fireEvent.click(await button('Open M 31 Lights Ha'));
    fireEvent.click(await row('frame_0001.fit'));
    fireEvent.click(await row('frame_0002.fit'), { shiftKey: true });
    expect(await screen.findByText('2 frames selected')).toBeTruthy();
    fireEvent.click(await button('Correct…'));
    fireEvent.change(await screen.findByLabelText('Filter'), { target: { value: 'OIII' } });
    fireEvent.click(await button('Correct 2 frames'));
    expect(await row('M 31 Lights OIII')).toBeTruthy();
    expect(edits()).toEqual([{ runId: 1, itemIds: [1, 2], edit: { filter: 'OIII' } }]);

    fireEvent.click(await button('Open M 31 Lights OIII'));
    fireEvent.click(await row('frame_0001.fit'));
    expect((await screen.findAllByText('Corrected')).length).toBe(2);
    fireEvent.click(await button('Put back the filter'));
    await waitFor(() => expect(edits()[1]).toEqual({ runId: 1, itemIds: [1], edit: { filter: null } }));
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Put back the filter' })).toBeNull());
  });

  it('keeps the group open and selected when its own correction renames it', async () => {
    review([makeItem(1), makeItem(2)]);
    page();
    fireEvent.click(await button('Open M 31 Lights Ha'));
    fireEvent.click(await row('M 31 Lights Ha'));
    fireEvent.click(await button('Correct…'));
    fireEvent.change(await screen.findByLabelText('Target'), { target: { value: 'NGC 224' } });
    fireEvent.click(await button('Correct 2 frames'));
    const renamed = await row('NGC 224 Lights Ha');
    expect(renamed.getAttribute('aria-expanded')).toBe('true');
    expect(renamed.getAttribute('aria-selected')).toBe('true');
    expect(await row('frame_0002.fit')).toBeTruthy();
  });

  it('shows a refused correction and reads the plan again', async () => {
    const logged = vi.spyOn(console, 'error').mockImplementation(() => {});
    review([makeItem(1)]);
    backend.routes.edit_import_items = () => Promise.reject('the catalog is locked');
    page();
    await box('Import M 31 Lights Ha');
    const reads = backend.calls('get_import_plan').length;
    fireEvent.click(await box('Import M 31 Lights Ha'));
    expect(await screen.findByText(/the catalog is locked/)).toBeTruthy();
    await waitFor(() => expect(backend.calls('get_import_plan').length).toBeGreaterThan(reads));
    expect((await box('Import M 31 Lights Ha') as HTMLInputElement).checked).toBe(true);
    expect(logged).toHaveBeenCalled();
    logged.mockRestore();
  });

  it('sends edits one after another', async () => {
    review([makeItem(1), makeItem(2, { filter: 'OIII' })]);
    page();
    const first = deferred<unknown>();
    let asked = 0;
    backend.routes.edit_import_items = () => { asked += 1; return asked === 1 ? first.promise : backend.plan(1); };
    fireEvent.click(await box('Import M 31 Lights Ha'));
    fireEvent.click(await box('Import M 31 Lights OIII'));
    await act(async () => { await Promise.resolve(); });
    expect(asked).toBe(1);
    await act(async () => { first.resolve(backend.plan(1)); });
    await waitFor(() => expect(asked).toBe(2));
  });

  it('drops the answer to an edit of a plan that was replaced meanwhile', async () => {
    review([makeItem(1)]);
    page();
    const late = deferred<unknown>();
    const stale = backend.plan(1);
    backend.routes.edit_import_items = () => late.promise;
    fireEvent.click(await box('Import M 31 Lights Ha'));
    backend.items = [makeItem(9, { object: 'M 42' })];
    backend.runs = [makeRun(2, 'ready')];
    // The new plan is held back, so an old answer taken for it would stay on screen.
    const fresh = deferred<unknown>();
    backend.routes.get_import_plan = () => fresh.promise;
    act(() => backend.emit('import-complete', { runId: 2, status: 'ready' }));
    await waitFor(() => expect(screen.queryByRole('row', { name: 'M 31 Lights Ha' })).toBeNull());
    await act(async () => { late.resolve(stale); });
    expect(screen.queryByRole('row', { name: 'M 31 Lights Ha' })).toBeNull();
    await act(async () => { delete backend.routes.get_import_plan; fresh.resolve(backend.plan(2)); });
    expect(await row('M 42 Lights Ha')).toBeTruthy();
  });
});

it('works by keyboard: arrows move, right opens, space ticks', async () => {
  review([makeItem(1), makeItem(2)]);
  page();
  const group = await row('M 31 Lights Ha');
  group.focus();
  fireEvent.click(group);
  fireEvent.keyDown(group, { key: 'ArrowRight' });
  await row('frame_0001.fit');
  fireEvent.keyDown(document.activeElement!, { key: 'ArrowDown' });
  await waitFor(() => expect(document.activeElement?.getAttribute('aria-label')).toBe('frame_0001.fit'));
  fireEvent.keyDown(document.activeElement!, { key: ' ' });
  await waitFor(() => expect(edits()).toEqual([{ runId: 1, itemIds: [1], edit: { selected: false } }]));
});

it('says why the import cannot start, beside the button that waits', async () => {
  review([makeItem(1)]);
  backend.blockers = ['Choose a library folder.'];
  page();
  const why = await screen.findByRole('list', { name: 'Why the import cannot start' });
  expect(within(why).getByText('Choose a library folder.')).toBeTruthy();
  expect((await button(/^Import 1 frame/)).hasAttribute('disabled')).toBe(true);
});

it('shows a refused folder template at its field and keeps what was typed', async () => {
  const logged = vi.spyOn(console, 'error').mockImplementation(() => {});
  review([makeItem(1)]);
  backend.routes.set_import_options = () => Promise.reject('Folder template "Lights/{x}": {x} is not a known token');
  page();
  fireEvent.click(await button(/How folders are named/));
  const field = await screen.findByLabelText('Lights') as HTMLInputElement;
  fireEvent.change(field, { target: { value: 'Lights/{x}' } });
  fireEvent.keyDown(field, { key: 'Enter' });
  fireEvent.blur(field);
  expect(await screen.findByText(/is not a known token/)).toBeTruthy();
  expect(field.value).toBe('Lights/{x}');
  expect(field.getAttribute('aria-invalid')).toBe('true');
  expect(backend.calls('set_import_options')).toHaveLength(1);
  logged.mockRestore();
});

it('goes from the button through progress to the summary by events', async () => {
  review([makeItem(1), makeItem(2)]);
  backend.routes.start_import = () => {
    backend.runs = [makeRun(1, 'copying', { counts: counts({ found: 2, selected: 2, copied: 0 }) })];
    return backend.runs[0];
  };
  page();
  fireEvent.click(await button('Import 2 frames, 100 MB'));
  expect(await screen.findByText('Importing 2 frames')).toBeTruthy();
  act(() => backend.emit('import-progress', {
    runId: 1, phase: 'copying', current: 1, total: 2, bytesDone: 50_000_000, bytesTotal: 100_000_000, currentFile: 'Light/frame_0002.fit',
  }));
  expect(await screen.findByText('Light/frame_0002.fit')).toBeTruthy();
  // Another run's events are not this one's.
  act(() => backend.emit('import-progress', { runId: 7, phase: 'copying', current: 9, total: 9, bytesDone: 1, bytesTotal: 1, currentFile: 'other.fit' }));
  expect(screen.queryByText('other.fit')).toBeNull();
  backend.runs = [makeRun(1, 'done', { counts: counts({ found: 2, selected: 2, copied: 2 }), summary: summary({ copied: 2 }) })];
  act(() => backend.emit('import-complete', { runId: 1, status: 'done' }));
  expect(await screen.findByText('Yes, all 2 selected files were copied and checked')).toBeTruthy();
  // A progress event that trails the end changes nothing.
  act(() => backend.emit('import-progress', { runId: 1, phase: 'copying', current: 2, total: 2, bytesDone: 1, bytesTotal: 1, currentFile: 'late.fit' }));
  expect(screen.queryByText('Importing 2 frames')).toBeNull();
});

it('stays on the summary when the end overtakes the answer to the start', async () => {
  review([makeItem(1)]);
  const answer = deferred<ImportRun>();
  backend.routes.start_import = () => answer.promise;
  page();
  fireEvent.click(await button('Import 1 frame, 50 MB'));
  await waitFor(() => expect(backend.calls('start_import')).toHaveLength(1));
  backend.runs = [makeRun(1, 'done', { counts: counts({ found: 1, selected: 1, copied: 1 }), summary: summary() })];
  act(() => backend.emit('import-complete', { runId: 1, status: 'done' }));
  await act(async () => { answer.resolve(makeRun(1, 'copying')); });
  expect(await screen.findByText('Yes, the selected file was copied and checked')).toBeTruthy();
});

describe('summary', () => {
  it('says no first, names each failed file with its reason, and retries only those', async () => {
    backend.items = [makeItem(1), makeItem(2, { copyStatus: 'failed', error: 'The file has changed since the review.' })];
    backend.runs = [makeRun(1, 'done', { counts: counts({ found: 2, selected: 2, copied: 1, failed: 1 }), summary: summary({ copied: 1, failed: 1, allVerified: false }) })];
    backend.routes.resume_import = () => backend.runs[0];
    page();
    expect(await screen.findByText('No, 1 of 2 selected files is missing')).toBeTruthy();
    expect(await screen.findByText('The file has changed since the review.')).toBeTruthy();
    fireEvent.click(await button('Retry failed'));
    await waitFor(() => expect(backend.calls('resume_import')).toEqual([{ runId: 1, retryFailed: true }]));
    // It failed again: said, and the way that does help is at hand.
    expect(await screen.findByText('Tried again, 1 file still failed')).toBeTruthy();
    fireEvent.click(await button('Read this folder again'));
    await waitFor(() => expect(backend.calls('scan_import_source')).toHaveLength(1));
    expect(backend.calls('get_import_plan').filter((c) => c.failedOnly)).toEqual([{ runId: 1, groupId: null, offset: 0, limit: 200, failedOnly: true }]);
  });

  it('says beside the yes what is not in the library, and which files were there before', async () => {
    backend.runs = [makeRun(1, 'done', { counts: counts({ found: 8 }), summary: summary({ adopted: 2, skippedReview: 1, skippedUnticked: 2 }) })];
    page();
    expect(await screen.findByText('Yes, all 5 selected files are in the library and checked')).toBeTruthy();
    expect(screen.getByText(/3 other frames of this folder were left out and are not in the library/)).toBeTruthy();
    expect(screen.getByText('Already there').parentElement?.textContent).toBe('Already there2of these');
  });

  it('links lights without calibration to their object, and stays away once another folder is asked for', async () => {
    backend.runs = [makeRun(1, 'done', {
      counts: counts(),
      summary: summary({ lightsWithoutCalibration: [{ frameSetId: 12, name: 'M 31', filter: 'Ha', lights: 5, missing: ['flat', 'dark'] }] }),
    })];
    const { unmount } = page();
    expect((await screen.findByRole('link', { name: 'M 31' })).getAttribute('href')).toContain('12');
    expect(screen.getByText('no flats or darks')).toBeTruthy();
    fireEvent.click(await button('Import another folder'));
    expect(await button('Choose folder')).toBeTruthy();
    unmount();
    page();
    expect(await button('Choose folder')).toBeTruthy();
  });
});

it('offers an interrupted import before anything else and resumes it', async () => {
  backend.runs = [makeRun(1, 'interrupted', { counts: counts({ copied: 2 }) })];
  backend.routes.resume_import = () => makeRun(1, 'copying', { counts: counts({ copied: 2 }) });
  page();
  expect(await screen.findByText('This import stopped with 3 files left')).toBeTruthy();
  fireEvent.click(await button('Resume, 3 files left'));
  expect(await screen.findByText('Importing 5 frames')).toBeTruthy();
  expect(backend.calls('resume_import')).toEqual([{ runId: 1, retryFailed: false }]);
});

it('does not ask for the source when an import stopped after the copy', async () => {
  backend.runs = [makeRun(1, 'interrupted', { counts: counts() })];
  page();
  expect(await screen.findByText('This import stopped after the copy, before it was finished')).toBeTruthy();
  expect(screen.getByText(/All 5 files are copied and checked.*does not need the source/)).toBeTruthy();
  expect(screen.queryByText(/Make sure both folders are connected/)).toBeNull();
  expect(await button('Resume')).toBeTruthy();
  fireEvent.click(await button('Import another folder'));
  expect(await screen.findByText(/An earlier import stopped after the copy, before it was finished/)).toBeTruthy();
});

it('says what the steps after the copy are at, and that the files are safe by then', async () => {
  backend.runs = [makeRun(1, 'following_up', { counts: counts() })];
  page();
  expect(await screen.findByText(/The files are copied; what is left does not need the source/)).toBeTruthy();
  act(() => backend.emit('import-progress', {
    runId: 1, phase: 'following_up', step: null, current: 1, total: 2, bytesDone: 9, bytesTotal: 9, currentFile: 'Matching calibration: M 31',
  }));
  expect(screen.getByText('Matching calibration: M 31')).toBeTruthy();
  // Two frame sets, not two files.
  expect(screen.getByText('1').parentElement?.textContent).toBe('1 of 2');
  fireEvent.click(await button('Cancel the rest'));
  expect(await screen.findByText('Stopping the import…')).toBeTruthy();
  expect(backend.calls('cancel_import')).toHaveLength(1);
});

it('keeps the answer about the copy when a later step did not go as planned', async () => {
  backend.runs = [makeRun(1, 'done', {
    counts: counts(),
    summary: summary({ followUpErrors: ['1 light is in no frame set: it has no usable coordinates or no date.', 'Not done because the import was cancelled: analyzing the lights.'] }),
  })];
  page();
  expect(await screen.findByText(/Yes, all 5 selected files/)).toBeTruthy();
  expect(screen.getByText(/The copied files are not affected/)).toBeTruthy();
  const links = screen.getAllByRole('link', { name: 'Show and correct' });
  expect(links.map((l) => l.getAttribute('href'))).toEqual(['/excluded']);
});

it('calls a folder that was imported before done, not blocked', async () => {
  review([makeItem(1, { known: 'imported_before', selected: false })]);
  backend.blockers = ['No frames are ticked.'];
  page();
  expect(await screen.findByText('Nothing to import: you already have every frame of this folder.')).toBeTruthy();
  expect(screen.queryByText('No frames are ticked.')).toBeNull();
  expect((await button('Import') as HTMLButtonElement).disabled).toBe(true);
});

it('says in words what the reading is at, and counts without a total while it looks for frames', async () => {
  backend.runs = [makeRun(1, 'scanning')];
  page();
  expect(await screen.findByText('Reading the folder…')).toBeTruthy();
  const at = (step: 'listing' | 'reading' | 'comparing', current: number, total: number) => act(() => backend.emit('import-progress', {
    runId: 1, phase: 'scanning', step, current, total, bytesDone: 0, bytesTotal: 0, currentFile: null,
  }));
  at('listing', 1200, 0);
  expect(screen.getByText('Looking for frames…')).toBeTruthy();
  expect(screen.getByText('1,200 files so far')).toBeTruthy();
  at('reading', 30, 3000);
  expect(screen.getByText('Reading the headers…')).toBeTruthy();
  expect(screen.getByText('30 of 3,000 files')).toBeTruthy();
  at('comparing', 3000, 3000);
  expect(screen.getByText('Comparing with your catalog…')).toBeTruthy();
});

it('admits that Athenaeum does not answer while an import runs', async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  try {
    backend.runs = [makeRun(1, 'copying', { counts: counts({ copied: 2 }) })];
    page();
    expect(await screen.findByText(/The import goes on/)).toBeTruthy();
    const quiet = vi.spyOn(console, 'error').mockImplementation(() => {});
    backend.routes.list_imports = () => { throw new Error('HTTP 502'); };
    await act(async () => { await vi.advanceTimersByTimeAsync(5_000); });
    expect(await screen.findByText(/Athenaeum does not answer/)).toBeTruthy();
    expect(screen.queryByText(/The import goes on/)).toBeNull();
    backend.routes.list_imports = () => [makeRun(1, 'interrupted', { counts: counts({ copied: 2 }) })];
    await act(async () => { await vi.advanceTimersByTimeAsync(5_000); });
    expect(await screen.findByText('This import stopped with 3 files left')).toBeTruthy();
    quiet.mockRestore();
  } finally {
    vi.useRealTimers();
  }
});

describe('a reloaded window lands where the import is', () => {
  const lands: [ImportRunStatus, Partial<ImportRun>, RegExp][] = [
    ['scanning', {}, /Reading the folder/],
    ['ready', {}, /1 of 1 ticked/],
    ['copying', { counts: counts() }, /Importing 5 frames/],
    ['cataloging', { counts: counts() }, /^Adding to the catalog…$/],
    ['following_up', { counts: counts() }, /^Grouping lights, matching calibration and analyzing…$/],
    ['done', { counts: counts(), summary: summary() }, /Yes, all 5 selected files/],
    ['cancelled', { counts: counts({ copied: 2 }), summary: summary({ allVerified: false }) }, /No, the import was cancelled and 3 of 5 selected files are missing/],
    ['failed', { counts: counts({ copied: 0 }), error: 'The library folder is gone' }, /The library folder is gone/],
    ['interrupted', { counts: counts({ copied: 2 }) }, /This import stopped with 3 files left/],
  ];
  it.each(lands)('%s', async (status, over, text) => {
    backend.items = [makeItem(1)];
    backend.runs = [makeRun(1, status, over)];
    page();
    expect(await screen.findByText(text)).toBeTruthy();
  });

  it('says so when the imports cannot be loaded, and tries again', async () => {
    const logged = vi.spyOn(console, 'error').mockImplementation(() => {});
    backend.routes.list_imports = () => Promise.reject('no connection');
    page();
    expect(await screen.findByText(/The imports could not be loaded: no connection/)).toBeTruthy();
    delete backend.routes.list_imports;
    fireEvent.click(await button('Try again'));
    expect(await button('Choose folder')).toBeTruthy();
    logged.mockRestore();
  });
});

it('asks for pages only in a plan of 10 000 frames', async () => {
  review(Array.from({ length: 10_000 }, (_, n) => makeItem(n + 1)));
  page();
  expect(await screen.findByText('10,000 of 10,000 ticked')).toBeTruthy();
  // Closed groups fetch nothing.
  expect(backend.calls('get_import_plan').every((c) => c.limit === 0)).toBe(true);
  fireEvent.click(await button('Open M 31 Lights Ha'));
  await row('frame_0100.fit');
  expect(screen.getAllByRole('row')).toHaveLength(101);
  fireEvent.click(await button('Next 100'));
  await row('frame_0101.fit');
  expect(screen.getAllByRole('row')).toHaveLength(101);
  const asked = backend.calls('get_import_plan');
  expect(Math.max(...asked.map((c) => c.limit))).toBe(100);
  expect(asked.filter((c) => c.groupId !== null).map((c) => c.offset)).toEqual([0, 100]);
});

it('leaks no listener through a StrictMode double mount', async () => {
  review([makeItem(1)]);
  const { unmount } = page(true);
  await row('M 31 Lights Ha');
  expect(backend.listening('import-progress')).toBe(1);
  expect(backend.listening('import-complete')).toBe(1);
  unmount();
  expect(backend.listening('import-progress')).toBe(0);
  expect(backend.listening('import-complete')).toBe(0);
});

const SECOND = 'F:\\Copies';
const withSecond = (id: number, status: ImportRunStatus, over: Partial<ImportRun> = {}) => makeRun(id, status, { secondCopyPath: SECOND, ...over });
const inHistory = async (name: RegExp) => { fireEvent.click(await button('Past imports')); fireEvent.click(await screen.findByRole('row', { name })); };

describe('the second copy', () => {
  it('is off until a folder is chosen, and is dropped again with one click', async () => {
    review([makeItem(1)]);
    page();
    const panel = within(await screen.findByRole('region', { name: 'Second copy' }));
    expect(panel.getByRole('button', { name: 'Choose second folder' })).toBeTruthy();
    expect(panel.queryByRole('button', { name: 'No second copy' })).toBeNull();
    expect(screen.queryByRole('region', { name: 'Space for the second copy' })).toBeNull();
  });

  it('says that the remembered drive is not there, and goes on without it in one click', async () => {
    const why = `The folder for the second copy ${SECOND} is not available. Connect its drive, or choose another folder.`;
    review([makeItem(1)]);
    backend.options = { ...backend.options, secondCopyPath: SECOND };
    backend.runs = [withSecond(1, 'ready', { options: backend.options })];
    backend.secondBlockers = [why];
    page();
    const panel = within(await screen.findByRole('region', { name: 'Second copy' }));
    expect(panel.getByText(SECOND)).toBeTruthy();
    expect(panel.getByText(why)).toBeTruthy();
    expect((await button('Import 1 frame, 50 MB') as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(await button('Go on without a second copy'));
    await waitFor(async () => expect((await button('Import 1 frame, 50 MB') as HTMLButtonElement).disabled).toBe(false));
    expect(backend.calls('set_import_options').map((c) => c.options.secondCopyPath)).toEqual([null]);
    expect(screen.queryByText(why)).toBeNull();
    expect(screen.queryByRole('button', { name: 'Go on without a second copy' })).toBeNull();
  });

  it('says when the library is complete and the card is not needed any more', async () => {
    const of = (over: Partial<ImportRun['counts']>) => withSecond(1, 'copying', { counts: counts({ toCatalog: 5, ...over }) });
    backend.runs = [of({ copied: 3 })];
    page();
    expect(await screen.findByText('Importing 5 frames')).toBeTruthy();
    expect(screen.queryByText(/card is no longer needed/)).toBeNull();
    // The counts still say three files: not a word about the card until they are read again.
    const answer = deferred<ImportRun[]>();
    backend.routes.list_imports = () => answer.promise;
    act(() => backend.emit('import-progress', {
      runId: 1, phase: 'copying', place: 'second', current: 1, total: 5, bytesDone: 300, bytesTotal: 500, currentFile: 'Light/frame_0001.fit',
    }));
    expect(await screen.findByText('Making the second copies')).toBeTruthy();
    expect(document.body.textContent).toContain('1 of 5 second copies');
    expect(screen.queryByText(/card is no longer needed/)).toBeNull();
    await act(async () => { answer.resolve([of({ secondToCopy: 5 })]); });
    expect(await screen.findByText(/The card is no longer needed for this import/)).toBeTruthy();
  });

  it('asks to keep the card when a file did not get into the library', async () => {
    backend.runs = [withSecond(1, 'copying', { counts: counts({ copied: 4, failed: 1, secondToCopy: 4, toCatalog: 4 }) })];
    page();
    expect(await screen.findByText('Making the second copies')).toBeTruthy();
    expect(screen.getByText(/1 file could not be copied into the library. Keep the card/)).toBeTruthy();
    expect(screen.queryByText(/no longer needed/)).toBeNull();
  });

  it('of a cancelled import never calls the library complete', async () => {
    const left = counts({ copied: 3, toCopy: 0, secondToCopy: 3 });
    backend.runs = [withSecond(1, 'interrupted', { counts: left })];
    backend.routes.resume_import = () => withSecond(1, 'copying', { counts: left });
    page();
    expect(await screen.findByText('3 second copies are missing')).toBeTruthy();
    expect(screen.queryByText(/card is not needed/)).toBeNull();
    fireEvent.click(await button('Resume, 3 second copies left'));
    expect(await screen.findByText(/2 files stayed on the card when this import was cancelled/)).toBeTruthy();
    expect(screen.queryByText(/no longer needed/)).toBeNull();
  });

  it('that stopped is not a lost card: the library is complete, and Resume makes the rest', async () => {
    backend.runs = [withSecond(1, 'interrupted', { error: 'The library is complete; second copies are missing.', counts: counts({ secondCopied: 2, secondToCopy: 3 }) })];
    backend.routes.resume_import = () => withSecond(1, 'copying', { counts: counts({ secondCopied: 2, secondToCopy: 3 }) });
    page();
    expect(await screen.findByText('The library is complete, 3 second copies are missing')).toBeTruthy();
    expect(screen.getByText(/The card is not needed any more/)).toBeTruthy();
    fireEvent.click(await button('Resume, 3 second copies left'));
    expect(await screen.findByText('Making the second copies')).toBeTruthy();
    // Catalog and follow-up are behind this import.
    expect(screen.queryByText('Adding to the catalog')).toBeNull();
    expect(backend.calls('resume_import')).toEqual([{ runId: 1, retryFailed: false }]);
  });

  it('is part of the yes, and names both places', async () => {
    backend.runs = [withSecond(1, 'done', { counts: counts({ secondCopied: 5 }), summary: summary({ secondCopied: 5 }) })];
    page();
    expect(await screen.findByText('Yes, all 5 selected files were copied and checked, and so are the second copies')).toBeTruthy();
    expect(screen.getByText(SECOND)).toBeTruthy();
  });

  it('that is missing makes the answer a no, and can still be made', async () => {
    backend.runs = [withSecond(1, 'cancelled', { counts: counts({ secondCopied: 3, secondToCopy: 2 }), summary: summary({ secondCopied: 3, allVerified: false }) })];
    backend.routes.resume_import = () => withSecond(1, 'copying', { counts: counts({ secondCopied: 3, secondToCopy: 2 }) });
    page();
    expect(await screen.findByText(/^No, .*the library has every file, but 2 second copies are missing/)).toBeTruthy();
    // Reading the card again would not help.
    expect(screen.queryByRole('button', { name: 'Read this folder again' })).toBeNull();
    fireEvent.click(await button('Make 2 missing second copies'));
    await waitFor(() => expect(backend.calls('resume_import')).toEqual([{ runId: 1, retryFailed: true }]));
  });
});

describe('reading a folder again', () => {
  const readAgain = async () => fireEvent.click(await button('Read again'));

  it('asks before it drops corrections, also those of an earlier visit', async () => {
    review([makeItem(1), makeItem(2)]);
    backend.routes.scan_import_source = () => makeRun(2, 'scanning');
    const visit = page();
    fireEvent.click(await box('Import M 31 Lights Ha'));
    await waitFor(() => expect(edits()).toHaveLength(1));
    visit.unmount();
    page();
    await box('Import M 31 Lights Ha');
    await readAgain();
    expect(await screen.findByText(/ticks and corrections .* are dropped/)).toBeTruthy();
    expect(backend.calls('scan_import_source')).toEqual([]);
    fireEvent.click(await button('Read folder'));
    await waitFor(() => expect(backend.calls('scan_import_source')).toHaveLength(1));
  });

  it('does not ask when there is nothing to lose, and asks when it cannot tell', async () => {
    review([makeItem(1)]);
    backend.routes.scan_import_source = () => makeRun(1, 'ready');
    page();
    await box('Import M 31 Lights Ha');
    await readAgain();
    await waitFor(() => expect(backend.calls('scan_import_source')).toHaveLength(1));
    backend.routes.list_imports = () => { throw new Error('no connection'); };
    await readAgain();
    expect(await button('Read folder')).toBeTruthy();
    expect(backend.calls('scan_import_source')).toHaveLength(1);
  });
});

describe('past imports', () => {
  it('lists them newest first with what is open, and opens one with its retry', async () => {
    backend.runs = [
      makeRun(4, 'ready'),
      withSecond(3, 'done', { sourcePath: 'E:\\Night3', counts: counts({ secondCopied: 4, secondFailed: 1 }), summary: summary({ secondCopied: 4, secondFailed: 1, allVerified: false }) }),
      makeRun(2, 'cancelled', { sourcePath: 'E:\\Night2', counts: counts({ copied: 2, toCopy: 0 }), summary: summary({ copied: 2, allVerified: false }) }),
      makeRun(1, 'done', { sourcePath: 'E:\\Night1', counts: counts(), summary: summary() }),
    ];
    backend.items = [makeItem(1, { secondStatus: 'failed', secondError: 'The drive refused it.' })];
    backend.routes.resume_import = () => withSecond(3, 'copying', { counts: counts({ secondCopied: 4, secondToCopy: 1 }) });
    page();
    fireEvent.click(await button('Past imports'));
    const rows = (await screen.findAllByRole('row')).filter((r) => /E:/.test(r.textContent ?? ''));
    expect(rows.map((r) => /Night\d/.exec(r.textContent ?? '')?.[0])).toEqual(['Night3', 'Night2', 'Night1']);
    expect(rows[0].textContent).toContain('1 second copy missing');
    expect(rows[1].textContent).toContain('Cancelled');
    expect(rows[1].textContent).toContain('3 files not copied');
    expect(rows[2].textContent).toMatch(/Complete.*Nothing/);
    fireEvent.click(rows[0]);
    expect(await screen.findByText(/The drive refused it\./)).toBeTruthy();
    fireEvent.click(await button('Retry failed'));
    expect(await screen.findByText('Making the second copies')).toBeTruthy();
    expect(backend.calls('resume_import')).toEqual([{ runId: 3, retryFailed: true }]);
  });

  it('keeps the review as it was', async () => {
    review([makeItem(1), makeItem(2)]);
    page();
    fireEvent.click(await button('Open M 31 Lights Ha'));
    await row('frame_0001.fit');
    fireEvent.click(await button('Past imports'));
    expect(await screen.findByText(/No imports yet/)).toBeTruthy();
    fireEvent.click(await button('Back to import'));
    expect(await row('frame_0001.fit')).toBeTruthy();
  });

  it('are not read again over a review with corrections before the user agrees', async () => {
    review([makeItem(1), makeItem(2)]);
    backend.runs.push(makeRun(0, 'done', { sourcePath: 'E:\\Night1', counts: counts({ copied: 4, failed: 1 }), summary: summary({ copied: 4, failed: 1, allVerified: false }) }));
    backend.routes.scan_import_source = () => makeRun(2, 'scanning');
    page();
    fireEvent.click(await box('Import M 31 Lights Ha'));
    await waitFor(() => expect(edits()).toHaveLength(1));
    await inHistory(/Night1/);
    fireEvent.click(await button('Read this folder again'));
    fireEvent.click(await button('Cancel'));
    expect(backend.calls('scan_import_source')).toEqual([]);
    fireEvent.click(await button('Read this folder again'));
    fireEvent.click(await button('Read folder'));
    await waitFor(() => expect(backend.calls('scan_import_source')).toEqual([{ sourcePath: 'E:\\Night1', libraryPath: 'D:\\Library' }]));
    expect(await button('Past imports')).toBeTruthy();
  });

  it('can only be looked at while an import runs', async () => {
    backend.runs = [
      makeRun(2, 'copying', { counts: counts({ copied: 1 }) }),
      makeRun(1, 'done', { sourcePath: 'E:\\Night1', counts: counts({ copied: 4, failed: 1 }), summary: summary({ copied: 4, failed: 1, allVerified: false }) }),
    ];
    page();
    await inHistory(/Night1/);
    expect(await screen.findByText('No, 1 of 5 selected files is missing')).toBeTruthy();
    expect((await button('Retry failed') as HTMLButtonElement).disabled).toBe(true);
    expect(screen.getByText(/Another import is running/)).toBeTruthy();
    fireEvent.click(await button('Back to the running import'));
    expect(await screen.findByText('Importing 5 frames')).toBeTruthy();
    expect(backend.calls('resume_import')).toEqual([]);
  });
});
