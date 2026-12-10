import { beforeEach, expect, it, vi } from 'vitest';
import { invoke } from '../../ipc/client';
import { newestClip } from './actionsIpc';

vi.mock('../../ipc/client', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../ipc/client')>();
  return { ...actual, invoke: vi.fn() };
});

beforeEach(() => {
  vi.mocked(invoke).mockReset();
  vi.mocked(invoke).mockImplementation(async (cmd: string) => {
    if (cmd === 'get_settings') return { 'clipboard.sortBy': 'numberOfCopies' } as never;
    if (cmd === 'list_clips') return [] as never;
    throw new Error(`unexpected command ${cmd}`);
  });
});

it('the standalone action panel resolves its noun with the clipboard sort chosen in Settings', async () => {
  // With no target in the URL, the panel means “the row at the top”. The helper fixed its own
  // last-copied order after Rust stopped reading settings, so that noun could differ from the hub.
  await newestClip();

  expect(invoke).toHaveBeenCalledWith('get_settings');
  expect(invoke).toHaveBeenCalledWith('list_clips', {
    query: '',
    mode: 'exact',
    sort: 'numberOfCopies',
    limit: 1,
  });
});
