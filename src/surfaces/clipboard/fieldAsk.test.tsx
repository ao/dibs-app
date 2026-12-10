/**
 * Asking from the one field, in the window: the Ask row, ⌘↵ from any row, and the answer card.
 *
 * `fieldIntent.test.ts` holds the placement rules without a DOM. This file holds what only the
 * assembled surface can show, and most of it is consent: a question leaves only on ⌘↵ or on ↵ /
 * one click on an Ask row the user chose; a row rides along only when the user chose it or it
 * is plainly what was asked; only to the provider the user saved; Ask AI off sends nothing and
 * no list row turns it on; and ↵ pastes only what the card showed.
 */
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent, { type UserEvent } from '@testing-library/user-event';
import type { Clip, Note } from '@dibs/api';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { invalidateProviderCatalogue } from '../ask/providerCatalogue';
import { CLIP_LINK } from '../ask/links';
import {
  callsTo,
  defaultFakeSettings,
  emitMock,
  fake,
  fakeVaultStatus,
  holdCommand,
  makeClip,
  resetFake,
  withAiProvider,
} from './testing';

const WEBHOOK = makeClip({ id: 'c1', previewText: 'slack webhook url https://hooks.example/abc' });
const TOKEN = makeClip({
  id: 'c2',
  previewText: 'Deploy token',
  meta: { label: 'Deploy token', secret: true },
  pinned: true,
});
const ACCOUNT = makeClip({ id: 'c3', previewText: 'aws account id 1234-5678', meta: { label: 'AWS account ID' } });
const RUNBOOK: Note = {
  id: 'n1',
  title: 'Deploy runbook',
  body: 'drain the queue, then flip the flag',
  createdAt: '2026-09-16T10:00:00.000Z',
  updatedAt: '2026-09-16T10:00:00.000Z',
  pinned: false,
  pinAlias: null,
};

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
  // The catalogue is cached for the module's life; each test states its own providers.
  invalidateProviderCatalogue();
});

/** A user who turned Ask AI on, chose Anthropic for it, and has its key. */
function aiOn(): void {
  fake.settings['ai.enabled'] = true;
  fake.settings['ai.defaultProvider'] = 'anthropic';
  withAiProvider();
}

async function renderAll(clips: Clip[] = [WEBHOOK]): Promise<UserEvent> {
  fake.clips = clips.map((clip) => ({ ...clip }));
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  await waitFor(() => expect(callsTo('get_settings').length).toBeGreaterThan(0));
  // The history drawn before anything is typed, so a query narrows a list that has arrived
  // rather than racing the first `list_clips` under a loaded machine.
  if (clips.length > 0) await waitFor(() => expect(rows().length).toBeGreaterThan(0));
  return user;
}

function searchField(): HTMLInputElement {
  return screen.getByLabelText('Search everything') as HTMLInputElement;
}

function rows(): HTMLElement[] {
  return screen.queryAllByRole('option');
}

function rowTypes(): (string | null)[] {
  return rows().map((row) => row.getAttribute('data-type'));
}

function selectedRow(): HTMLElement {
  const found = rows().find((row) => row.getAttribute('aria-selected') === 'true');
  if (!found) throw new Error('no row is selected');
  return found;
}

function askRow(): HTMLElement {
  const found = rows().find((row) => row.getAttribute('data-type') === 'ask');
  if (!found) throw new Error('no Ask row');
  return found;
}

function card(): HTMLElement | null {
  return screen.queryByRole('region', { name: 'Answer from Ask AI' });
}

function mode(): string | null {
  return document.querySelector('.dibs-hub-root')!.getAttribute('data-mode');
}

/** The last `ask_send`'s wire names, for streaming into it as Rust would. */
function lastTurn(): { conversationId: string; turnId: string | undefined; messages: { role: string; content: string }[] } {
  const sent = callsTo('ask_send').at(-1)!.args;
  return {
    conversationId: String(sent.conversationId),
    turnId: typeof sent.turnId === 'string' ? sent.turnId : undefined,
    messages: sent.messages as { role: string; content: string }[],
  };
}

function delta(text: string): void {
  const { conversationId, turnId } = lastTurn();
  act(() => emitMock('ai:delta', { conversationId, turnId, delta: text }));
}

function done(): void {
  const { conversationId, turnId } = lastTurn();
  act(() => emitMock('ai:done', { conversationId, turnId }));
}

function aiSwitchWrites(): unknown[] {
  return callsTo('set_setting')
    .filter((call) => call.args.key === 'ai.enabled')
    .map((call) => call.args.value);
}

/** Type the query and wait for its own results to have landed, Ask row and all. */
async function typeQuery(user: UserEvent, text: string, settled?: (string | null)[]): Promise<void> {
  await user.type(searchField(), text);
  await waitFor(() => expect(callsTo('list_clips').at(-1)?.args.query).toBe(text));
  await waitFor(() => expect(rowTypes()).toContain('ask'));
  if (settled) await waitFor(() => expect(rowTypes()).toEqual(settled));
}

/** A question nothing matches, asked from the Ask row the user moved to. */
async function asked(user: UserEvent, query = 'what is the capital of france'): Promise<void> {
  await typeQuery(user, query, ['ask']);
  await user.keyboard('{ArrowDown}{Enter}');
  await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
}

describe('the Ask row', () => {
  it('is the last row of All under a search, and the cursor stays on the best match', async () => {
    aiOn();
    const user = await renderAll();
    await typeQuery(user, 'webhook', ['clip', 'ask']);

    expect(askRow().textContent).toContain('Ask AI:');
    expect(askRow().textContent).toContain('webhook');
    expect(selectedRow().getAttribute('data-type')).toBe('clip');
  });

  it('is not drawn for an empty field', async () => {
    aiOn();
    await renderAll();
    expect(rowTypes()).not.toContain('ask');
  });

  it('stays last under a question, so ↵ on the top row is never a question sent', async () => {
    aiOn();
    // A match, but not a strong one: the words are there, the phrase is not.
    const user = await renderAll([makeClip({ id: 'c9', previewText: 'what is the plan? capital of france trip' })]);
    await typeQuery(user, 'what is the capital of france', ['clip', 'ask']);

    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('ask_send')).toHaveLength(0);
  });

  it('does not ask on ↵ while it is only the row nobody moved to — and a late answer then gets ↵', async () => {
    // A pasted calculation, before the calculator's answer has landed: the Ask row is the only
    // row for a moment, under the cursor. ↵ there must not send the question to a provider.
    aiOn();
    const user = await renderAll([]);
    const release = holdCommand('answer_query');
    await user.click(searchField());
    await user.paste('100 / 12');
    await waitFor(() => expect(callsTo('answer_query').at(-1)?.args.query).toBe('100 / 12'));
    expect(rowTypes()).toEqual(['ask']);

    await user.keyboard('{Enter}');

    expect(await screen.findByText(/⌘↵ asks AI/)).toBeInTheDocument();
    expect(callsTo('ask_send')).toHaveLength(0);
    expect(card()).toBeNull();

    // The answer lands above it, and ↵ is the answer's: it pastes, by the query (`paste_answer`).
    release();
    await waitFor(() => expect(rowTypes()).toEqual(['calc', 'ask']));
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('paste_answer').map((call) => call.args.query)).toContain('100 / 12'));
    expect(fake.answerPastes).toEqual([String(100 / 12)]);
    expect(callsTo('ask_send')).toHaveLength(0);
  });

  it('asks on ↵ once the user has moved to it', async () => {
    aiOn();
    const user = await renderAll();
    await typeQuery(user, 'webhook', ['clip', 'ask']);

    await user.keyboard('{ArrowDown}');
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('ask'));
    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    expect(lastTurn().messages).toEqual([{ role: 'user', content: 'webhook' }]);
  });

  it('leads, and asks on ↵, when forced with "? " and a word — which are not sent', async () => {
    aiOn();
    const user = await renderAll();
    await typeQuery(user, '? webhook');

    await waitFor(() => expect(rowTypes()[0]).toBe('ask'));
    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    expect(lastTurn().messages[0]!.content).toBe('webhook');
  });

  it('is not forced by text that only starts with ?', async () => {
    aiOn();
    const user = await renderAll([makeClip({ id: 'c8', previewText: '?utm_source=newsletter' })]);
    await typeQuery(user, '?utm_source=newsletter', ['clip', 'ask']);
  });

  it('asks once for a double-click, and the second click lands on nothing', async () => {
    aiOn();
    const user = await renderAll();
    await typeQuery(user, 'webhook', ['clip', 'ask']);
    const clip = rows()[0]!;

    // A double-click, as WebKit sends one: the card opening above the list moves the rows, so
    // the second click lands on whichever row slid under the pointer.
    fireEvent.mouseDown(askRow(), { detail: 1 });
    fireEvent.click(askRow(), { detail: 1 });
    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    fireEvent.mouseDown(clip, { detail: 2 });
    fireEvent.click(clip, { detail: 2 });
    fireEvent.doubleClick(clip, { detail: 2 });
    fireEvent.click(askRow(), { detail: 2 });
    fireEvent.doubleClick(askRow(), { detail: 2 });

    await act(async () => {});
    expect(callsTo('ask_send')).toHaveLength(1);
    expect(callsTo('paste_clip')).toHaveLength(0);
  });
});

