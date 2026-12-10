/**
 * An answer the renderer cannot draw takes down its card, not the list under it.
 *
 * The card streams model output through `Markdown`, which is the one renderer in the window fed
 * text nobody here wrote. Its boundary says what failed and keeps the results on screen; the
 * card's keymap still holds the keys, so ⎋ leaves — but ↵ pastes nothing it could not show.
 */
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));
vi.mock('../ask/Markdown', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../ask/Markdown')>()),
  Markdown: ({ source }: { source: string }) => {
    if (source.includes('trips the renderer')) throw new Error('the renderer tripped');
    return <p>{source}</p>;
  },
}));

import { ClipboardSurface } from './ClipboardSurface';
import { invalidateProviderCatalogue } from '../ask/providerCatalogue';
import { callsTo, defaultFakeSettings, emitMock, fake, makeClip, resetFake, withAiProvider } from './testing';

beforeEach(() => {
  resetFake();
  fake.settings = { ...defaultFakeSettings(), 'ai.enabled': true, 'ai.defaultProvider': 'anthropic' };
  withAiProvider();
  invalidateProviderCatalogue();
  fake.clips = [makeClip({ id: 'c1', previewText: 'slack webhook url' })];
  vi.spyOn(console, 'error').mockImplementation(() => {});
});

afterEach(() => {
  vi.restoreAllMocks();
});

it('contains a card that cannot draw its answer, and still leaves on ⎋', async () => {
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('get_settings').length).toBeGreaterThan(0));
  await waitFor(() => expect(screen.getAllByRole('option').length).toBeGreaterThan(0));
  await user.type(screen.getByLabelText('Search everything'), 'webhook');
  const types = () => screen.getAllByRole('option').map((row) => row.getAttribute('data-type'));
  await waitFor(() => expect(types()).toEqual(['clip', 'ask']));

  // From the Ask row the user moved to: ⌘↵ on a search like this one attaches the clip and sends
  // nothing since 0.3.0 (`askOrAttach.ts`), and this test is about a card that has an answer.
  await user.keyboard('{ArrowDown}{Enter}');
  await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
  const sent = callsTo('ask_send')[0]!.args;
  act(() =>
    emitMock('ai:delta', {
      conversationId: String(sent.conversationId),
      turnId: sent.turnId,
      delta: 'this trips the renderer',
    }),
  );

  expect(await screen.findByText('The answer could not be drawn.')).toBeInTheDocument();
  // The list is still there, and so is the window.
  expect(types()).toEqual(['clip', 'ask']);
  act(() => emitMock('ai:done', { conversationId: String(sent.conversationId), turnId: sent.turnId }));

  // What the user cannot see is not pasted: ↵ is still the card's, and it refuses.
  await user.keyboard('{Enter}');
  expect(await screen.findByText(/could not be drawn, so it is not pasted/)).toBeInTheDocument();
  expect(fake.pastedTexts).toEqual([]);
  expect(callsTo('paste_clip')).toHaveLength(0);

  await user.keyboard('{Escape}');

  await waitFor(() => expect(screen.queryByText('The answer could not be drawn.')).toBeNull());
  expect(callsTo('hide_surface')).toHaveLength(0);
});
