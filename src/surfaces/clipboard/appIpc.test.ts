import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { appInfo, clearHistory, openSettings, quitApp, resetShellHistory } from './appIpc';
import { clipByteSize } from './format';
import { callsTo, fake, makeClip, resetFake } from './testing';

beforeEach(() => {
  resetFake();
});

/**
 * `keepPinned`, spelled the way the wire spells it.
 *
 * `commands.rs` declares `keep_pinned: bool`, and Tauri presents command
 * arguments to JavaScript in camelCase — so the payload key is `keepPinned`. It is
 * also **required**: no `Option`, no `#[serde(default)]`. Getting either wrong
 * means a Clear that rejects against the real binary, and the failure mode of
 * "guess a default" is destroying a user's named credentials, so this is pinned
 * down here rather than left to the component test.
 */
describe('clearHistory', () => {
  it('sends the pinned decision under the name the command declares', async () => {
    await clearHistory(true);
    expect(callsTo('clear_history')[0]!.args).toEqual({ keepPinned: true });

    await clearHistory(false);
    expect(callsTo('clear_history')[1]!.args).toEqual({ keepPinned: false });
  });

  it('resolves to what the store removed and how much of it ⌘Z can put back', async () => {
    // A bare count used to be the whole answer. With DIBS-M55 a clear is held for the
    // user's window, and only the store knows how much of it — hidden clips are not.
    fake.clips = [
      makeClip({ id: 'a' }),
      makeClip({ id: 'b' }),
      makeClip({ id: 'pinned', pinned: true }),
    ];
    expect(await clearHistory(true)).toEqual({ removed: 2, recoverable: 2, keepDays: 7 });
    expect(fake.clips.map((c) => c.id)).toEqual(['pinned']);
  });

  it('removes the pins too when told to, and a hidden one cannot come back', async () => {
    fake.clips = [
      makeClip({ id: 'a' }),
      makeClip({ id: 'pinned', pinned: true, meta: { secret: true } }),
    ];
    expect(await clearHistory(false)).toEqual({ removed: 2, recoverable: 1, keepDays: 7 });
    expect(fake.clips).toHaveLength(0);
  });

  /**
   * §10, and the sharpest case of it in this surface. A clear that reported
   * success without clearing would leave the user believing a secret is gone when
   * it is still on disk.
   */
  it('propagates the store’s real message rather than swallowing it', async () => {
    fake.failures.set('clear_history', 'database is locked');
    await expect(clearHistory(true)).rejects.toThrow('database is locked');
  });
});

describe('resetShellHistory', () => {
  it('reaches the separately confirmed reset command with no clip payload', async () => {
    await resetShellHistory();
    expect(callsTo('reset_shell_history')[0]!.args).toEqual({});
  });
});

describe('appInfo', () => {
  it('reports the build and what the store holds', async () => {
    fake.clips = [makeClip(), makeClip()];
    // Seven fields, and `toEqual` rather than a field-by-field check so that an eighth
    // added to `AppInfo` in Rust fails here until this side knows about it — which is how
    // `logPath` and `totalBytes` arrived. `version` names the release and is the same in every
    // build; `buildLabel` and `builtAt` are what tell two builds of `0.1.0` apart
    // (`ipc::commands::build_label`); `logPath` is the file a bug report needs. `totalBytes`
    // is the store's, so the fake derives it from every clip it holds.
    expect(await appInfo()).toEqual({
      name: 'Dibs',
      version: '0.1.0',
      buildLabel: 'build 00007 · abc1234 · uncommitted',
      builtAt: '2026-09-16 10:00',
      clipCount: 2,
      logPath: '/Users/test/Library/Logs/Dibs/dibs.log',
      totalBytes: fake.clips.reduce((sum, clip) => sum + clipByteSize(clip), 0),
    });
  });

  it('rejects rather than inventing a version', async () => {
    fake.unimplemented.add('app_info');
    await expect(appInfo()).rejects.toThrow(/unhandled command 'app_info'/);
  });
});

/**
 * Neither of these has a sensible "same thing, quietly".
 *
 * `clipImage` can return `null` on a build without `get_clip_image`, because the
 * caller draws the same placeholder either way. A Preferences button that does
 * nothing has no such equivalent — and an unreachable Settings window is the exact
 * failure that ⌘, and this bar exist to prevent, so it is the last thing that
 * should fail silently.
 */
describe('openSettings and quitApp', () => {
  it('reach their commands with no arguments', async () => {
    await openSettings();
    await quitApp();
    expect(callsTo('open_settings')[0]!.args).toEqual({});
    expect(callsTo('quit_app')[0]!.args).toEqual({});
  });

  it('reject when the running build has no such command', async () => {
    fake.unimplemented.add('open_settings');
    fake.unimplemented.add('quit_app');
    await expect(openSettings()).rejects.toThrow(/unhandled command 'open_settings'/);
    await expect(quitApp()).rejects.toThrow(/unhandled command 'quit_app'/);
  });
});