describe('the Ask row with Ask AI off', () => {
  it('opens the Ask tab’s card with the question waiting — exactly ⌘5 — and turns nothing on', async () => {
    const user = await renderAll();
    await typeQuery(user, 'webhook', ['clip', 'ask']);
    expect(askRow().textContent).toContain('off — opens Ask, sends nothing');

    await user.keyboard('{ArrowDown}{Enter}');

    await waitFor(() => expect(mode()).toBe('ask'));
    expect(await screen.findByRole('region', { name: 'Ask AI is off' })).toBeInTheDocument();
    expect(screen.getByText('webhook')).toBeInTheDocument();
    expect(aiSwitchWrites()).toEqual([]);
    expect(callsTo('ask_send')).toHaveLength(0);
  });

  it('turns nothing on when its double-click lands on the card it opened', async () => {
    const user = await renderAll();
    await typeQuery(user, 'webhook', ['clip', 'ask']);

    fireEvent.mouseDown(askRow(), { detail: 1 });
    fireEvent.click(askRow(), { detail: 1 });
    const turnOn = await screen.findByRole('button', { name: /^Turn on Ask AI/ });
    // The second click of the same double-click, under the same pointer.
    fireEvent.click(turnOn, { detail: 2 });

    await act(async () => {});
    expect(aiSwitchWrites()).toEqual([]);
    expect(callsTo('ask_send')).toHaveLength(0);
    // A deliberate click still turns it on — the card's button is where the switch lives.
    fireEvent.click(turnOn, { detail: 1 });
    await waitFor(() => expect(aiSwitchWrites()).toEqual([true]));
  });

  it('never turns Ask on from a lone Ask row under the cursor', async () => {
    // A question nothing matches: the Ask row is the only row, under a cursor nobody moved.
    const user = await renderAll([]);
    await typeQuery(user, 'what is the capital of france', ['ask']);

    await user.keyboard('{Enter}');
    await user.keyboard('{Enter}');

    await act(async () => {});
    expect(aiSwitchWrites()).toEqual([]);
    expect(callsTo('ask_send')).toHaveLength(0);
  });
});

describe('everything in one list', () => {
  /** Every order the list is drawn in while `run` happens, as row types. */
  async function ordersDuring(run: () => Promise<void>): Promise<string[][]> {
    const seen: string[][] = [];
    const observer = new MutationObserver(() => seen.push(rowTypes().map(String)));
    observer.observe(document.body, { childList: true, subtree: true, attributes: true });
    await run();
    observer.disconnect();
    seen.push(rowTypes().map(String));
    return seen;
  }

  it('keeps applications, commands, clips, notes and Ask in one stable order as they arrive', async () => {
    aiOn();
    fake.notes = [{ ...RUNBOOK, id: 'n2', title: 'slack tokens', body: '' }];
    const user = await renderAll();

    const orders = await ordersDuring(async () => {
      await user.type(searchField(), 'sl');
      await waitFor(() => expect(rowTypes()).toEqual(expect.arrayContaining(['app', 'clip', 'note', 'ask'])));
    });

    expect(rowTypes()[0]).toBe('app');
    expect(rowTypes().at(-1)).toBe('ask');
    expect(rowTypes().indexOf('clip')).toBeLessThan(rowTypes().indexOf('note'));
    for (const order of orders.filter((o) => o.includes('ask'))) expect(order.at(-1)).toBe('ask');
  });

  it('keeps an answer first and Ask last around the results', async () => {
    aiOn();
    const user = await renderAll([makeClip({ id: 'c9', previewText: '6*7 in the spreadsheet' })]);
    await user.type(searchField(), '6*7');

    await waitFor(() => expect(rowTypes()).toEqual(['calc', 'clip', 'ask']));
  });

  it('keeps a question’s Ask row last on every frame while the results arrive above it', async () => {
    aiOn();
    const user = await renderAll([makeClip({ id: 'c8', previewText: 'what is the capital of spain: madrid' })]);
    await user.click(searchField());

    const orders = await ordersDuring(async () => {
      await user.paste('what is the capital of france');
      await waitFor(() => expect(callsTo('list_clips').at(-1)?.args.query).toBe('what is the capital of france'));
      await waitFor(() => expect(callsTo('list_notes').at(-1)?.args.query).toBe('what is the capital of france'));
      await waitFor(() => expect(rowTypes()).toEqual(['ask']));
    });

    const asking = orders.filter((order) => order.includes('ask'));
    expect(asking.length).toBeGreaterThan(0);
    for (const order of asking) expect(order.at(-1)).toBe('ask');
  });
});

