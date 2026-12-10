/**
 * The Selection row, in the window: what was selected in the frontmost app when the panel opened,
 * at the top of All while Ask is on — and never the row a fresh panel's ↵ acts on.
 *
 * `selection.test.ts` holds the placement and the cursor rule without a DOM; this holds the
 * assembled surface: when `ask_selection` is read (once per opening, fresh), that ↵ still pastes
 * the newest clip, that ↑ reaches the row and ↵ there attaches it and sends nothing, and that it
 * goes on a hide and with Ask off.
 */
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent, { type UserEvent } from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { invalidateProviderCatalogue } from '../ask/providerCatalogue';
import { callsTo, defaultFakeSettings, emitMock, fake, makeClip, resetFake, withAiProvider } from './testing';

const NEWEST = makeClip({ id: 'newest', previewText: 'the newest clip', lastCopiedAt: '2026-10-28T10:00:00.000Z' });
const OLDER = makeClip({ id: 'older', previewText: 'an older clip', lastCopiedAt: '2026-10-27T10:00:00.000Z' });

beforeEach(() => {
  resetFake();
  fake.settings = { ...defaultFakeSettings(), 'ai.enabled': true, 'ai.defaultProvider': 'anthropic' };
  withAiProvider();
  invalidateProviderCatalogue();
  fake.selection = {
    text: 'The quarterly numbers are up 12%.\nSee the appendix.',
    chars: 51,
    truncated: false,
    appName: 'Safari',
    bundleId: 'com.apple.Safari',
  };
});

async function renderHub(): Promise<UserEvent> {
  fake.clips = [NEWEST, OLDER].map((clip) => ({ ...clip }));
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('get_settings').length).toBeGreaterThan(0));
  await waitFor(() => expect(screen.queryAllByRole('option').length).toBeGreaterThan(0));
  return user;
}

const rows = () => screen.queryAllByRole('option');
const types = () => rows().map((row) => row.getAttribute('data-type'));
const selected = () => rows().find((row) => row.getAttribute('aria-selected') === 'true');
const card = () => screen.queryByRole('region', { name: 'Answer from Ask AI' });

/** The panel shown, as Rust shows it — and the selection it read for this opening, landed. */
async function open(): Promise<void> {
  act(() => emitMock('surface:shown', { surface: 'clipboard' }));
  await waitFor(() => expect(types()[0]).toBe('selection'));
}

