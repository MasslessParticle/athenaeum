import { act, cleanup, renderHook, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { deferred, ImportBackend } from '../test/importBackend';
import { useImportPreview } from './useImportPreview';

vi.mock('../api');

let backend: ImportBackend;
let answers: Map<number, ReturnType<typeof deferred<Uint8Array>>>;
let made: number;

beforeEach(() => {
  made = 0;
  URL.createObjectURL = vi.fn(() => `blob:${++made}`);
  URL.revokeObjectURL = vi.fn();
  answers = new Map();
  backend = new ImportBackend();
  backend.routes.get_import_preview = ({ itemId }) => {
    const d = deferred<Uint8Array>();
    answers.set(itemId, d);
    return d.promise;
  };
  backend.install();
});
afterEach(() => { cleanup(); vi.clearAllMocks(); });

const asked = () => backend.calls('get_import_preview').map((c) => c.itemId);
const answer = (id: number) => act(async () => { answers.get(id)!.resolve(new Uint8Array([id])); });

it('renders one at a time, skips the frames passed over, and never shows a stale one', async () => {
  const { result, rerender, unmount } = renderHook(({ id }) => useImportPreview(1, id), { initialProps: { id: 1 } });
  rerender({ id: 2 });
  rerender({ id: 3 });
  expect(asked()).toEqual([1]);
  await answer(1);
  // Frame 1's picture came for a frame no longer shown; frame 2 was only passed over.
  expect(result.current).toEqual({ url: null, error: null, loading: true });
  expect(asked()).toEqual([1, 3]);
  await answer(3);
  expect(result.current.url).toBe('blob:1');

  rerender({ id: 4 });
  expect(URL.revokeObjectURL).toHaveBeenCalledWith('blob:1');
  await answer(4);
  expect(result.current.url).toBe('blob:2');
  unmount();
  expect(URL.revokeObjectURL).toHaveBeenLastCalledWith('blob:2');
  expect(URL.revokeObjectURL).toHaveBeenCalledTimes(2);
});

it('says why a preview could not be made, and moves on', async () => {
  const logged = vi.spyOn(console, 'error').mockImplementation(() => {});
  const { result, rerender } = renderHook(({ id }) => useImportPreview(1, id), { initialProps: { id: 1 } });
  await act(async () => { answers.get(1)!.reject('the file is gone'); });
  await waitFor(() => expect(result.current.error).toBe('the file is gone'));
  rerender({ id: 2 });
  await answer(2);
  expect(result.current.url).toBe('blob:1');
  logged.mockRestore();
});