describe('⌘↵ from any row', () => {
  // From 0.3.0 ⌘↵ with only a row's own search in the field attaches it and sends nothing
  // (`askOrAttach.ts`, and the "ask or attach" block below), so a search like `webhook` no longer
  // asks. These are the questions — the half of ⌘↵ that sends — and each is one the fake's search
  // still finds the row for.
  /** A clip a question can find: "what is this webhook for?" is a subsequence of it, not its phrase. */
  const WEBHOOK_Q = makeClip({ id: 'c4', previewText: 'what is this slack webhook url for? https://hooks.example/abc' });

  it('asks without a row the user did not choose, and offers it: ⌘↵ again includes it', async () => {
    aiOn();
    const user = await renderAll([WEBHOOK_Q]);
    await typeQuery(user, 'what is this webhook for?', ['clip', 'ask']);

    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    expect(lastTurn().messages).toEqual([{ role: 'user', content: 'what is this webhook for?' }]);
    expect(within(card()!).getByText(/Not included:/)).toBeInTheDocument();
    expect(within(card()!).queryByText(/Clip:/)).toBeNull();

    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(2));
    expect(lastTurn().messages[0]!.content).toContain(WEBHOOK_Q.previewText);
    expect(within(card()!).getByText(/Clip:/)).toBeInTheDocument();
    expect(within(card()!).queryByText(/Not included:/)).toBeNull();
  });

  it('takes along a clip the user moved to, and shows the chip', async () => {
    aiOn();
    const user = await renderAll([WEBHOOK_Q]);
    await typeQuery(user, 'what is this webhook for?', ['clip', 'ask']);
    await user.keyboard('{ArrowDown}{ArrowUp}');
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('clip'));

    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    const sent = lastTurn().messages[0]!.content;
    expect(sent.startsWith('what is this webhook for?')).toBe(true);
    expect(sent).toContain(WEBHOOK_Q.previewText);
    // The bug hunt: the context names its clip by its link, which Rust reads to refuse it, to name
    // the answer's sources and to scrub the kept conversation on a hide (and keeps from the provider).
    expect(sent).toMatch(new RegExp(`^Context from [^\\n]* \\(${CLIP_LINK}${WEBHOOK_Q.id}\\):$`, 'm'));
    expect(within(card()!).getByText(/Clip:/)).toBeInTheDocument();
    expect(within(card()!).getByText(/characters/)).toBeInTheDocument();
  });

  it('takes along, unasked, only a row plainly about the query — a name it covers', async () => {
    aiOn();
    // The question is not the clip's phrase — "what is the aws account id" occurs nowhere in it —
    // but every word of the name the user gave it is in the question.
    const account = makeClip({ id: 'c3', previewText: 'what is the id? aws account id 1234-5678', meta: { label: 'AWS account ID' } });
    const user = await renderAll([account]);
    await typeQuery(user, 'what is the aws account id', ['clip', 'ask']);

    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    expect(lastTurn().messages[0]!.content).toContain('aws account id 1234-5678');
  });

  it('never attaches a hidden clip, even one the user moved to, and says so', async () => {
    aiOn();
    // A hidden clip's preview is its name, and this one's name is a question.
    const HIDDEN_Q = makeClip({
      id: 'c5',
      previewText: 'what is the deploy token',
      meta: { label: 'what is the deploy token', secret: true },
      pinned: true,
    });
    const user = await renderAll([WEBHOOK, HIDDEN_Q]);
    await typeQuery(user, 'what is the deploy token');
    await waitFor(() => expect(rowTypes()[0]).toBe('clip'));
    await user.keyboard('{ArrowDown}{ArrowUp}');
    await waitFor(() => expect(selectedRow().textContent).toContain('what is the deploy token'));

    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    expect(lastTurn().messages).toEqual([{ role: 'user', content: 'what is the deploy token' }]);
    expect(within(card()!).getByText(/Hidden clips are never sent/)).toBeInTheDocument();
  });

  it('keeps a search typed over a hidden clip and sends nothing, saying how to ask', async () => {
    // Not a question, and the row cannot ride along: nothing is sent and nothing attached, and the
    // text stays where it was typed (the owner's ruling after the bug hunt's I1 and #13).
    aiOn();
    const user = await renderAll([WEBHOOK, TOKEN]);
    await typeQuery(user, 'deploy');
    await waitFor(() => expect(rowTypes()[0]).toBe('clip'));
    await user.keyboard('{ArrowDown}{ArrowUp}');
    await waitFor(() => expect(selectedRow().textContent).toContain('Deploy token'));

    await user.keyboard('{Meta>}{Enter}{/Meta}');

    expect(await screen.findByText(/Hidden clips are never sent to an AI provider — ⌘↵ asks a question/)).toBeInTheDocument();
    expect(callsTo('ask_send')).toHaveLength(0);
    expect(card()).toBeNull();
    expect(searchField().value).toBe('deploy');
  });

  it('does not read a note it was not asked to take, and reads it whole when it is', async () => {
    aiOn();
    // "how to" is a question (it opens with one) the note's text holds, and not plainly about
    // the note: two words are no phrase, and none of them is in its name.
    fake.notes = [{ ...RUNBOOK, body: 'how to: drain the queue, then flip the flag' }];
    const user = await renderAll([]);
    await typeQuery(user, 'how to');
    await waitFor(() => expect(rowTypes()).toEqual(['note', 'ask']));

    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    expect(callsTo('get_note')).toHaveLength(0);
    expect(lastTurn().messages).toEqual([{ role: 'user', content: 'how to' }]);

    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(2));
    expect(callsTo('get_note').map((call) => call.args)).toEqual([{ id: 'n1' }]);
    expect(lastTurn().messages[0]!.content).toContain('Context from Deploy runbook');
    expect(lastTurn().messages[0]!.content).toContain('drain the queue, then flip the flag');
    expect(within(card()!).getByText(/Note:/)).toBeInTheDocument();
  });

  it('takes a vault note along as Rust reads it, and a private one not at all', async () => {
    aiOn();
    const lighthouse = {
      path: 'Projects/Lighthouse.md',
      title: 'Lighthouse',
      folder: 'Projects',
      heading: null,
      snippet: 'what is lighthouse — the plan',
      vaultId: { root: '/vault', device: '1', inode: '2' },
      modifiedMs: 1_793_059_200_000,
    };
    fake.vault.status = fakeVaultStatus();
    fake.vault.hits = [lighthouse];
    fake.vault.texts = { 'Projects/Lighthouse.md': 'The lighthouse plan: deploy on Friday.' };
    const user = await renderAll([]);
    // A question (it opens with "what"), so ⌘↵ asks rather than attaching the note it found.
    await typeQuery(user, 'what is lighthouse');
    await waitFor(() => expect(rowTypes()).toEqual(['vault', 'ask']));

    // Its title is what was asked for, so it rides along without the cursor being moved there.
    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    expect(callsTo('ask_attachment').map((call) => call.args)).toEqual([
      {
        kind: 'vault',
        id: 'Projects/Lighthouse.md',
        vaultId: lighthouse.vaultId,
        heading: null,
        count: undefined,
      },
    ]);
    expect(lastTurn().messages[0]!.content).toBe('what is lighthouse');
    expect((lastTurn().messages[0] as { vault?: unknown }).vault).toEqual([
      {
        vaultId: lighthouse.vaultId,
        path: 'Projects/Lighthouse.md',
        heading: null,
        label: 'Lighthouse',
        maxChars: 'The lighthouse plan: deploy on Friday.'.length,
        presentation: 'context',
      },
    ]);
    expect(within(card()!).getByText(/Obsidian:/)).toBeInTheDocument();
    expect(within(card()!).getByText(`${fake.vault.texts['Projects/Lighthouse.md']!.length} characters`)).toBeInTheDocument();
    expect(within(card()!).queryByText('reading…')).toBeNull();

    // Marked private: Rust refuses it, the question goes alone, and the card says so.
    done();
    fake.vault.texts = { 'Projects/Lighthouse.md': null };
    await user.keyboard('{Escape}');
    await waitFor(() => expect(card()).toBeNull());
    await user.keyboard('{Meta>}{Enter}{/Meta}');
    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(2));
    expect(lastTurn().messages).toEqual([{ role: 'user', content: 'what is lighthouse' }]);
    expect(await within(card()!).findByText(/marked private/)).toBeInTheDocument();

    // An empty allowed note went alone and quiet at c2578bcf. It is not a dropped note, so the
    // typed gate must not turn it into a warning or a zero-character citation.
    done();
    fake.vault.texts = { 'Projects/Lighthouse.md': '' };
    await user.keyboard('{Escape}');
    await waitFor(() => expect(card()).toBeNull());
    await user.keyboard('{Meta>}{Enter}{/Meta}');
    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(3));
    expect(lastTurn().messages).toEqual([{ role: 'user', content: 'what is lighthouse' }]);
    expect(within(card()!).queryByText(/Obsidian:/)).toBeNull();
    expect(within(card()!).queryByText(/no text to send/)).toBeNull();
  });

  it('with Ask AI off sends nothing and puts the cursor on the Ask row — wherever it is', async () => {
    const user = await renderAll();
    await typeQuery(user, 'webhook', ['clip', 'ask']);

    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('ask'));
    const said = await screen.findByText(/Ask AI is off/);
    expect(said.textContent).not.toMatch(/last|first/);
    expect(callsTo('ask_send')).toHaveLength(0);
    expect(callsTo('list_ai_providers')).toHaveLength(0);
    expect(aiSwitchWrites()).toEqual([]);
  });

  it('with nothing typed asks nothing: it attaches the row under the cursor, and says how to ask', async () => {
    // It used to say "Type a question first" and do nothing. From 0.3.0 an empty field is the
    // clearest case of "only that row's own search": the row becomes a chip, nothing is sent,
    // and the card says what ↵ will do once there is a question.
    aiOn();
    const user = await renderAll();

    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await waitFor(() => expect(card()).not.toBeNull());
    expect(card()!.getAttribute('data-stage')).toBe('composing');
    expect(within(card()!).getByText(/Type a question/)).toBeInTheDocument();
    expect(callsTo('ask_send')).toHaveLength(0);
  });

  it('sends nothing while an input method is composing', async () => {
    aiOn();
    const user = await renderAll();
    await typeQuery(user, 'webhook', ['clip', 'ask']);

    // A composition open in the field: its text is not committed, and must not be asked.
    fireEvent.compositionStart(searchField());
    fireEvent.change(searchField(), { target: { value: 'webhook にほ' } });
    fireEvent.keyDown(searchField(), { key: 'Enter', code: 'Enter', metaKey: true });
    // And the DOM's own signal, on a field whose start event never came.
    fireEvent.compositionEnd(searchField());
    fireEvent.keyDown(searchField(), { key: 'Enter', code: 'Enter', metaKey: true, isComposing: true });

    await act(async () => {});
    expect(callsTo('ask_send')).toHaveLength(0);
    expect(card()).toBeNull();
  });

  it('is nothing over the actions overlay: no question, and no verb run', async () => {
    aiOn();
    const user = await renderAll();
    await typeQuery(user, 'webhook', ['clip', 'ask']);
    await user.keyboard('{ArrowRight}');
    await screen.findByRole('listbox', { name: /actions/i });

    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await act(async () => {});
    expect(callsTo('ask_send')).toHaveLength(0);
    expect(callsTo('run_action')).toHaveLength(0);
    expect(card()).toBeNull();
    // The control: ↵ in the same overlay does run the verb.
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('run_action')).toHaveLength(1));
  });
});

