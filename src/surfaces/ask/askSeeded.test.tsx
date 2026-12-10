/**
 * A subject the host hands Ask, taken back, is gone — not still attached to the next question.
 *
 * The seeded-context effect returned early on `null`, so a clip handed over by "Ask AI about
 * this" stayed on the chip after the host cleared it, and went out with the next question unless
 * an arrival happened to replace it. A thread handed over from the field's card clears it, and
 * that arrival deliberately reads no selection to replace it with.
 */
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', () => import('../clipboard/testing'));

import { AskSurface } from './AskSurface';
import { invalidateProviderCatalogue } from './providerCatalogue';
import { CLIP_LINK } from './links';
import { callsTo, defaultFakeSettings, fake, makeClip, resetFake, withAiProvider } from '../clipboard/testing';

beforeEach(() => {
  resetFake();
  fake.settings = { ...defaultFakeSettings(), 'ai.enabled': true, 'ai.defaultProvider': 'anthropic' };
  withAiProvider();
  invalidateProviderCatalogue();
});

it('drops a seeded clip from the chip when the host takes it back, even while out of sight', async () => {
  // Hidden behind another tab, Ask does not re-read the selection (that is an arrival's job),
  // so the early return on `null` left the clip attached until the next arrival — and a
  // handover's arrival reads no selection at all.
  const seeded = { text: 'the clip text', source: 'Deploy token' };
  const view = render(<AskSurface seededContext={seeded} visible={false} />);
  expect(await screen.findByText('Deploy token')).toBeInTheDocument();

  view.rerender(<AskSurface seededContext={null} visible={false} />);

  await waitFor(() => expect(screen.queryByText('Deploy token')).toBeNull());
  expect(screen.queryByRole('button', { name: 'Detach context' })).toBeNull();
});

/** A clip handed over by "Ask AI about this", by the id the host now sends with it. */
const HANDED = makeClip({ id: 'c7', previewText: 'kubectl rollout restart deployment/api' });

/** Ask with HANDED seeded, ready to send — its model listed, the chip drawn. */
async function seededAsk() {
  fake.clips = [{ ...HANDED }];
  const user = userEvent.setup();
  render(<AskSurface seededContext={{ text: HANDED.previewText, source: 'Deploy notes', clipId: 'c7' }} />);
  expect(await screen.findByText('Deploy notes')).toBeInTheDocument();
  await waitFor(() => expect(screen.getByTitle('Change provider and model (⌘M)')).toHaveTextContent('Claude Opus 5'));
  return user;
}

/** The last message of the one question sent. */
async function sentContent(): Promise<string> {
  await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
  const messages = callsTo('ask_send')[0]!.args.messages as { content: string }[];
  return messages.at(-1)!.content;
}

it('never sends a clip handed over by "Ask AI about this" once it was hidden — it is read again at ↵', async () => {
  // The re-check (#2's last route): the chips are read again at ↵, and the clip the host handed
  // over was not — hidden in the list behind this tab in the same opening (⌥S), it went anyway.
  const user = await seededAsk();
  fake.clips = [{ ...HANDED, meta: { ...HANDED.meta, secret: true, label: 'Deploy notes' } }];

  await user.type(screen.getByLabelText('Ask AI'), 'what does this do');
  await user.keyboard('{Enter}');

  expect(await sentContent()).toBe('what does this do');
  expect(await screen.findByText(/hidden since it was handed to Ask/)).toBeInTheDocument();
  expect(callsTo('ask_attachment').some((call) => call.args.kind === 'clip' && call.args.id === 'c7')).toBe(true);
});

it('sends it while it is not hidden, read again all the same', async () => {
  const user = await seededAsk();
  await user.type(screen.getByLabelText('Ask AI'), 'what does this do');
  await user.keyboard('{Enter}');
  const sent = await sentContent();
  expect(sent).toContain(HANDED.previewText);
  // Cited by its link, as an @-chip is: Rust reads the thread's links as the answer's sources, so
  // an answer kept with ⌘⇧C stays on this Mac exactly when the clip does (`sync::derived`).
  expect(sent).toContain(`${CLIP_LINK}c7`);
  expect(callsTo('ask_attachment').some((call) => call.args.kind === 'clip' && call.args.id === 'c7')).toBe(true);
});

it('cites the handed clip when a saved prompt quotes it, so an answer kept inherits it', async () => {
  // The recheck: a saved prompt with `{{selection}}` puts the clip's text in the question itself,
  // and the citation went with the fenced context it replaces — so an answer to it, kept with ⌘⇧C,
  // did not know it was made from an excluded app's clip, and synced (`sync::derived`).
  fake.savedPrompts = [{ id: 'sp-ex', keyword: 'ex', title: 'Explain the selection', template: 'Explain this:\n\n{{selection}}', provider: null, model: null }];
  const user = await seededAsk();
  await user.type(screen.getByLabelText('Ask AI'), 'ex');
  await user.keyboard('{Enter}');
  const sent = await sentContent();
  expect(sent).toContain(HANDED.previewText);
  expect(sent).toContain(`${CLIP_LINK}c7`);
  expect(sent.split(HANDED.previewText)).toHaveLength(2);
});

it('never sends a handed clip hidden since through a saved prompt that quotes it', async () => {
  // The recheck: the read at ↵ ran only for the fenced context, and a saved prompt's quote of the
  // clip went out whole after the clip was hidden — to whichever provider the prompt names.
  fake.savedPrompts = [{ id: 'sp-ex', keyword: 'ex', title: 'Explain the selection', template: 'Explain this:\n\n{{selection}}', provider: null, model: null }];
  const user = await seededAsk();
  fake.clips = [{ ...HANDED, meta: { ...HANDED.meta, secret: true, label: 'Deploy notes' } }];
  await user.type(screen.getByLabelText('Ask AI'), 'ex');
  await user.keyboard('{Enter}');
  expect(await screen.findByText(/the saved prompt quotes it, so the question was not sent/)).toBeInTheDocument();
  expect(callsTo('ask_attachment').some((call) => call.args.kind === 'clip' && call.args.id === 'c7')).toBe(true);
  expect(callsTo('ask_send')).toHaveLength(0);
});
