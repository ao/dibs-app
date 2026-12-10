import { afterEach, describe, expect, it, vi } from 'vitest';

// Inside the app, with the OS refusing the URL — the one case the browser harness's fallback
// must not reach.
vi.mock('../../ipc/client', () => ({
  isTauri: true,
  invoke: vi.fn(async () => {
    throw new Error('open_url: scheme not allowed');
  }),
}));

import { openExternal } from './askIpc';

afterEach(() => {
  vi.restoreAllMocks();
});

describe('openExternal', () => {
  it('never opens a window on the URL from inside the app when the OS refuses it', async () => {
    // `window.open` is the browser harness's way out, and it ran on any rejection — so inside
    // the app a refused link became a window opened from this webview on the model's URL.
    const open = vi.spyOn(window, 'open').mockImplementation(() => null);

    await openExternal('https://example.invalid/x');

    expect(open).not.toHaveBeenCalled();
  });

  it('says why the OS refused it, for the link to pass on', async () => {
    // It said so only to `console.debug`, so a click on a refused link did nothing on screen.
    vi.spyOn(window, 'open').mockImplementation(() => null);
    await expect(openExternal('https://example.invalid/x')).resolves.toBe(
      'open_url: scheme not allowed',
    );
  });
});