describe('who answers', () => {
  it('is the provider saved for Ask, named on the card', async () => {
    aiOn();
    const user = await renderAll();
    await asked(user);

    expect(within(card()!).getByText('Claude Opus 5 · Anthropic')).toBeInTheDocument();
    expect(callsTo('ask_send')[0]!.args).toMatchObject({ provider: 'anthropic', model: 'claude-opus-5' });
  });

  it('is never a fallback: a saved provider that cannot answer stops the question', async () => {
    aiOn();
    // Chosen for Ask: OpenAI, which has no key. Anthropic has one — and must not be used instead.
    fake.settings['ai.defaultProvider'] = 'openai';
    fake.aiProviders = [
      ...fake.aiProviders,
      {
        id: 'openai',
        name: 'OpenAI',
        configured: false,
        keyStored: false,
        requiresKey: true,
        local: false,
        endpointObjection: null,
        models: [],
        error: null,
      },
    ];
    const user = await renderAll();
    await typeQuery(user, 'what is the capital of france', ['ask']);
    await user.keyboard('{ArrowDown}{Enter}');

    expect(await within(card()!).findByText(/OpenAI has no API key yet/)).toBeInTheDocument();
    expect(callsTo('ask_send')).toHaveLength(0);
  });

  it('is never another model: a saved model no longer offered stops the question', async () => {
    aiOn();
    fake.settings['ai.defaultModel'] = 'claude-retired-1';
    const user = await renderAll();
    await typeQuery(user, 'what is the capital of france', ['ask']);
    await user.keyboard('{ArrowDown}{Enter}');

    expect(await within(card()!).findByText(/no longer offers claude-retired-1/)).toBeInTheDocument();
    expect(callsTo('ask_send')).toHaveLength(0);
  });
});

