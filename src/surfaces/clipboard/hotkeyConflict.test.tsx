/**
 * "Another app already owns that chord" — the banner, and the silence when there is none.
 *
 * This is the first-run failure mode for a *switcher*, which is every new user: Raycast,
 * Alfred, Spotlight or Maccy is still installed and still holding the accelerator. Rust
 * has always known — `bind_all_from_settings` returns its failures — and until now the
 * only consumer was `tracing::error!`, which the person pressing the dead key cannot
 * read. So the app launched, looked finished, and did nothing.
 */
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { formatAccelerator } from './accelerator';
import { callsTo, defaultFakeSettings, emitMock, fake, makeClip, resetFake } from './testing';

const TAKEN = {
  surface: 'clipboard' as const,
  accelerator: 'CmdOrCtrl+Shift+M',
  message: 'hotkey `CmdOrCtrl+Shift+M` could not be registered (already in use?)',
  settingKey: 'hotkey.surface.clipboard',
};

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
  fake.clips = [makeClip({ id: 'c1', previewText: 'a clip' })];
});

async function renderHub() {
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  return user;
}

describe('a hotkey another app took', () => {
  it('says so, and names the chord the user pressed', async () => {
    fake.hotkeyConflicts = [TAKEN];
    await renderHub();

    // Rendered through `formatAccelerator`, so it reads as the keys rather than as the
    // stored string: "⇧⌘M is taken", not "CmdOrCtrl+Shift+M".
    //
    // Compared against the formatter rather than a literal, because jsdom reports a
    // non-Apple platform and `CmdOrCtrl` therefore resolves to Control here. Pinning the
    // literal would make this a test about the test runner.
    const banner = await screen.findByRole('status');
    expect(banner).toHaveTextContent(formatAccelerator(TAKEN.accelerator));
    expect(banner).not.toHaveTextContent('CmdOrCtrl');
    expect(banner).toHaveTextContent('is taken');
    expect(banner).toHaveTextContent(/registered it first/);
  });

  it('offers the one action that fixes it, and it goes to Hotkeys', async () => {
    // A banner that reports a problem without a route to the remedy is a nicer way of
    // logging it. The remedy is a different chord, and that lives in one field.
    fake.hotkeyConflicts = [TAKEN];
    const user = await renderHub();

    await user.click(await screen.findByRole('button', { name: 'Pick another' }));

    expect(await screen.findByRole('tab', { name: 'Hotkeys' })).toHaveAttribute(
      'aria-selected',
      'true',
    );
  });

  it('mentions the others without listing them', async () => {
    // Two dead chords is the same remedy, not twice the information, and a banner that
    // grows to three lines covers the list it sits above.
    fake.hotkeyConflicts = [
      TAKEN,
      { ...TAKEN, surface: 'ask', accelerator: 'Alt+Space', settingKey: 'hotkey.surface.ask' },
    ];
    await renderHub();

    const banner = await screen.findByRole('status');
    expect(banner).toHaveTextContent('1 other shortcut too');
    expect(banner).not.toHaveTextContent(formatAccelerator('Alt+Space'));
  });

  it('draws nothing at all when every chord bound', async () => {
    // The working install must not pay a pixel for this.
    await renderHub();
    await waitFor(() => expect(callsTo('hotkey_conflicts').length).toBeGreaterThan(0));

    expect(screen.queryByRole('status')).not.toBeInTheDocument();
  });

  it('re-checks after a settings change, because a rebind is what resolves one', async () => {
    // The chord is handed to the OS by `set_setting`, and the answer arrives too late for
    // that write's own reply — so the banner listens to the event the write already emits
    // rather than polling.
    await renderHub();
    await waitFor(() => expect(callsTo('hotkey_conflicts').length).toBe(1));

    fake.hotkeyConflicts = [TAKEN];
    emitMock('settings:changed', { key: 'hotkey.surface.clipboard', value: 'CmdOrCtrl+Shift+M' });

    expect(await screen.findByRole('status')).toHaveTextContent('is taken');
  });
});
