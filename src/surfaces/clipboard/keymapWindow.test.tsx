/**
 * The panel's two `document` keymaps — the mode's (`modeKeymap`) and the hub's own keys
 * (`onHubKeyDown`) — answer a key with the state on screen, even one pressed the moment that state
 * changed. The release gate's first root cause was a listener bound in `useEffect`, which React
 * runs after the commit that drew the change, so a key in between reached the previous render's
 * (`docs/superpowers/release-gate-2026-10-28.md`); ff1's re-check suspected these two of it, both
 * still bound that way.
 *
 * **Checked, and not so here** (ff2). A keymap that changes as the rows change is safe — the old
 * one acts on the row the cursor had been on, which the cursor follows — and the field's answer
 * card reads its card and answer from refs written while rendering, so a streaming answer cannot
 * leave it behind. The changes that reach these two without a key are the ones below: Settings
 * opened over the list by Rust (the status item's "Settings…") and an error toast after a
 * refusal. A trace of every `keydown` binding showed both listeners unbound and re-bound before
 * the earliest observer ran: React flushed those commits' passive effects in the same task — most
 * likely because a layout effect in them sets state, which React renders at once, flushing the
 * pending passive effects first. So these are guards: each fails when the binding (the toast's) or
 * the unbinding (Settings') is made a task late.
 *
 * Each presses its key from a MutationObserver that sees the change — the earliest anything can —
 * and makes the change outside `act()`, as Rust's event or a command's refusal lands, so the commit
 * is React's own scheduling (`src/ui/List.test.tsx`).
 */
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { callsTo, defaultFakeSettings, emitMock, fake, makeClip, resetFake } from './testing';

const RETRY = makeClip({ id: 'retry', previewText: 'retry function with backoff' });

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
});

async function renderClips(): Promise<void> {
  fake.clips = [RETRY];
  render(<ClipboardSurface initialMode="clips" />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  await screen.findAllByRole('option');
}

/** `key` on whatever has focus, from the first DOM change after which `seen()` holds. */
function pressWhen(key: string, seen: () => boolean): { pressed: () => boolean; stop: () => void } {
  let pressed = false;
  const observer = new MutationObserver(() => {
    if (pressed || !seen()) return;
    pressed = true;
    fireEvent.keyDown(document.activeElement ?? document.body, { key });
  });
  observer.observe(document.body, { childList: true, subtree: true, characterData: true });
  return { pressed: () => pressed, stop: () => observer.disconnect() };
}

describe('Scenario: a key pressed the moment the panel changed under it', () => {
  it('When Rust opens Settings over the list, Then a ↵ in Settings pastes nothing from the list beneath', async () => {
    await renderClips();
    const enter = pressWhen('Enter', () => document.querySelector('.dibs-hub-settingspane') !== null);
    try {
      // The status item's "Settings…", as Rust sends it: not a keystroke the panel made.
      emitMock('surface:shown', { surface: 'clipboard', pane: 'General' });
      await waitFor(() => expect(enter.pressed()).toBe(true));
    } finally {
      enter.stop();
    }
    await act(async () => {});
    expect(callsTo('paste_clip')).toHaveLength(0);
  });

  it('When a refusal puts an error toast up, Then a ⎋ at once dismisses it, and nothing else happens', async () => {
    await renderClips();
    fake.failures.set('paste_clip', 'disk full');
    const escape = pressWhen('Escape', () => document.querySelector('.dibs-toast') !== null);
    try {
      // The ↵ is a keystroke; the refusal, and so the toast, lands after it.
      fireEvent.keyDown(screen.getByLabelText('Search clipboard history'), { key: 'Enter' });
      await waitFor(() => expect(escape.pressed()).toBe(true));
    } finally {
      escape.stop();
    }
    await act(async () => {});
    expect(document.querySelector('.dibs-toast')).toBeNull();
    // The ⎋ was the toast's: the Clips chip is still on, and the window was not hidden.
    expect(document.querySelector('.dibs-hub-root')!.getAttribute('data-mode')).toBe('clips');
    expect(callsTo('hide_surface')).toHaveLength(0);
  });
});
