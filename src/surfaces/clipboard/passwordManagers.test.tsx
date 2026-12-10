/**
 * The hub learns the password managers from Rust once (`passwordManagers.ts`), so `clipUncertain`
 * withholds Ask from a password manager's row as Rust does (re-review, AGENTS §1.1) — and ⌘↵ is
 * not offered on one.
 */
import { render, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { clipUncertain, knowPasswordManagers } from './format';
import { callsTo, defaultFakeSettings, fake, makeClip, resetFake } from './testing';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
  knowPasswordManagers([]);
});

describe('the password managers the hub knows', () => {
  it('are read from Rust when the hub opens, once', async () => {
    const fromPasswords = makeClip({ id: 'pw', source: { bundleId: 'com.apple.Passwords', appName: 'Passwords' } });
    expect(clipUncertain(fromPasswords)).toBe(false);
    render(<ClipboardSurface />);
    await waitFor(() => expect(callsTo('privacy_facts')).toHaveLength(1));
    await waitFor(() => expect(clipUncertain(fromPasswords)).toBe(true));
    expect(clipUncertain(makeClip({ id: 'ok', source: { bundleId: 'com.apple.Safari', appName: 'Safari' } }))).toBe(false);
  });
});
