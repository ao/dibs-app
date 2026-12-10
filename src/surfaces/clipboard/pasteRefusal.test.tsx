/**
 * A paste Rust refused after the copy, for a reason no banner explains.
 *
 * `paste_clip` hides the hub, waits for Dibs's panel to let go of the keyboard, and refuses
 * rather than type into itself if it never does (`commands.rs`, `press_when_released`). The clip
 * is on the clipboard by then, so a red "Paste failed" — which is what an unrecognised refusal
 * becomes — would be false about the one thing the user needs to know.
 */
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { callsTo, defaultFakeSettings, fake, makeClip, resetFake } from './testing';

/** Rust's sentence, as `press_when_released` builds it around `COPIED_NOT_PRESSED`. */
const STILL_HAD_THE_KEYBOARD =
  'Dibs still had the keyboard when it came to press ⌘V, so it pressed nothing rather than ' +
  'paste into itself — the clip is on the clipboard; press ⌘V';
const TARGET_CHANGED =
  'Copied, not pasted — the application in front changed. Return to the application you meant to paste into, then press ⌘V.';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
});

describe('a refusal that left the clip on the clipboard', () => {
  it('names a changed front application and does not invite a paste in the wrong one', async () => {
    fake.clips = [makeClip({ id: 'one', previewText: 'paste into the intended app' })];
    fake.failures.set('paste_clip', TARGET_CHANGED);
    const user = userEvent.setup();
    render(<ClipboardSurface initialMode="clips" />);
    await screen.findAllByRole('option');

    await user.keyboard('{Enter}');

    expect(
      await screen.findByText(
        'Copied, not pasted — the application in front changed. Return to the application you meant to paste into, then press ⌘V.',
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText(/Copied — press ⌘V/)).not.toBeInTheDocument();
  });

  it('says the clip was copied, not that the paste failed', async () => {
    fake.clips = [makeClip({ id: 'one', previewText: 'retry function with backoff' })];
    fake.failures.set('paste_clip', STILL_HAD_THE_KEYBOARD);
    const user = userEvent.setup();
    render(<ClipboardSurface initialMode="clips" />);
    await screen.findAllByRole('option');

    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(await screen.findByText(/Copied — press ⌘V/)).toBeInTheDocument();
    expect(screen.queryByText(/Paste failed/)).not.toBeInTheDocument();
    expect(document.querySelector('.dibs-toast')).not.toHaveAttribute('data-variant', 'error');
  });
});