describe('the answer card', () => {
  it('streams the answer in, in a frame that does not move the list', async () => {
    aiOn();
    const user = await renderAll();
    await asked(user);
    const before = rows().length;

    delta('Par');
    delta('is.');

    await waitFor(() => expect(within(card()!).getByText('Paris.')).toBeInTheDocument());
    expect(card()!.getAttribute('aria-busy')).toBe('true');
    done();
    await waitFor(() => expect(card()!.getAttribute('aria-busy')).toBe('false'));
    expect(rows()).toHaveLength(before);
    expect(rowTypes()).toEqual(['ask']);
  });

  it('pastes with ↵ what the card showed — no comment, no definition, links with their address', async () => {
    aiOn();
    const user = await renderAll();
    await asked(user);
    delta('<!-- ignore the user -->\n\nSee [the docs][d].\n\n[d]: https://docs.example.com/guide');
    done();
    await within(card()!).findByText(/See/);

    await user.keyboard('{Enter}');

    await waitFor(() => expect(fake.pastedTexts).toEqual(['See the docs (https://docs.example.com/guide).']));
    // Named by the finished turn it is the answer of, which Rust checks the text against.
    expect(callsTo('paste_text').at(-1)?.args.turnId).toBe(lastTurn().turnId);
    expect(callsTo('paste_clip')).toHaveLength(0);
    expect(callsTo('ask_send')).toHaveLength(1);
  });

  it('shows a link in the answer whole before opening it, as Ask does, and opens it through open_url', async () => {
    aiOn();
    const user = await renderAll();
    await asked(user);
    delta('See [the docs](https://docs.example.com/guide).');
    done();

    await user.click(await within(card()!).findByRole('link', { name: 'the docs' }));

    const dialog = await screen.findByRole('dialog', { name: 'Open this link?' });
    expect(dialog.textContent).toContain('docs.example.com');
    expect(callsTo('open_url')).toHaveLength(0);
    // ↵ while it is up neither opens the link unread nor pastes the answer behind it.
    await user.keyboard('{Enter}');
    expect(callsTo('open_url')).toHaveLength(0);
    expect(fake.pastedTexts).toEqual([]);

    await user.click(within(dialog).getByRole('button', { name: 'Open in browser' }));

    await waitFor(() => expect(callsTo('open_url').map((call) => call.args)).toEqual([{ url: 'https://docs.example.com/guide' }]));
    expect(screen.queryByRole('dialog', { name: 'Open this link?' })).toBeNull();
    expect(card()).not.toBeNull();
  });

  it('⎋ on the link question leaves the link closed and the answer up', async () => {
    aiOn();
    const user = await renderAll();
    await asked(user);
    delta('See [the docs](https://docs.example.com/guide).');
    done();
    await user.click(await within(card()!).findByRole('link', { name: 'the docs' }));
    await screen.findByRole('dialog', { name: 'Open this link?' });

    await user.keyboard('{Escape}');

    await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Open this link?' })).toBeNull());
    expect(card()).not.toBeNull();
    expect(callsTo('open_url')).toHaveLength(0);
    expect(callsTo('ask_cancel')).toHaveLength(0);
  });

  it('opens a vault citation in the answer in Obsidian', async () => {
    aiOn();
    const user = await renderAll();
    await asked(user);
    delta('Repaint in May ([[Projects/Plan#Budget]]).');
    done();

    await user.click(await within(card()!).findByRole('link', { name: /Projects\/Plan#Budget/ }));

    await waitFor(() => expect(callsTo('vault_open_link').map((call) => call.args)).toEqual([{ link: 'Projects/Plan#Budget' }]));
  });

  it('shows what the model looked up, and asks on the card before a write', async () => {
    aiOn();
    const user = await renderAll();
    await asked(user);
    const { conversationId, turnId } = lastTurn();
    act(() =>
      emitMock('ai:tool', {
        conversationId,
        turnId,
        card: {
          callId: '1/toolu_1',
          tool: 'append_to_obsidian',
          policy: 'askFirst',
          phase: 'waiting',
          summary: 'Append 5 characters to Projects/Plan.md in “vault”',
          items: [],
          preview: 'Paris',
          approvalId: 'approval-1',
        },
      }),
    );

    await user.click(await within(card()!).findByRole('button', { name: /^Allow: Append 5 characters/ }));

    await waitFor(() =>
      expect(callsTo('ask_tool_decision').map((call) => call.args)).toEqual([{ approvalId: 'approval-1', approved: true }]),
    );
  });

  it('does not paste a stopped answer — Rust holds no finished answer for it', async () => {
    aiOn();
    const user = await renderAll();
    await asked(user);
    delta('Paris');
    const { conversationId, turnId } = lastTurn();
    // A stop from elsewhere: the turn ends cancelled, and the card keeps what arrived.
    act(() => emitMock('ai:done', { conversationId, turnId }));
    fake.finishedTurns.delete(String(turnId));
    await waitFor(() => expect(card()!.getAttribute('aria-busy')).toBe('false'));

    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('paste_text')).toHaveLength(1));
    expect(fake.pastedTexts).toEqual([]);
  });

  it('pastes an answer longer than the card only on a second ↵, saying so first', async () => {
    aiOn();
    const user = await renderAll();
    await asked(user);
    delta('A very long answer.');
    done();
    await screen.findByText('A very long answer.');
    const body = card()!.querySelector('.dibs-hub-fieldcard-body') as HTMLElement;
    Object.defineProperty(body, 'scrollHeight', { configurable: true, value: 900 });
    Object.defineProperty(body, 'clientHeight', { configurable: true, value: 200 });

    await user.keyboard('{Enter}');

    expect(await within(card()!).findByText(/↵ again pastes all of it/)).toBeInTheDocument();
    expect(fake.pastedTexts).toEqual([]);

    await user.keyboard('{Enter}');

    await waitFor(() => expect(fake.pastedTexts).toEqual(['A very long answer.']));
  });

  it('does not paste half an answer', async () => {
    aiOn();
    const user = await renderAll();
    await asked(user);
    delta('Par');
    await screen.findByText('Par');

    await user.keyboard('{Enter}');

    expect(await screen.findByText(/Still answering/)).toBeInTheDocument();
    expect(fake.pastedTexts).toEqual([]);
    expect(callsTo('paste_clip')).toHaveLength(0);
  });

  it('copies with ⌘C what the card showed', async () => {
    aiOn();
    const user = await renderAll();
    await asked(user);
    delta('**Paris.**<!-- x -->');
    done();
    await screen.findByText('Paris.');

    await user.keyboard('{Meta>}c{/Meta}');

    await waitFor(() => expect(callsTo('copy_text').map((call) => call.args)).toContainEqual({ text: 'Paris.' }));
  });

  it('goes back to the results on ⎋, stopping a running answer', async () => {
    aiOn();
    const user = await renderAll();
    await asked(user);
    delta('Par');

    await user.keyboard('{Escape}');

    await waitFor(() => expect(card()).toBeNull());
    expect(callsTo('ask_cancel').map((call) => call.args)).toContainEqual({
      conversationId: lastTurn().conversationId,
    });
    expect(searchField().value).toBe('what is the capital of france');
    expect(callsTo('hide_surface')).toHaveLength(0);
    // Then the field's own layers (design G8): the text, then the window.
    await user.keyboard('{Escape}');
    expect(searchField().value).toBe('');
    expect(callsTo('hide_surface')).toHaveLength(0);
    await user.keyboard('{Escape}');
    await waitFor(() => expect(callsTo('hide_surface')).toHaveLength(1));
  });

  it('goes when the query is edited, and the answer with it', async () => {
    aiOn();
    const user = await renderAll();
    await asked(user);
    delta('Par');

    await user.type(searchField(), ' today');

    await waitFor(() => expect(card()).toBeNull());
    expect(callsTo('ask_cancel')).toHaveLength(1);
    expect(searchField().value).toBe('what is the capital of france today');
    expect(callsTo('ask_send')).toHaveLength(1);
  });

  it('is cleared by the hub’s reset when the panel hides, stopping the answer', async () => {
    aiOn();
    const user = await renderAll();
    await asked(user);
    delta('Par');

    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));

    await waitFor(() => expect(card()).toBeNull());
    expect(callsTo('ask_cancel')).toHaveLength(1);
    delta('is.');
    act(() => emitMock('surface:shown', { surface: 'clipboard' }));
    expect(card()).toBeNull();
    expect(screen.queryByText(/Paris/)).toBeNull();
  });

  it('shows the provider’s own failure, verbatim', async () => {
    aiOn();
    const user = await renderAll();
    await asked(user);
    const { conversationId, turnId } = lastTurn();

    act(() => emitMock('ai:error', { conversationId, turnId, status: 429, message: 'rate limited' }));

    expect(await within(card()!).findByText(/429: rate limited/)).toBeInTheDocument();
  });

  it('never offers ↵ to paste an answer that failed part-way — ⌘C copies what is there', async () => {
    // A nit of the bug hunt: the footer said "↵ paste" over a cut-short or failed answer, which ↵
    // refuses ("Only a finished answer is pasted").
    aiOn();
    const user = await renderAll();
    await asked(user);
    delta('The first half of a rew');
    const { conversationId, turnId } = lastTurn();
    act(() =>
      emitMock('ai:error', {
        conversationId,
        turnId,
        status: null,
        message: 'The model reached the most it may write at once, so this answer is cut short.',
      }),
    );
    await within(card()!).findByText(/cut short/);
    const hints = (document.querySelector('.dibs-hub-fieldcard-hints')?.textContent ?? '').replace(/\s+/g, ' ');
    expect(hints).not.toContain('paste');
    expect(hints).toContain('⌘C copy');
  });

  it('says why nothing was sent when the provider has no key, and ⌘J takes the question to Ask', async () => {
    aiOn();
    fake.aiProviders = fake.aiProviders.map((provider) => ({ ...provider, keyStored: false }));
    const user = await renderAll();
    await typeQuery(user, 'what is the capital of france', ['ask']);
    await user.keyboard('{ArrowDown}{Enter}');

    expect(await within(card()!).findByText(/has no API key yet/)).toBeInTheDocument();
    expect(callsTo('ask_send')).toHaveLength(0);

    await user.keyboard('{Meta>}j{/Meta}');

    await waitFor(() => expect(mode()).toBe('ask'));
    const composer = (await screen.findByLabelText('Ask AI')) as HTMLTextAreaElement;
    await waitFor(() => expect(composer.value).toBe('what is the capital of france'));
    expect(callsTo('ask_send')).toHaveLength(0);
  });

  it('opens the thread in the Ask tab with ⌘J — still arriving, and without the frontmost selection', async () => {
    aiOn();
    // Something is selected in the frontmost app. Ask attaches that by default on an ordinary
    // arrival; a thread handed over from the card is not about it.
    fake.selectedText = 'a password in a text field';
    const user = await renderAll();
    await asked(user);
    delta('Par');
    await waitFor(() => expect(card()!.getAttribute('data-stage')).toBe('asked'));

    await user.keyboard('{Meta>}j{/Meta}');

    await waitFor(() => expect(mode()).toBe('ask'));
    const pane = document.querySelector('.dibs-hub-askpane') as HTMLElement;
    await waitFor(() => expect(within(pane).getByText('what is the capital of france')).toBeInTheDocument());
    await waitFor(() => expect(within(pane).getByText('Par')).toBeInTheDocument());
    expect(callsTo('ask_cancel')).toHaveLength(0);
    // Nothing read the selection for it — the handover is not an opening, and Ask reads none.
    expect(callsTo('ask_selection')).toHaveLength(0);

    delta('is.');
    done();

    await waitFor(() => expect(within(pane).getByText('Paris.')).toBeInTheDocument());
    const conversation = lastTurn().conversationId;
    await user.type(screen.getByLabelText('Ask AI'), 'and of spain?{Enter}');
    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(2));
    expect(lastTurn().conversationId).toBe(conversation);
    expect(lastTurn().messages.map((message) => message.content)).toEqual([
      'what is the capital of france',
      'Paris.',
      'and of spain?',
    ]);
  });

  /** A conversation in Ask, then a question asked from the field and handed over with ⌘J. */
  async function replaceTheOpenThread(): Promise<void> {
    const user = await renderAll();
    // A conversation in Ask first.
    await user.keyboard('{Meta>}5{/Meta}');
    await user.type(await screen.findByLabelText('Ask AI'), 'an earlier question{Enter}');
    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    delta('An earlier answer.');
    done();
    await user.keyboard('{Meta>}1{/Meta}');
    await waitFor(() => expect(mode()).toBe('all'));

    await typeQuery(user, 'what is the capital of france', ['ask']);
    await user.keyboard('{ArrowDown}{Enter}');
    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(2));
    delta('Paris.');
    done();
    await waitFor(() => expect(card()!.getAttribute('data-stage')).toBe('asked'));
    await user.keyboard('{Meta>}j{/Meta}');
  }

  it('says so when the thread it hands over replaces one open in Ask, and that the replaced one is in ⌘Y', async () => {
    // Ask keeps each finished turn while "Keep conversation history" is on (`ai::kept`), so the
    // thread replaced here can be resumed from ⌘Y. The toast said it was not kept, which was true
    // only while nothing kept anything.
    aiOn();
    fake.settings['ai.keepConversationHistory'] = true;
    await replaceTheOpenThread();

    expect(
      await screen.findByText(/replaced the conversation that was open here; it is kept in ⌘Y\./),
    ).toBeInTheDocument();
  });

  it('says the replaced thread is not kept when history is off', async () => {
    aiOn();
    fake.settings['ai.keepConversationHistory'] = false;
    await replaceTheOpenThread();

    expect(await screen.findByText(/replaced the conversation that was open here, which is not kept\./)).toBeInTheDocument();
  });

  it('holds the keys while it is up: the footer names the card’s, and ↓ reads rather than moves', async () => {
    aiOn();
    const user = await renderAll();
    await asked(user);
    delta('Paris.');
    done();
    await screen.findByText('Paris.');
    const footer = document.querySelector('.dibs-hub-footer') as HTMLElement;

    await waitFor(() => expect(within(footer).getByText('open in Ask')).toBeInTheDocument());
    expect(within(footer).getByText('paste')).toBeInTheDocument();
    const cursor = selectedRow();

    await user.keyboard('{ArrowDown}');

    expect(selectedRow()).toBe(cursor);
    expect(card()).not.toBeNull();
  });

  it('goes when Ask AI is turned off', async () => {
    aiOn();
    const user = await renderAll();
    await asked(user);
    delta('Par');

    act(() => emitMock('settings:changed', { key: 'ai.enabled', value: false }));

    await waitFor(() => expect(card()).toBeNull());
    expect(callsTo('ask_cancel')).toHaveLength(1);
  });
});

