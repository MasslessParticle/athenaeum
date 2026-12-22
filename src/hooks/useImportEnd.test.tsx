import { StrictMode } from 'react';
import { act, cleanup, renderHook } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ImportBackend } from '../test/importBackend';
import type { ImportRunStatus } from '../types/import';
import { useImportEnd } from './useImportEnd';

vi.mock('../api');

let backend: ImportBackend;
beforeEach(() => { backend = new ImportBackend(); backend.install(); });
afterEach(() => { cleanup(); vi.clearAllMocks(); });
const end = (status: ImportRunStatus) => act(async () => { backend.emit('import-complete', { runId: 1, status }); });

it('calls the newest callback once per import that ended, and not for a folder that was only read', async () => {
  const first = vi.fn();
  const second = vi.fn();
  const { rerender, unmount } = renderHook(({ onEnd }) => useImportEnd(onEnd), { initialProps: { onEnd: first }, wrapper: StrictMode });
  await act(async () => {});
  await end('ready');
  expect(first).not.toHaveBeenCalled();
  await end('done');
  expect(first).toHaveBeenCalledTimes(1);
  rerender({ onEnd: second });
  await end('cancelled');
  await end('interrupted');
  expect(first).toHaveBeenCalledTimes(1);
  expect(second).toHaveBeenCalledTimes(2);
  expect(backend.listening('import-complete')).toBe(1);
  unmount();
  expect(backend.listening('import-complete')).toBe(0);
});
