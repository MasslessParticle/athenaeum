import type { ReactNode } from 'react';
import { act, cleanup, renderHook, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ImportBackend, makeRun } from '../test/importBackend';
import type { ImportRunStatus } from '../types/import';
import { useImportNotifications } from './useImportNotifications';

vi.mock('../api');
const notify = vi.fn();
vi.mock('../contexts/NotificationContext', () => ({ useNotifications: () => ({ notify }) }));

let backend: ImportBackend;
beforeEach(() => { backend = new ImportBackend(); backend.install(); });
afterEach(() => { cleanup(); vi.clearAllMocks(); });

const mount = (path: string) => renderHook(() => useImportNotifications(), {
  wrapper: ({ children }: { children: ReactNode }) => <MemoryRouter initialEntries={[path]}>{children}</MemoryRouter>,
});
const end = async (status: ImportRunStatus) => {
  backend.runs = [makeRun(1, status, { counts: { found: 5, selected: 5, known: 0, needsReview: 0, copied: 3, failed: 2 } })];
  await act(async () => { backend.emit('import-complete', { runId: 1, status }); });
};

it('tells of an import that ended while the user was elsewhere', async () => {
  mount('/objects');
  await end('done');
  await waitFor(() => expect(notify).toHaveBeenCalledTimes(1));
  expect(notify.mock.calls[0][0]).toMatchObject({
    kind: 'import', link: '/import', tone: 'warning', title: 'Import finished, but not every file was copied: 3 of 5',
  });
  await end('interrupted');
  await waitFor(() => expect(notify).toHaveBeenCalledTimes(2));
  expect(notify.mock.calls[1][0].title).toBe('An import stopped with 2 files left');
});

it('stays quiet on the import page, for a cancel, and for a folder that was only read', async () => {
  mount('/objects');
  await end('cancelled');
  await end('ready');
  cleanup();
  mount('/import');
  await end('done');
  expect(notify).not.toHaveBeenCalled();
});