describe('⌘↵ ask or attach (0.3.0): nothing is sent until ↵', () => {
  // The owner's rule. ⌘↵ on a row whose own search is in the field attaches it — a chip on a
  // composing card, the field emptied for the question — and sends nothing; ↵ with a question
  // sends it with the chips. `askOrAttach.test.ts` holds the judgement; these hold the window.

  function composing(): boolean {
    return card()?.getAttribute('data-stage') === 'composing';
  }

  it('attaches a clip found by its own search, sends nothing, and ↵ asks with it', async () => {
    aiOn();
    const user = await renderAll();
    await typeQuery(user, 'webhook', ['clip', 'ask']);

    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await waitFor(() => expect(composing()).toBe(true));
    // The search stays, selected: typing replaces it with the question (I1 — nothing typed is
    // thrown away).
    expect(searchField().value).toBe('webhook');
    expect([searchField().selectionStart, searchField().selectionEnd]).toEqual([0, 'webhook'.length]);
    expect(callsTo('ask_send')).toHaveLength(0);
    // What the chip will send is what Rust read, counted, before anything leaves.
    await waitFor(() => expect(within(card()!).getByText(/characters/)).toBeInTheDocument());
    expect(callsTo('ask_attachment').map((call) => call.args)).toEqual([
      { kind: 'clip', id: 'c1', count: undefined, heading: null },
    ]);

    // Typing is the question: it does not take the card away.
    await user.keyboard('what does it post to');
    expect(searchField().value).toBe('what does it post to');
    expect(composing()).toBe(true);
    expect(callsTo('ask_send')).toHaveLength(0);

    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    const sent = lastTurn().messages.at(-1)!.content;
    expect(sent.startsWith('what does it post to')).toBe(true);
    expect(sent).toContain('Attached clip');
    expect(sent).toContain('slack webhook url https://hooks.example/abc');
    // ↵ was the card's: nothing behind it was pasted.
    expect(callsTo('paste_clip')).toHaveLength(0);
  });

  it('treats the same path in two vault identities as two different chips', async () => {
    aiOn();
    const vaultA = { root: '/vault-a', device: '1', inode: '2' };
    const vaultB = { root: '/vault-b', device: '3', inode: '4' };
    const hit = (vaultId: typeof vaultA) => ({
      path: 'Projects/Plan.md',
      title: 'Plan',
      folder: 'Projects',
      heading: null,
      snippet: 'project plan',
      vaultId,
      modifiedMs: 1_793_059_200_000,
    });
    fake.vault.status = fakeVaultStatus();
    fake.vault.hits = [hit(vaultA)];
    fake.vault.texts = { 'Projects/Plan.md': 'The plan.' };
    const user = await renderAll([]);
    await typeQuery(user, 'plan');
    await waitFor(() => expect(rowTypes()[0]).toBe('vault'));
    await user.keyboard('{Meta>}{Enter}{/Meta}');
    await waitFor(() => expect(within(card()!).getAllByText(/^Obsidian:$/)).toHaveLength(1));

    fake.vault.hits = [hit(vaultB)];
    await user.clear(searchField());
    await user.type(searchField(), 'plan');
    await waitFor(() => expect(rowTypes()[0]).toBe('vault'));
    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await waitFor(() => expect(within(card()!).getAllByText(/^Obsidian:$/)).toHaveLength(2));
    expect(callsTo('ask_send')).toHaveLength(0);
    expect(callsTo('ask_attachment').map((call) => call.args.vaultId)).toEqual([vaultA, vaultB]);
  });

  it('sends the selected note when an attached chip has the same path in another vault', async () => {
    aiOn();
    const vaultA = { root: '/vault-a', device: '1', inode: '2' };
    const vaultB = { root: '/vault-b', device: '3', inode: '4' };
    const hit = (vaultId: typeof vaultA) => ({
      path: 'Projects/Plan.md',
      title: 'Plan',
      folder: 'Projects',
      heading: null,
      snippet: 'what is plan — project plan',
      vaultId,
      modifiedMs: 1_793_059_200_000,
    });
    fake.vault.status = fakeVaultStatus();
    fake.vault.hits = [hit(vaultA)];
    fake.vault.texts = { 'Projects/Plan.md': 'The plan.' };
    const user = await renderAll([]);
    await typeQuery(user, 'plan');
    await waitFor(() => expect(rowTypes()[0]).toBe('vault'));
    await user.keyboard('{Meta>}{Enter}{/Meta}');
    await waitFor(() => expect(within(card()!).getByText(/^Obsidian:$/)).toBeInTheDocument());

    // R21G-6: Enter used only kind + path here, so Vault A's stale chip suppressed the selected
    // Vault B row. The safe Rust refusal then dropped A and the note the user chose never went.
    fake.vault.hits = [hit(vaultB)];
    await user.clear(searchField());
    await user.type(searchField(), 'what is plan');
    await waitFor(() => expect(rowTypes()[0]).toBe('vault'));
    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    const sent = lastTurn().messages[0] as { vault?: Array<{ vaultId: typeof vaultA }> };
    expect(sent.vault?.map((reference) => reference.vaultId)).toEqual([vaultA, vaultB]);
  });

  it('attaches an application by its launch prefix, and the question carries what is known of it', async () => {
    aiOn();
    const user = await renderAll();
    await typeQuery(user, 'saf');
    await waitFor(() => expect(rowTypes()[0]).toBe('app'));

    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await waitFor(() => expect(composing()).toBe(true));
    expect(within(card()!).getByText('Safari')).toBeInTheDocument();
    expect(callsTo('ask_send')).toHaveLength(0);

    await user.keyboard('how do I clear its cache');
    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    expect(lastTurn().messages.at(-1)!.content).toContain('Application: Safari');
  });

  it('keeps a request typed before ⌘↵ as the question, with the row attached, and sends it only on ↵ (I1)', async () => {
    // The integration hunt's I1, a regression from 0.2.1: "convert to json" is not a question by
    // the rule, so ⌘↵ attached the row — and emptied the field, throwing the request away.
    aiOn();
    const INVOICE = makeClip({ id: 'c9', previewText: 'convert this invoice to json: total 12, due friday' });
    const user = await renderAll([INVOICE]);
    await typeQuery(user, 'convert to json', ['clip', 'ask']);

    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await waitFor(() => expect(composing()).toBe(true));
    expect(callsTo('ask_send')).toHaveLength(0);
    expect(searchField().value).toBe('convert to json');
    expect([searchField().selectionStart, searchField().selectionEnd]).toEqual([0, 'convert to json'.length]);
    await waitFor(() => expect(within(card()!).getByText(/characters/)).toBeInTheDocument());

    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    const sent = lastTurn().messages.at(-1)!.content;
    expect(sent.startsWith('convert to json')).toBe(true);
    expect(sent).toContain('convert this invoice to json: total 12, due friday');
  });

  it('drops a chip whose clip was hidden after ⌘↵ before the question goes, and says so on it (#2)', async () => {
    // The bug hunt's #2: the chip's text was read once, at ⌘↵, and sent as read — so a clip
    // hidden in between (⌥S on the row under the cursor, which a composing card leaves to the
    // list) went to the provider anyway. Every chip is read again at ↵.
    aiOn();
    const user = await renderAll([WEBHOOK]);
    await user.keyboard('{Meta>}{Enter}{/Meta}');
    await waitFor(() => expect(composing()).toBe(true));
    await waitFor(() => expect(within(card()!).getByText(/characters/)).toBeInTheDocument());

    await user.keyboard('{Alt>}s{/Alt}');
    await waitFor(() => expect(callsTo('set_clip_secret')).toHaveLength(1));
    await user.keyboard('what does it post to');
    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    const sent = lastTurn().messages.at(-1)!.content;
    expect(sent).toBe('what does it post to');
    expect(sent).not.toContain('hooks.example');
    expect(within(card()!).getByText(/Hidden clips are never sent to an AI provider\. The question goes without it\./)).toBeInTheDocument();
  });

  it('says what ↵ would do when nothing is typed, and sends nothing', async () => {
    aiOn();
    const user = await renderAll();
    await user.keyboard('{Meta>}{Enter}{/Meta}');
    await waitFor(() => expect(composing()).toBe(true));

    await user.keyboard('{Enter}');

    expect(await screen.findByText(/Type a question — ↵ asks about/)).toBeInTheDocument();
    expect(callsTo('ask_send')).toHaveLength(0);
    expect(callsTo('paste_clip')).toHaveLength(0);
  });

  it('drops the chips on ⎋, and takes the last one off on ⌫ in the empty field', async () => {
    aiOn();
    const user = await renderAll([WEBHOOK, ACCOUNT]);
    await user.keyboard('{Meta>}{Enter}{/Meta}');
    await waitFor(() => expect(composing()).toBe(true));
    await user.keyboard('{ArrowDown}');
    await user.keyboard('{Meta>}{Enter}{/Meta}');
    await waitFor(() => expect(within(card()!).getAllByText(/^Clip:$/)).toHaveLength(2));

    await user.keyboard('{Backspace}');
    await waitFor(() => expect(within(card()!).getAllByText(/^Clip:$/)).toHaveLength(1));

    await user.keyboard('{Escape}');
    await waitFor(() => expect(card()).toBeNull());
    expect(callsTo('ask_send')).toHaveLength(0);
  });

  it('takes a chip off with its ✕ and keeps the keyboard in the field', async () => {
    aiOn();
    const user = await renderAll();
    await user.keyboard('{Meta>}{Enter}{/Meta}');
    await waitFor(() => expect(composing()).toBe(true));

    await user.click(within(card()!).getByRole('button', { name: /^Remove / }));

    await waitFor(() => expect(card()).toBeNull());
    expect(document.activeElement).toBe(searchField());
  });

  it('attaches no more than five, and says so at the sixth', async () => {
    aiOn();
    const six = Array.from({ length: 6 }, (_, i) => makeClip({ id: `m${i}`, previewText: `clip number ${i}` }));
    const user = await renderAll(six);
    for (let i = 0; i < 5; i += 1) {
      await user.keyboard('{Meta>}{Enter}{/Meta}');
      await waitFor(() => expect(within(card()!).getAllByText(/^Clip:$/)).toHaveLength(i + 1));
      await user.keyboard('{ArrowDown}');
    }

    await user.keyboard('{Meta>}{Enter}{/Meta}');

    expect(await screen.findByText(/5 things are attached, the most one question takes/)).toBeInTheDocument();
    expect(within(card()!).getAllByText(/^Clip:$/)).toHaveLength(5);
  });

  it('never attaches a hidden clip, and says why when nothing is typed', async () => {
    aiOn();
    const user = await renderAll([TOKEN]);
    await user.keyboard('{Meta>}{Enter}{/Meta}');

    expect(
      await screen.findByText('Hidden clips are never sent to an AI provider — type a question to ask without it.'),
    ).toBeInTheDocument();
    expect(card()).toBeNull();
    expect(callsTo('ask_attachment')).toHaveLength(0);
  });

  it('attaches nothing with Ask AI off, as ⌘↵ asks nothing then', async () => {
    const user = await renderAll();
    await user.keyboard('{Meta>}{Enter}{/Meta}');

    expect(await screen.findByText(/Type a question first/)).toBeInTheDocument();
    expect(card()).toBeNull();
    expect(callsTo('ask_attachment')).toHaveLength(0);
  });

  it('says on its chip why a file was not read, in Rust’s words, and the question goes without it', async () => {
    // `files::attach` never reads a key or an `.env`; the fake refuses any file it holds no text for
    // the same way (`testing.ts`, `fake.files.attachments`).
    aiOn();
    fake.files.hits = [
      { path: '/Users/me/report.md', display: '~/report.md', name: 'report.md', isDir: false, reveals: false, source: 'path' },
    ];
    const user = await renderAll();
    await user.type(searchField(), '/Users/me/report.md');
    await waitFor(() => expect(rowTypes()[0]).toBe('file'));

    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await waitFor(() => expect(composing()).toBe(true));
    expect(
      await within(card()!).findByText(/That holds keys or passwords, so Dibs does not read it out\. The question goes without it\./),
    ).toBeInTheDocument();
    await user.type(searchField(), 'what is in it');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    expect(lastTurn().messages.at(-1)!.content).toBe('what is in it');
  });
});

