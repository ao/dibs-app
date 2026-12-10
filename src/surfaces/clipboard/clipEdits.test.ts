/**
 * Pin, name and hide go to Rust one at a time, in the order the keys asked (final hunt 040 #3).
 *
 * The three run off the main thread since 0.4.0. Two in flight can finish in either order, and a
 * pin and a name are not independent — naming pins (`store::clips::set_label`) — so ⌥P then a name
 * could land as name-then-unpin: a named clip the next 999 copies evict. And ⌥P twice was two
 * toggles that each read the clip unpinned: pinned twice, never unpinned. So each waits for the
 * one before it to answer, answered or refused.
 */
import { afterEach, describe, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { callsTo, fake, holdCommand, makeClip, resetFake } from './testing';
import { setClipLabel, setClipSecret, togglePinned } from './clipboardIpc';
import { StillRunning, UNANSWERED_AFTER_MS } from './inTurn';

const tick = () => new Promise((done) => setTimeout(done, 30));

afterEach(() => resetFake());

describe('Scenario: clip edits are sent in turn', () => {
  it('When a pin is still with Rust, Then the second ⌥P waits for it, and two presses leave the clip as it was', async () => {
    resetFake();
    const clip = makeClip({ id: 'c1', pinned: false });
    fake.clips = [clip];
    const release = holdCommand('toggle_pin');
    const first = togglePinned(clip);
    const second = togglePinned(clip);
    await tick();
    expect(callsTo('toggle_pin')).toHaveLength(1);
    release();
    expect((await first).pinned).toBe(true);
    expect((await second).pinned).toBe(false);
  });

  it('A name waits for a pin before it, and a hide waits for the name', async () => {
    resetFake();
    const clip = makeClip({ id: 'c2', pinned: true });
    fake.clips = [clip];
    const release = holdCommand('toggle_pin');
    const unpin = togglePinned(clip);
    const named = setClipLabel(clip.id, 'Prod token');
    const hidden = setClipSecret(clip.id, true);
    await tick();
    expect(callsTo('set_clip_label')).toHaveLength(0);
    expect(callsTo('set_clip_secret')).toHaveLength(0);
    release();
    await unpin;
    // Unpinned first, then named — and naming pins, so the name is safe from eviction.
    expect((await named).pinned).toBe(true);
    await hidden;
    expect(fake.calls.map((c) => c.cmd).filter((cmd) => cmd !== 'list_clips')).toEqual([
      'toggle_pin',
      'set_clip_label',
      'set_clip_secret',
    ]);
  });

  it('When ⌥P is pressed again after the first was told it may still finish, Then both ask for a pin, and the clip ends pinned', async () => {
    // The UI re-check, #9: a flip sent twice was a pin and an unpin, so the retry the message
    // invites undid the pin it was retrying. Each press sends the state it means (`clips::pin_to`).
    vi.useFakeTimers();
    try {
      resetFake();
      const clip = makeClip({ id: 'c4', pinned: false });
      fake.clips = [clip];
      const release = holdCommand('toggle_pin');
      const first = togglePinned(clip).catch((err: unknown) => err);
      await vi.advanceTimersByTimeAsync(UNANSWERED_AFTER_MS);
      expect(await first).toBeInstanceOf(StillRunning);
      // The row has not been redrawn: it still shows the clip unpinned, and the user presses again.
      const second = togglePinned(clip);
      release();
      expect((await second).pinned).toBe(true);
      expect(callsTo('toggle_pin').map((call) => call.args.pinned)).toEqual([true, true]);
      expect(fake.clips[0]!.pinned).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });

  it('A refused edit holds nothing up', async () => {
    resetFake();
    const clip = makeClip({ id: 'c3' });
    fake.clips = [clip];
    fake.failures.set('set_clip_secret', 'refused');
    await expect(setClipSecret(clip.id, true)).rejects.toThrow('refused');
    fake.failures.delete('set_clip_secret');
    await expect(togglePinned(clip)).resolves.toBeTruthy();
  });
});
