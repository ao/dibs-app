/**
 * ⌥↵ — "Paste table as…" from the list (`hotkey.pasteAs`).
 *
 * ↵ pastes the clip, ⌘⇧↵ pastes it without formatting, and ⌥↵ pastes it as something else:
 * the actions overlay opens straight onto the converted table, ↵ there pastes it, and ⎋ closes
 * the overlay rather than going back to a verb list nobody asked for.
 */
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { callsTo, defaultFakeSettings, fake, makeClip, resetFake } from './testing';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
  fake.clips = [makeClip({ id: 'c-sheet', previewText: 'Name\tAge\nAnn\t30' })];
  // Rust offers "Paste table as…" only on a clip its readers call a table.
  fake.actions = [...fake.actions, { id: 'structure.pasteAs', title: 'Paste table as…', kind: 'clip' }];
  fake.appliesTo['structure.pasteAs'] = (clip) => clip.previewText.includes('\t');
});

async function renderHub() {
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  await waitFor(() => expect(callsTo('get_settings').length).toBeGreaterThan(0));
  // Let the settings answer land, so the chord under test is the configured one and not the
  // fallback the hub uses until it does.
  await act(async () => {});
  return user;
}

describe('⌥↵ on a clip', () => {
  it('opens the converted table and ↵ pastes it, by clip id', async () => {
    const user = await renderHub();
    await user.keyboard('{Alt>}{Enter}{/Alt}');

    expect(await screen.findByRole('region', { name: 'Paste table as' })).toBeInTheDocument();
    expect(await screen.findByText('TEXT:markdown')).toBeInTheDocument();
    expect(callsTo('structure_preview').map((c) => c.args)).toEqual([{ clipId: 'c-sheet', format: 'markdown' }]);

    await user.keyboard('{Enter}');
    await waitFor(() =>
      expect(callsTo('paste_structure').map((c) => c.args)).toEqual([{ clipId: 'c-sheet', format: 'markdown' }]),
    );
    // And the clip itself was not pasted as well.
    expect(callsTo('paste_clip')).toEqual([]);
  });

  it('closes on ⎋ without pasting anything', async () => {
    const user = await renderHub();
    await user.keyboard('{Alt>}{Enter}{/Alt}');
    await screen.findByText('TEXT:markdown');

    await user.keyboard('{Escape}');
    await waitFor(() => expect(screen.queryByRole('region', { name: 'Paste table as' })).toBeNull());
    expect(callsTo('paste_structure')).toEqual([]);
  });

  it('on a clip that is not a table, says so and opens nothing', async () => {
    fake.clips = [makeClip({ id: 'c-prose', previewText: 'Dear Ann, thanks for lunch.' })];
    const user = await renderHub();
    await user.keyboard('{Alt>}{Enter}{/Alt}');
    expect(await screen.findByText(/No table in this clip/)).toBeInTheDocument();
    expect(screen.queryByRole('region', { name: 'Paste table as' })).toBeNull();
    expect(callsTo('structure_preview')).toEqual([]);
  });

  it('follows the setting: unbound, ⌥↵ does nothing', async () => {
    fake.settings = { ...defaultFakeSettings(), 'hotkey.pasteAs': '' };
    const user = await renderHub();
    await user.keyboard('{Alt>}{Enter}{/Alt}');
    expect(screen.queryByRole('region', { name: 'Paste table as' })).toBeNull();
    expect(callsTo('structure_preview')).toEqual([]);
    expect(callsTo('paste_clip')).toEqual([]);
  });
});
