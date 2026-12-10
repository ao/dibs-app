import { describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import {
  clipImage,
  deleteClip,
  hiddenDeleteConfirmationRequired,
  isMissingCommand,
  setClipLabel,
  togglePinned,
} from './clipboardIpc';
import { callsTo, fake, makeClip, resetFake } from './testing';

beforeEach(() => {
  resetFake();
});

/**
 * The predicate that tells "this build has no such command" from "the command ran
 * and failed".
 *
 * The permissive direction is the expensive one: a false positive would let a
 * caller treat a genuine store error as a missing feature and retry, turning one
 * failed write into two. So the patterns stay narrow, and this is the test that
 * keeps them that way.
 */
describe('isMissingCommand', () => {
  it('recognises a command that is not registered', () => {
    // Tauri's own wording, and the two fakes'.
    expect(isMissingCommand(new Error('Command get_clip_image not found'))).toBe(true);
    expect(isMissingCommand(new Error("unhandled command 'get_clip_image'"))).toBe(true);
    expect(isMissingCommand("unknown command 'get_clip_image'")).toBe(true);
  });

  it('recognises a command the capability set forbids', () => {
    expect(isMissingCommand('get_clip_image not allowed on window clipboard')).toBe(true);
  });

  it('does not mistake a real failure for a missing command', () => {
    for (const real of [
      'database is locked',
      'UNIQUE constraint failed: clips.hash',
      // "not found" on its own is not the pattern: a store can legitimately report
      // that a row was not found, and that must not read as a missing feature.
      'clip abc123 is gone',
      'clip not found',
    ]) {
      expect(isMissingCommand(new Error(real))).toBe(false);
    }
  });
});

/**
 * Every clip-scoped call sends the clip's id under **both** names.
 *
 * Tauri camelCases command arguments, so `commands.rs`'s `clip_id` is `clipId` on
 * the wire — while `src/ipc/mock.ts`, the `dev:web` harness, still reads
 * `args.id`, and `paste_clip` genuinely takes `id`. Serde drops the key a command
 * does not declare, so one payload satisfies all of them. This is the test that
 * notices if that shim is quietly dropped while `mock.ts` still needs it.
 */
describe('the clip reference every command takes', () => {
  it('names the clip both ways', async () => {
    fake.clips = [makeClip({ id: 'x' })];
    await togglePinned(fake.clips[0]!);
    // And the state it means (`clips::pin_to`; the UI re-check, #9).
    expect(callsTo('toggle_pin')[0]!.args).toEqual({ clipId: 'x', id: 'x', pinned: true });
  });
});

describe('togglePinned', () => {
  it('resolves to the store’s own re-read rather than a local guess', async () => {
    fake.clips = [makeClip({ id: 'x', pinned: false })];
    const updated = await togglePinned(fake.clips[0]!);
    expect(updated.pinned).toBe(true);
  });

  it('propagates the backend’s real message', async () => {
    fake.failures.set('toggle_pin', 'database is locked');
    fake.clips = [makeClip({ id: 'x' })];
    await expect(togglePinned(fake.clips[0]!)).rejects.toThrow('database is locked');
  });
});

describe('setClipLabel', () => {
  it('sends the trimmed name', async () => {
    fake.clips = [makeClip({ id: 'x' })];
    await setClipLabel('x', '  Prod deploy token  ');
    expect(callsTo('set_clip_label')[0]!.args).toMatchObject({ label: 'Prod deploy token' });
  });

  // `null` is the one spelling of "no name" — matching `store::clips::set_label`,
  // which *removes* the key rather than writing a null, so `clipLabel` never has
  // to special-case a second one.
  it('normalises a blank name to null', async () => {
    fake.clips = [makeClip({ id: 'x' })];
    await setClipLabel('x', '   ');
    expect(callsTo('set_clip_label')[0]!.args).toMatchObject({ label: null });

    await setClipLabel('x', null);
    expect(callsTo('set_clip_label')[1]!.args).toMatchObject({ label: null });
  });

  // `store::clips::set_label` sets `pinned` in the same transaction, because every
  // eviction budget selects `WHERE pinned = 0` and a name on a clip that gets
  // evicted after 999 copies is not a feature.
  it('resolves to a clip that naming has also pinned', async () => {
    fake.clips = [makeClip({ id: 'x', pinned: false })];
    const updated = await setClipLabel('x', 'Prod deploy token');
    expect(updated.pinned).toBe(true);
    expect(updated.meta).toMatchObject({ label: 'Prod deploy token' });
  });

  // No fallback: there has never been an older command for this, so a rejection is
  // the honest answer (spec §10).
  it('rejects rather than degrading when the command is absent', async () => {
    fake.unimplemented.add('set_clip_label');
    fake.clips = [makeClip({ id: 'x' })];
    await expect(setClipLabel('x', 'Name')).rejects.toThrow(/unhandled command/);
  });
});

describe('deleteClip', () => {
  it('names the clip the way the landed command expects', async () => {
    fake.clips = [makeClip({ id: 'x' })];
    await deleteClip('x');
    expect(callsTo('delete_clip')[0]!.args).toEqual({ clipId: 'x', id: 'x' });
    expect(fake.clips).toHaveLength(0);
  });

  it('sends irreversible consent only on the explicit retry', async () => {
    fake.clips = [makeClip({ id: 'x', meta: { secret: true } })];

    const refusal = await deleteClip('x').then(
      () => undefined,
      (error: unknown) => error,
    );
    expect(hiddenDeleteConfirmationRequired(refusal)).toBe(true);
    expect(callsTo('delete_clip')[0]!.args).toEqual({ clipId: 'x', id: 'x' });
    expect(fake.clips).toHaveLength(1);

    await deleteClip('x', true);
    expect(callsTo('delete_clip')[1]!.args).toEqual({
      clipId: 'x',
      id: 'x',
      hiddenConfirmed: true,
    });
    expect(fake.clips).toHaveLength(0);
  });
});

/**
 * The full-resolution preview image.
 *
 * `null` for all three of "no image flavour", "the blob is gone" and "this build
 * has no `get_clip_image`" — the caller draws the same thing for each, so a
 * rejection would only be a way for a picture to take the pane down with it.
 */
describe('clipImage', () => {
  const PIXEL = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==';

  it('returns the data URL the backend produced', async () => {
    fake.clipImages = { x: PIXEL };
    expect(await clipImage('x')).toBe(PIXEL);
  });

  it('is null for a clip with no image', async () => {
    expect(await clipImage('x')).toBeNull();
  });

  it('is null, not a rejection, when the command does not exist', async () => {
    fake.unimplemented.add('get_clip_image');
    expect(await clipImage('x')).toBeNull();
  });

  it('is null, not a rejection, when reading the blob failed', async () => {
    fake.failures.set('get_clip_image', 'No such file or directory');
    expect(await clipImage('x')).toBeNull();
  });
});
