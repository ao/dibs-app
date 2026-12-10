/**
 * Fix round 3, ruling 3: Ask's own window offers no clip Rust will not send. The `@clip` picker
 * leaves out a password manager's clip and one its app marked private, as it leaves out a hidden
 * one, and the Ask window — which also opens on its own, with no hub — reads the password managers
 * itself (`passwordManagers.ts`).
 */
import { render, waitFor } from '@testing-library/react';
import { beforeEach, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', () => import('../clipboard/testing'));

import { AskSurface } from './AskSurface';
import { pickerClips } from './askIpc';
import { invalidateProviderCatalogue } from './providerCatalogue';
import { clipUncertain, knowPasswordManagers } from '../clipboard/format';
import { callsTo, defaultFakeSettings, fake, makeClip, resetFake, withAiProvider } from '../clipboard/testing';

beforeEach(() => {
  resetFake();
  fake.settings = { ...defaultFakeSettings(), 'ai.enabled': true, 'ai.defaultProvider': 'anthropic' };
  withAiProvider();
  invalidateProviderCatalogue();
  knowPasswordManagers([]);
});

const FROM_MANAGER = makeClip({ id: 'pm', previewText: 'vault entry', source: { bundleId: 'com.1password.1password', appName: '1Password' } });
const MARKED = makeClip({ id: 'mk', previewText: 'copied in private', meta: { markedConcealed: true } });
const ORDINARY = makeClip({ id: 'ok', previewText: 'an ordinary copy' });

it('the @clip picker leaves out a clip Rust will not send', async () => {
  fake.clips = [FROM_MANAGER, MARKED, ORDINARY].map((clip) => ({ ...clip }));
  knowPasswordManagers(['com.1password.1password']);
  const offered = await pickerClips('', 'firstCopiedAt');
  expect(offered.map((clip) => clip.id)).toEqual(['ok']);
});

it('the Ask window reads the password managers when it opens, as the hub does', async () => {
  expect(clipUncertain(FROM_MANAGER)).toBe(false);
  render(<AskSurface />);
  await waitFor(() => expect(callsTo('privacy_facts').length).toBeGreaterThan(0));
  await waitFor(() => expect(clipUncertain(FROM_MANAGER)).toBe(true));
});