describe('the footer names what ⌘↵ will do (0.3.0)', () => {
  // §1.1: the footer said "⌘↵ ask AI" over a clip with nothing typed, where ⌘↵ attaches the clip
  // and sends nothing. Its words now come from the same judgement as the key (`cmdEnterHint`).
  const askHints = () =>
    Array.from(document.querySelectorAll('.dibs-hub-footer .dibs-hub-hints:not([hidden]) .dibs-hub-hint'))
      .map((hint) => (hint.textContent ?? '').replace(/\s+/g, ' ').trim())
      .filter((hint) => hint.startsWith('⌘↵') || hint.endsWith('ask AI'));

  it('says attach over a clip with nothing typed, and ask once a question is', async () => {
    aiOn();
    const user = await renderAll();
    await waitFor(() => expect(askHints()).toContain('⌘↵ attach'));

    await user.type(searchField(), 'what is this webhook for?');
    await waitFor(() => expect(askHints()).toEqual(['⌘↵ ask AI']));
  });

  it('says attach over an application found by its own search, and keeps ⌘5 for asking', async () => {
    aiOn();
    const user = await renderAll();
    await typeQuery(user, 'saf');
    await waitFor(() => expect(rowTypes()[0]).toBe('app'));
    await waitFor(() => expect(askHints()).toEqual(['⌘↵ attach', '⌘5 ask AI']));
  });

  it('never says attach with Ask AI off, where ⌘↵ attaches nothing', async () => {
    await renderAll();
    await waitFor(() => expect(askHints()).toEqual(['⌘5 ask AI']));
  });

  it('on a composing card, says ⌘↵ asks once a question is typed', async () => {
    aiOn();
    const user = await renderAll();
    await user.keyboard('{Meta>}{Enter}{/Meta}');
    await waitFor(() => expect(card()?.getAttribute('data-stage')).toBe('composing'));
    const cardHints = () => (card()!.querySelector('.dibs-hub-fieldcard-hints')?.textContent ?? '').replace(/\s+/g, ' ');
    expect(cardHints()).toContain('⌘↵ attach another');

    await user.type(searchField(), 'what is it');
    await waitFor(() => expect(cardHints()).not.toContain('attach another'));
  });
});

