/**
 * The hub's side of a sticky that was made but whose place was not saved, and of New sticky asked
 * twice (the re-check of st040, #14 and #16): a warning is said where the user is looking with the
 * hub left up to say it, never read as a failure or passed over, and a second ↵ makes nothing more.
 */
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('./stickiesIpc', () => ({
  stickyMake: vi.fn(),
  stickyFocusIfOpen: vi.fn(),
  stickyNew: vi.fn(),
  stickiesToggle: vi.fn(),
}));

import { makeStickyFromHub } from './hubHooks';
import { stickyMake, stickyNew } from './stickiesIpc';
import { NEW_STICKY, runStickyCommand } from './stickyCommands';

const WARNING = 'The sticky is on screen, but its place was not saved: the disk is full.';

async function settle() {
  for (let i = 0; i < 5; i += 1) await Promise.resolve();
}

beforeEach(() => {
  vi.mocked(stickyMake).mockReset();
  vi.mocked(stickyNew).mockReset();
});

describe('a sticky made with a warning', () => {
  it('is said, with the hub left up, from Make a sticky — and a clean one puts the hub away', async () => {
    const host = { flush: null, closeEditor: vi.fn(), hide: vi.fn(), notify: vi.fn() };
    vi.mocked(stickyMake).mockResolvedValueOnce(WARNING);
    makeStickyFromHub('n1', 'Groceries', host);
    await settle();
    expect(host.notify).toHaveBeenCalledWith(WARNING, 'error');
    expect(host.hide).not.toHaveBeenCalled();
    // The control.
    vi.mocked(stickyMake).mockResolvedValueOnce(null);
    makeStickyFromHub('n2', 'Plan', host);
    await settle();
    expect(host.hide).toHaveBeenCalledTimes(1);
  });

  it('is said from New sticky, with the hub left up', async () => {
    const host = { notify: vi.fn(), clearField: vi.fn(), close: vi.fn() };
    vi.mocked(stickyNew).mockResolvedValueOnce({ noteId: 'n3', warning: WARNING });
    runStickyCommand(NEW_STICKY, host);
    await settle();
    expect(host.notify).toHaveBeenCalledWith(WARNING, 'error');
    expect(host.close).not.toHaveBeenCalled();
  });
});

describe('New sticky asked twice', () => {
  it('makes one sticky while the first is on its way, and another once it has answered', async () => {
    const host = { notify: vi.fn(), clearField: vi.fn(), close: vi.fn() };
    let answer: (made: { noteId: string | null; warning: string | null }) => void = () => {};
    vi.mocked(stickyNew).mockImplementationOnce(() => new Promise((resolve) => (answer = resolve)));
    runStickyCommand(NEW_STICKY, host);
    runStickyCommand(NEW_STICKY, host);
    expect(stickyNew).toHaveBeenCalledTimes(1);
    answer({ noteId: 'n4', warning: null });
    await settle();
    expect(host.close).toHaveBeenCalledTimes(1);
    vi.mocked(stickyNew).mockResolvedValueOnce({ noteId: 'n5', warning: null });
    runStickyCommand(NEW_STICKY, host);
    expect(stickyNew).toHaveBeenCalledTimes(2);
    await settle();
  });
});
