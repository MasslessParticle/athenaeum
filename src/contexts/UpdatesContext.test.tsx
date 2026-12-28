import { beforeEach, describe, expect, it, vi } from 'vitest';
import { act, renderHook } from '@testing-library/react';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn(() => Promise.resolve({ latestVersion: '99.0.0' })) }));
const fork = vi.hoisted(() => ({ UPDATES_ENABLED: false, UPDATES_OFF: '' }));
vi.mock('../types/fork', () => fork);
vi.mock('../api', () => ({ api: { invoke, listen: vi.fn(() => Promise.resolve(() => {})) } }));
vi.mock('./NotificationContext', () => ({ useNotifications: () => ({ notify: vi.fn() }) }));

import { UpdatesProvider, useUpdates } from './UpdatesContext';

describe('runCheck', () => {
  beforeEach(() => invoke.mockClear());

  it('asks nothing while updates are off, and shows no error', async () => {
    fork.UPDATES_ENABLED = false;
    const { result } = renderHook(() => useUpdates(), { wrapper: UpdatesProvider });
    await act(async () => { expect(await result.current.runCheck()).toBeNull(); });
    expect(invoke).not.toHaveBeenCalled();
    expect(result.current.checkError).toBeNull();
  });

  it('asks the backend while updates are on', async () => {
    fork.UPDATES_ENABLED = true;
    const { result } = renderHook(() => useUpdates(), { wrapper: UpdatesProvider });
    await act(async () => { await result.current.runCheck(); });
    expect(invoke).toHaveBeenCalledWith('check_for_updates');
    expect(result.current.check?.latestVersion).toBe('99.0.0');
  });
});