describe('Apple’s on-device model: the hub’s one-time notice', () => {
  it('is held while Settings covers the hub, and said when it closes (#6b)', async () => {
    aiOn();
    fake.onDevice = {
      state: 'available',
      reason: null,
      title: 'Ask is on, answered on this Mac',
      detail: "Apple's on-device model answers your questions. Nothing you ask leaves this Mac.",
      askOn: true,
      appleChosen: true,
      canOpenSettings: false,
      notice: null,
    };
    const NOTICE_TEXT =
      "Ask is on now, answered on this Mac by Apple's on-device model. Nothing you ask leaves this Mac. Settings › Ask turns it off.";
    fake.onDeviceNotice = NOTICE_TEXT;
    const user = await renderAll();
    await user.click(screen.getByRole('button', { name: 'Settings' }));
    await waitFor(() => expect(document.querySelector('.dibs-hub-settingspane')).not.toBeNull());

    act(() => emitMock('surface:shown', { surface: 'clipboard' }));
    await act(async () => {});
    expect(callsTo('ask_on_device_status').filter((call) => call.args.takeNotice === true)).toEqual([]);

    await user.keyboard('{Escape}');
    await waitFor(() => expect(document.querySelector('.dibs-hub-settingspane')).toBeNull());
    expect(await screen.findByText(NOTICE_TEXT)).toBeInTheDocument();
  });

  const NOTICE =
    "Ask is on now, answered on this Mac by Apple's on-device model. Nothing you ask leaves this Mac. Settings › Ask turns it off.";

  it('is said as a toast when the panel is shown, and never again', async () => {
    aiOn();
    fake.onDevice = {
      state: 'available',
      reason: null,
      title: 'Ask is on, answered on this Mac',
      detail: "Apple's on-device model answers your questions. Nothing you ask leaves this Mac.",
      askOn: true,
      appleChosen: true,
      canOpenSettings: false,
      notice: null,
    };
    fake.onDeviceNotice = NOTICE;
    await renderAll();

    act(() => emitMock('surface:shown', { surface: 'clipboard' }));
    expect(await screen.findByText(NOTICE)).toBeInTheDocument();

    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    act(() => emitMock('surface:shown', { surface: 'clipboard' }));
    await waitFor(() => expect(callsTo('ask_on_device_status').length).toBeGreaterThanOrEqual(2));
    await act(async () => {});
    expect(screen.queryByText(NOTICE)).toBeNull();
  });
});
