/**
 * The file rows' two answers per keystroke — the completion at once, Spotlight's a moment later —
 * and the folder read again after a verb changes it.
 */
import { act, renderHook, waitFor } from '@testing-library/react';
import type { FileHit } from '@dibs/api';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const invoke = vi.fn();
vi.mock('../../ipc/client', () => ({ invoke: (cmd: string, args: Record<string, unknown>) => invoke(cmd, args) }));

import { refreshFiles, useFiles } from './useFiles';

const row = (name: string, extra: Partial<FileHit> = {}): FileHit => ({
  path: `/Users/me/${name}`,
  display: `~/${name}`,
  name,
  isDir: true,
  reveals: false,
  source: 'place',
  field: `~/${name}/`,
  ...extra,
});
const HERE = row('src/dibs', { name: 'dibs', place: 'here' });
const HOME = row('', { name: 'Home', place: 'home' });

beforeEach(() => invoke.mockReset());

describe('the file rows', () => {
  // I7 of the 0.3.0 hunt: a second search no longer waits for Finder's answer to the first — it
  // goes on without "where you just were". The completion's answer has that row, and Spotlight's,
  // arriving after it, must not take it away.
  it('keep a row the first answer has when the second, arriving later, lacks it', async () => {
    invoke.mockImplementation(async (_cmd: string, args?: Record<string, unknown>) => (args?.spotlight === true ? [HOME] : [HERE, HOME]));
    const { result, unmount } = renderHook(() => useFiles('~'));
    await waitFor(() => expect(invoke).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(result.current.map((h) => h.name)).toEqual(['dibs', 'Home']));
    unmount();
  });

  // The 0.3.0 hunt's 12.
  it('are read again when a verb has changed the folder', async () => {
    invoke.mockResolvedValue([HOME]);
    const { unmount } = renderHook(() => useFiles('~/src/'));
    await waitFor(() => expect(invoke).toHaveBeenCalledTimes(2));
    act(() => refreshFiles());
    await waitFor(() => expect(invoke).toHaveBeenCalledTimes(4));
    expect(invoke.mock.calls.every(([cmd, args]) => cmd === 'files_search' && (args as { query: string }).query === '~/src/')).toBe(true);
    unmount();
  });
});