describe('the Selection row', () => {
  it('leads All, in a section named for the app, with a line of the text and its count', async () => {
    await renderHub();
    await open();

    expect(screen.getByRole('group', { name: 'Selected in Safari' })).toBeInTheDocument();
    expect(rows()[0]).toHaveTextContent('The quarterly numbers are up 12%. See the appendix.');
    expect(rows()[0]).toHaveTextContent('51 characters');
    expect(callsTo('ask_selection').map((call) => call.args)).toEqual([{ fresh: true }]);
  });

  it('does not take the cursor: ↵ on a panel just opened still pastes the newest clip', async () => {
    // The reflex the product is built round. A row above it that took the cursor would make that
    // ↵ attach a selection, for everyone, every time.
    const user = await renderHub();
    await open();

    expect(selected()).toHaveAttribute('data-type', 'clip');
    expect(selected()).toHaveTextContent('the newest clip');
    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('paste_clip').map((call) => call.args.id)).toEqual(['newest']));
    expect(card()).toBeNull();
  });

  it('is reached with ↑, and ↵ there attaches it and sends nothing', async () => {
    const user = await renderHub();
    await open();

    await user.keyboard('{ArrowUp}');
    expect(selected()).toHaveAttribute('data-type', 'selection');
    await user.keyboard('{Enter}');

    await waitFor(() => expect(card()?.getAttribute('data-stage')).toBe('composing'));
    expect(within(card()!).getByText('Selection:')).toBeInTheDocument();
    expect(within(card()!).getByText('Selected in Safari')).toBeInTheDocument();
    expect(callsTo('paste_clip')).toHaveLength(0);
    expect(callsTo('ask_send')).toHaveLength(0);

    await user.type(screen.getByLabelText('Search everything'), 'is this right');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    const messages = callsTo('ask_send')[0]!.args.messages as { content: string }[];
    expect(messages.at(-1)!.content).toContain('Attached selected text');
    expect(messages.at(-1)!.content).toContain('The quarterly numbers are up 12%.');
  });

  it('stays at the top whatever is typed, while the panel is up', async () => {
    const user = await renderHub();
    await open();
    await user.type(screen.getByLabelText('Search everything'), 'older');
    await waitFor(() => expect(callsTo('list_clips').at(-1)?.args.query).toBe('older'));
    await waitFor(() => expect(types()).toContain('ask'));
    expect(types()[0]).toBe('selection');
    expect(selected()).not.toHaveAttribute('data-type', 'selection');
  });

  it('goes when the panel hides, and is read afresh — once — on the next opening', async () => {
    await renderHub();
    await open();

    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    await waitFor(() => expect(types()).not.toContain('selection'));

    fake.selection = null;
    act(() => emitMock('surface:shown', { surface: 'clipboard' }));
    await waitFor(() => expect(callsTo('ask_selection')).toHaveLength(2));
    await act(async () => {});
    expect(types()).not.toContain('selection');
    expect(callsTo('ask_selection').map((call) => call.args)).toEqual([{ fresh: true }, { fresh: true }]);
  });

  it('is read afresh on a show that had no hide before it, and replaces what was there', async () => {
    // The user clicked into another app and the hotkey brought the panel back: Rust shows it
    // again, sends `surface:shown` and no `surface:hidden`. Skipping that show as "the same
    // opening" kept the first app's selection on the row — offered, one ↵ from being attached,
    // to a question about the second.
    await renderHub();
    await open();
    expect(rows()[0]).toHaveTextContent('The quarterly numbers are up 12%.');

    fake.selection = { text: 'a line in Mail', chars: 14, truncated: false, appName: 'Mail', bundleId: 'com.apple.mail' };
    act(() => emitMock('surface:shown', { surface: 'clipboard' }));

    await waitFor(() => expect(screen.getByRole('group', { name: 'Selected in Mail' })).toBeInTheDocument());
    expect(screen.queryByRole('group', { name: 'Selected in Safari' })).toBeNull();
    expect(callsTo('ask_selection').map((call) => call.args)).toEqual([{ fresh: true }, { fresh: true }]);
  });

  it('is not read, or drawn, with Ask AI off', async () => {
    fake.settings['ai.enabled'] = false;
    await renderHub();
    act(() => emitMock('surface:shown', { surface: 'clipboard' }));
    await act(async () => {});
    expect(callsTo('ask_selection')).toEqual([]);
    expect(types()).not.toContain('selection');
  });

  it('goes the moment Ask AI is switched off', async () => {
    await renderHub();
    await open();
    act(() => emitMock('settings:changed', { key: 'ai.enabled', value: false }));
    await waitFor(() => expect(types()).not.toContain('selection'));
  });

  it('rides along with a question asked from it with ⌘↵', async () => {
    const user = await renderHub();
    await open();
    await user.type(screen.getByLabelText('Search everything'), 'what does it say');
    await waitFor(() => expect(types()).toContain('ask'));
    await waitFor(() => expect(types()[0]).toBe('selection'));
    await user.keyboard('{ArrowUp}');
    await waitFor(() => expect(selected()).toHaveAttribute('data-type', 'selection'));

    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    const messages = callsTo('ask_send')[0]!.args.messages as { content: string }[];
    expect(messages.at(-1)!.content).toContain('The quarterly numbers are up 12%.');
  });

  /** ↑ until the Selection row has the cursor — a bounded count, not a clock. */
  async function toSelection(user: UserEvent): Promise<void> {
    for (let i = 0; i < 6 && selected()?.getAttribute('data-type') !== 'selection'; i += 1) {
      await user.keyboard('{ArrowUp}');
    }
    expect(selected()).toHaveAttribute('data-type', 'selection');
  }

  it('keeps a request typed before ↵ on it as the question of the card it opens (I5)', async () => {
    // The integration hunt's I5: ↵ on the Selection row attached it and emptied the field — the
    // request typed first, gone.
    const user = await renderHub();
    await open();
    const field = screen.getByLabelText('Search everything') as HTMLInputElement;
    await user.type(field, 'summarise this');
    await waitFor(() => expect(types()).toContain('ask'));
    await waitFor(() => expect(types()[0]).toBe('selection'));
    await toSelection(user);

    await user.keyboard('{Enter}');

    await waitFor(() => expect(card()?.getAttribute('data-stage')).toBe('composing'));
    expect(field.value).toBe('summarise this');
    expect([field.selectionStart, field.selectionEnd]).toEqual([0, 'summarise this'.length]);
    expect(callsTo('ask_send')).toHaveLength(0);

    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    const messages = callsTo('ask_send')[0]!.args.messages as { content: string }[];
    expect(messages.at(-1)!.content.startsWith('summarise this')).toBe(true);
    expect(messages.at(-1)!.content).toContain('The quarterly numbers are up 12%.');
  });

  it('takes the last opening’s selection off a composing card when the panel opens again (#10)', async () => {
    // The bug hunt's #10: a show with no hide before it — the panel brought back from behind
    // another app — gave the row the new app's selection, and left the old one on the card.
    const user = await renderHub();
    await open();
    await user.keyboard('{Meta>}{Enter}{/Meta}'); // the newest clip, under the cursor
    await waitFor(() => expect(card()?.getAttribute('data-stage')).toBe('composing'));
    await toSelection(user);
    // ↵ on a composing card is the card's; ⌘↵ adds the row under the cursor.
    await user.keyboard('{Meta>}{Enter}{/Meta}');
    await waitFor(() => expect(within(card()!).getByText('Selection:')).toBeInTheDocument());

    fake.selection = { text: 'a line in Mail', chars: 14, truncated: false, appName: 'Mail', bundleId: 'com.apple.mail' };
    act(() => emitMock('surface:shown', { surface: 'clipboard' }));

    await waitFor(() => expect(within(card()!).queryByText('Selection:')).toBeNull());
    expect(within(card()!).getByText('Clip:')).toBeInTheDocument();
    expect(callsTo('ask_send')).toHaveLength(0);

    // A card holding only the selection goes with it.
    await user.keyboard('{Escape}');
    await waitFor(() => expect(card()).toBeNull());
    await waitFor(() => expect(screen.getByRole('group', { name: 'Selected in Mail' })).toBeInTheDocument());
    await toSelection(user);
    await user.keyboard('{Enter}');
    await waitFor(() => expect(within(card()!).getByText('Selection:')).toBeInTheDocument());
    act(() => emitMock('surface:shown', { surface: 'clipboard' }));
    await waitFor(() => expect(card()).toBeNull());
  });

  it('never stands in for an empty list: All still says nothing matches (I4)', async () => {
    const user = await renderHub();
    await open();
    await user.type(screen.getByLabelText('Search everything'), 'zzzz');
    await waitFor(() => expect(callsTo('list_clips').at(-1)?.args.query).toBe('zzzz'));
    expect(await screen.findByText('Nothing matches “zzzz”')).toBeInTheDocument();
    expect(types()[0]).toBe('selection');
  });

  it('is not drawn over the ? (Help) sheet, and comes back when the sheet goes', async () => {
    // The integration hunt's nit, ruled on: a row of another app's text sat above the Help sheet.
    const user = await renderHub();
    await open();
    await user.type(screen.getByLabelText('Search everything'), '?');
    await waitFor(() => expect(types()).toContain('prefixHelp'));
    expect(types()).not.toContain('selection');
    expect(screen.queryByRole('group', { name: 'Selected in Safari' })).toBeNull();

    await user.clear(screen.getByLabelText('Search everything'));
    await waitFor(() => expect(types()[0]).toBe('selection'));
  });

  it('never counts in the footer, so an empty history still says so (I4)', async () => {
    fake.clips = [];
    render(<ClipboardSurface />);
    await waitFor(() => expect(callsTo('get_settings').length).toBeGreaterThan(0));
    await open();
    expect(document.querySelector('.dibs-hub-count')?.textContent).toBe('Nothing yet');
  });

  it('is not read with its own switch off, or while capture is paused — Ask on all the same', async () => {
    for (const [key, value] of [
      ['ai.readSelection', false],
      ['clipboard.capturePaused', true],
    ] as const) {
      resetFake();
      fake.settings = { ...defaultFakeSettings(), 'ai.enabled': true, 'ai.defaultProvider': 'anthropic', [key]: value };
      withAiProvider();
      invalidateProviderCatalogue();
      fake.selection = { text: 'selected words', chars: 14, truncated: false, appName: 'Safari', bundleId: 'com.apple.Safari' };
      const view = render(<ClipboardSurface />);
      await waitFor(() => expect(callsTo('get_settings').length).toBeGreaterThan(0));
      act(() => emitMock('surface:shown', { surface: 'clipboard' }));
      await act(async () => {});
      expect(callsTo('ask_selection'), key).toEqual([]);
      expect(types(), key).not.toContain('selection');
      view.unmount();
    }
  });
});
