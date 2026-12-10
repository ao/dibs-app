import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '../../ipc/client';
import { emitMock } from '../../ipc/events';
import { DESTRUCTIVE_CONFIRMATION_MIN_AGE_MS } from '../../ui/DestructiveConfirmation';
import { openExternal } from './askIpc';
import { AskSurface } from './AskSurface';
import { invalidateProviderCatalogue } from './providerCatalogue';
import { ARCHIVED, PROMPTS, RECENTS, askSelectionOf } from './testing';
import type { AiModelInfo, AiProviderInfo, AskWireMessage } from './types';

/**
 * Only `invoke` is stubbed. `onEvent` and `emitMock` come through from the real
 * module, so they share the same listener registry the surface subscribes to —
 * which is what lets these tests drive `ai:delta` the same way the browser dev
 * harness and the real backend do, rather than through a parallel fake.
 *
 * The backend below is shaped like the landed one: `ask_send` takes an assembled
 * `messages` thread plus a conversation id **this side minted**, returns nothing,
 * and rejects only before anything streams. A provider with no key offers no
 * models, because `AiService::catalog` does not ask a provider that can only 401.
 */
vi.mock('../../ipc/client', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../ipc/client')>();
  return { ...actual, invoke: vi.fn() };
});
// The real hand-off, which a test can make refuse: only a Tauri build reports a refusal, and
// this file runs as a browser.
vi.mock('./askIpc', async (importOriginal) => {
  const actual = await importOriginal<typeof import('./askIpc')>();
  return { ...actual, openExternal: vi.fn(actual.openExternal) };
});

const MODELS: Record<string, AiModelInfo[]> = {
  anthropic: [{ id: 'claude-opus-5', label: 'Opus 5', local: false, contextWindow: 200_000 }],
  gemini: [{ id: 'gemini-2.5-pro', label: 'Gemini 2.5 Pro', local: false }],
  compatible: [{ id: 'llama3.3:70b', label: 'Llama 3.3 70B', local: true, contextWindow: 128_000 }],
};

/**
 * The frontmost application's selection, as `ask_selection` sends it: an `AskSelection` — the
 * text, its count, whether Rust capped it, and the application's name and bundle when it knows
 * them.
 *
 * Built from the text by [`askSelectionOf`] with **no** application name, so the chip says
 * "Selected text" and the attachment names no source in every test that does not say otherwise —
 * the double once answered with a shape naming Safari that Rust never sent, and every test passed
 * against it while the app threw on the first real selection. `selectionApp` names one for the test
 * that is about the name.
 */
const SELECTED_TEXT = 'The selected paragraph.';

function pressDecidedEnter(target: Element): boolean {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter', code: 'Enter' });
  Object.defineProperty(event, 'timeStamp', {
    value: performance.now() + DESTRUCTIVE_CONFIRMATION_MIN_AGE_MS,
  });
  return fireEvent(target, event);
}

/** `ask_selection`'s answer for `selection`, with `selectionApp` as its application (`./testing`). */
function selectionAnswer(text: string | null) {
  return text === null ? null : askSelectionOf(text, selectionApp);
}
/** Not shaped like a real key: these assert what happens to it, not what it is. */
const FIXTURE_KEY = 'DIBS-FIXTURE-not-a-real-key-0123456789';

interface Recorded {
  cmd: string;
  args: Record<string, unknown>;
}

let calls: Recorded[];
let settings: Record<string, unknown>;
/** Which providers have a key in the "Keychain". Never a value — only whether. */
let keys: Set<string>;
let endpointObjection: string | null;
let catalogueOverride: AiProviderInfo[] | null;
let selection: string | null;
/** The application `ask_selection` names; `null` unless a test is about the name. */
let selectionApp: string | null;
let sendResponse: () => Promise<void>;
let pushResponse: () => Promise<{ copied: boolean; kept: boolean; message: string }>;
/** What `get_conversation` answers: the archive's conversation, or a test's variant of it. */
let archived: typeof ARCHIVED;
/** What `list_conversations` answers, asked afresh each time. */
let listAnswer: () => Promise<typeof RECENTS>;
/** What `delete_conversation` answers: whether there was one to delete. */
let deleteAnswer: () => Promise<boolean>;
/** Whether the key commands announce themselves, as `set_ai_key` does in Rust. */
let announceKeyChanges: boolean;
/**
 * While set, `list_ai_providers` answers with the catalogue as it stood when it was asked, but
 * only once `releaseHeld()` is called — an endpoint that is slow to answer.
 */
let holdCatalogue: boolean;
let held: (() => void)[];
function releaseHeld(): void {
  for (const release of held.splice(0)) release();
}

function entry(id: string, name: string, requiresKey: boolean, local = false): AiProviderInfo {
  const keyStored = keys.has(id);
  const configured = keyStored || !requiresKey;
  const objection = id === 'compatible' ? endpointObjection : null;
  return {
    id,
    name,
    configured,
    keyStored,
    requiresKey,
    local,
    endpointObjection: objection,
    // A provider that is not configured, or whose endpoint is refused, is never
    // asked for models, so it reports none.
    models: configured && !objection ? (MODELS[id] ?? []) : [],
    error: null,
  };
}

function catalogue(): AiProviderInfo[] {
  return (
    catalogueOverride ?? [
      entry('gemini', 'Google Gemini', true),
      entry('anthropic', 'Anthropic', true),
      entry('compatible', 'OpenAI-compatible', false, true),
    ]
  );
}

function sent(): Recorded[] {
  return calls.filter((c) => c.cmd === 'ask_send');
}

function called(cmd: string): Recorded[] {
  return calls.filter((c) => c.cmd === cmd);
}

/** The thread that went out with one send. */
function messagesOf(index: number): AskWireMessage[] {
  return (sent()[index]?.args.messages ?? []) as AskWireMessage[];
}

/** The conversation id this surface minted for a send. */
function convOf(index = sent().length - 1): string {
  return String(sent()[index]?.args.conversationId);
}

async function handler(cmd: string, args: Record<string, unknown> = {}): Promise<unknown> {
  calls.push({ cmd, args });
  switch (cmd) {
    case 'get_settings':
      // As Rust answers: the effective settings, defaults included — `ai.defaultProvider` ships as
      // `anthropic`. Answering `{}` claimed no provider was ever chosen, which no install can be,
      // and from 0.3.0 that matters: with none chosen, a model on this Mac answers first.
      return { 'ai.defaultProvider': 'anthropic', ...settings };
    case 'set_setting':
      settings[String(args.key)] = args.value;
      return undefined;
    case 'list_ai_providers': {
      const snapshot = catalogue();
      if (!holdCatalogue) return snapshot;
      return new Promise((resolve) => held.push(() => resolve(snapshot)));
    }
    case 'set_ai_key':
      keys.add(String(args.provider));
      if (announceKeyChanges) emitMock('ai:providers-changed', { provider: String(args.provider) });
      return undefined;
    case 'delete_ai_key':
      keys.delete(String(args.provider));
      if (announceKeyChanges) emitMock('ai:providers-changed', { provider: String(args.provider) });
      return undefined;
    case 'list_saved_prompts':
      return PROMPTS;
    case 'list_conversations':
      return listAnswer();
    case 'delete_conversation':
      return deleteAnswer();
    case 'get_conversation':
      return archived;
    case 'ask_selection':
      return selectionAnswer(selection);
    case 'ask_send':
      return sendResponse();
    case 'ask_cancel':
      return true;
    case 'copy_text':
      return undefined;
    case 'push_clip':
      return pushResponse();
    case 'hide_surface':
      return undefined;
    default:
      throw new Error(`test backend: unhandled command '${cmd}'`);
  }
}

beforeEach(() => {
  calls = [];
  settings = {};
  keys = new Set(['anthropic']);
  endpointObjection = null;
  catalogueOverride = null;
  // No selection unless a test asks for one. A test that says nothing about
  // context must not have any riding along in what it asserts was sent — that is
  // the whole failure mode spec §8.4 is about.
  selection = null;
  selectionApp = null;
  sendResponse = async () => undefined;
  pushResponse = async () => ({ copied: true, kept: true, message: 'Copied and kept in your history.' });
  archived = ARCHIVED;
  listAnswer = async () => RECENTS;
  deleteAnswer = async () => true;
  announceKeyChanges = false;
  holdCatalogue = false;
  held = [];
  MODELS.anthropic = [{ id: 'claude-opus-5', label: 'Opus 5', local: false, contextWindow: 200_000 }];
  // The catalogue cache is module state and the window is long-lived by design, so
  // it outlives a render. Each test starts from cold.
  invalidateProviderCatalogue();
  vi.mocked(invoke).mockImplementation(handler as unknown as typeof invoke);
});

type User = ReturnType<typeof userEvent.setup>;

const composer = (): HTMLElement => screen.getByLabelText('Ask AI');
const footerModel = (): HTMLElement => screen.getByTitle('Change provider and model (⌘M)');

/** A provider's header in ⌘M, found by its name. */
function providerHeader(dialog: HTMLElement, name: string): HTMLElement {
  const found = within(dialog)
    .getAllByText(name)
    .map((el) => el.closest('.dibs-row-header'))
    .find((el): el is HTMLElement => el instanceof HTMLElement);
  if (!found) throw new Error(`no ⌘M header for ${name}`);
  return found;
}

/** Render and wait for the asynchronous mount data to land. */
async function renderAsk(): Promise<User> {
  const user = userEvent.setup();
  render(<AskSurface />);
  await waitFor(() => expect(footerModel()).toHaveTextContent('Opus 5'));
  return user;
}

/** Ask a question and wait for the send to have been issued. */
async function ask(user: User, text: string): Promise<void> {
  const before = sent().length;
  await user.click(composer());
  await user.type(composer(), text);
  await user.keyboard('{Enter}');
  await waitFor(() => expect(sent().length).toBe(before + 1));
}

/**
 * The turn a send was tagged with, which Rust echoes on every event of that turn.
 *
 * Events are matched on it as well as on the conversation, because one conversation has many
 * turns and a stopped one still ends with an `ai:done` — see `useAsk`.
 */
function turnOf(index = sent().length - 1): string | undefined {
  const turnId = sent()[index]?.args.turnId;
  return typeof turnId === 'string' ? turnId : undefined;
}

function delta(text: string, conversationId = convOf(), turnId = turnOf()): void {
  act(() => {
    emitMock('ai:delta', { conversationId, turnId, delta: text });
  });
}

/** A setting changed by someone else — Settings › Ask, in the real app — as Rust announces it. */
function changeSetting(key: string, value: unknown): void {
  settings[key] = value;
  act(() => {
    emitMock('settings:changed', { key, value });
  });
}

function done(conversationId = convOf(), turnId = turnOf()): void {
  act(() => {
    emitMock('ai:done', { conversationId, turnId });
  });
}

describe('AskSurface — streaming', () => {
  it('accumulates ai:delta into the answer as it arrives', async () => {
    const user = await renderAsk();
    await ask(user, 'why is the sky blue');

    delta('Because ');
    delta('Rayleigh scattering.');

    expect(screen.getByText('Because Rayleigh scattering.')).toBeInTheDocument();
    expect(screen.getByText('why is the sky blue')).toBeInTheDocument();
  });

  it('sends the question as a message thread, with a conversation id of its own', async () => {
    const user = await renderAsk();
    await ask(user, 'hello');

    expect(messagesOf(0)).toEqual([{ role: 'user', content: 'hello' }]);
    expect(sent()[0]?.args).toMatchObject({ provider: 'anthropic', model: 'claude-opus-5' });
    // `ask_send` returns nothing, so the id has to come from here — and it is what
    // every `ai:*` event for this turn will be tagged with.
    expect(convOf(0)).toMatch(/^conv-/);
  });

  it('sends the whole thread on a follow-up, because ask_send reads no history', async () => {
    // Rust keeps each finished turn for ⌘Y (`ai::kept`) but never reads it back into a send:
    // what the provider sees is the thread this panel holds.
    const user = await renderAsk();
    await ask(user, 'first question');
    delta('first answer');
    done();

    await ask(user, 'second question');

    expect(messagesOf(1)).toEqual([
      { role: 'user', content: 'first question' },
      { role: 'assistant', content: 'first answer' },
      { role: 'user', content: 'second question' },
    ]);
  });

  it('leaves an assistant turn that produced nothing out of the thread', async () => {
    const user = await renderAsk();
    await ask(user, 'q');
    act(() => {
      emitMock('ai:error', { conversationId: convOf(), turnId: turnOf(), status: 500, message: 'upstream connect error' });
    });

    await ask(user, 'try again');

    // An empty bubble is not something a provider can be told about; sending one
    // is how you get "your last message must not be empty" back from an API.
    expect(messagesOf(1)).toEqual([
      { role: 'user', content: 'q' },
      { role: 'user', content: 'try again' },
    ]);
  });

  it('ignores deltas belonging to another conversation', async () => {
    const user = await renderAsk();
    await ask(user, 'question');

    delta('mine');
    delta(' — not mine', 'some-other-conversation');

    expect(screen.getByText('mine')).toBeInTheDocument();
    expect(screen.queryByText(/not mine/)).toBeNull();
  });

  it('keeps deltas that arrive before ask_send resolves', async () => {
    // A local model can start streaming before the IPC round trip returns. The id
    // is minted before the request goes out precisely so those tokens have a home.
    let release: () => void = () => {};
    sendResponse = () =>
      new Promise<void>((resolve) => {
        release = resolve;
      });

    const user = await renderAsk();
    await ask(user, 'question');

    delta('early ');
    await act(async () => {
      release();
    });
    delta('tokens');

    expect(screen.getByText('early tokens')).toBeInTheDocument();
  });

  it('renders markdown in the streamed answer, with a copy button per code block', async () => {
    const user = await renderAsk();
    await ask(user, 'show me code');

    delta('Use this:\n\n```ts\nconst x = 1;\n```\n');

    expect(screen.getByText('Use this:')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Copy' })).toBeInTheDocument();
    expect(screen.getByText('const')).toHaveClass('ask-tok-keyword');
  });
});

describe('AskSurface — cancel', () => {
  it('cancels mid-stream on Esc, aborts the request, and stops appending', async () => {
    const user = await renderAsk();
    await ask(user, 'long question');
    const conversationId = convOf();
    delta('partial');

    await user.keyboard('{Escape}');

    await waitFor(() => expect(called('ask_cancel')).toHaveLength(1));
    expect(called('ask_cancel')[0]?.args).toEqual({ conversationId });
    expect(screen.getByText('Stopped')).toBeInTheDocument();

    delta(' and more', conversationId);
    expect(screen.getByText('partial')).toBeInTheDocument();
    expect(screen.queryByText(/and more/)).toBeNull();
  });

  it('does not render the ai:done a cancelled turn ends with as a failure', async () => {
    const user = await renderAsk();
    await ask(user, 'long question');
    const conversationId = convOf();
    delta('half');
    await user.keyboard('{Escape}');

    // The backend answers a cancel with `ai:done` carrying the partial text — a
    // cancellation is not an error and must never arrive as one.
    done(conversationId);

    expect(screen.getByText('Stopped')).toBeInTheDocument();
    expect(screen.queryByRole('alert')).toBeNull();
    // And the panel is idle, so the next question goes out rather than being
    // refused as "one already streaming".
    await ask(user, 'next question');
    expect(sent()).toHaveLength(2);
  });

  /**
   * A stopped turn still ends — Rust sends `ai:done` for a cancel, so a panel left streaming
   * hears the end — and it ends tagged with the same conversation as the follow-up the user has
   * already sent. Matched on the conversation alone, that late `ai:done` closed the *new* turn,
   * and every word of its answer after that was dropped.
   */
  it('does not let a stopped turn’s late ai:done close the next turn', async () => {
    const user = await renderAsk();
    await ask(user, 'first');
    const stopped = turnOf();
    delta('partial');
    await user.keyboard('{Escape}');
    await screen.findByText('Stopped');
    await ask(user, 'second');

    done(convOf(), stopped);
    delta('the second answer');

    expect(screen.getByText('the second answer')).toBeInTheDocument();
  });

  it('does not let a stopped turn’s late words into the next answer', async () => {
    const user = await renderAsk();
    await ask(user, 'first');
    const stopped = turnOf();
    await user.keyboard('{Escape}');
    await screen.findByText('Stopped');
    await ask(user, 'second');

    delta('stale words', convOf(), stopped);
    delta('fresh words');

    expect(screen.getByText('fresh words')).toBeInTheDocument();
    expect(screen.queryByText(/stale words/)).toBeNull();
  });

  it('takes the events of a Rust that does not tag them with a turn yet', async () => {
    // A binary older than the tag sends no `turnId`. Matching on it strictly made every one of
    // that binary's answers stream forever; an absent tag is matched on the conversation.
    const user = await renderAsk();
    await ask(user, 'q');
    act(() => {
      emitMock('ai:delta', { conversationId: convOf(), delta: 'untagged words' });
      emitMock('ai:done', { conversationId: convOf() });
    });

    expect(screen.getByText('untagged words')).toBeInTheDocument();
    await ask(user, 'the turn ended, so this one goes out');
    expect(sent()).toHaveLength(2);
  });

  it('tags each turn on the wire with an id of its own', async () => {
    const user = await renderAsk();
    await ask(user, 'first');
    done();
    await ask(user, 'second');

    expect(turnOf(0)).toEqual(expect.any(String));
    expect(turnOf(1)).toEqual(expect.any(String));
    expect(turnOf(0)).not.toBe(turnOf(1));
    // One conversation, two turns.
    expect(convOf(0)).toBe(convOf(1));
  });

  it('leaves the partial answer in place, because it is often the useful part', async () => {
    const user = await renderAsk();
    await ask(user, 'q');
    delta('half an answer');
    await user.keyboard('{Escape}');
    expect(screen.getByText('half an answer')).toBeInTheDocument();
  });

  it('hides the panel on Esc when there is nothing to stop and nothing typed', async () => {
    const user = await renderAsk();
    await user.keyboard('{Escape}');
    await waitFor(() => expect(called('hide_surface')).toHaveLength(1));
    expect(called('hide_surface')[0]?.args).toEqual({ surface: 'ask' });
  });

  it('clears the composer on Esc before hiding the panel', async () => {
    const user = await renderAsk();
    await user.type(composer(), 'half-written');
    await user.keyboard('{Escape}');
    expect(composer()).toHaveValue('');
    expect(called('hide_surface')).toHaveLength(0);
  });
});

/**
 * A question typed in Japanese, Chinese or Korean.
 *
 * The composer is where Ask's text is written, so it is where a composition is open in the
 * common case — and ↵, ⎋ and ⇥ are three of the keys an input method spends: ↵ accepts a
 * candidate, ⎋ dismisses the candidate window, ⇥ moves through predictions in several.
 * Acting on them sent half a question, cleared the composer or hid the panel, and expanded a
 * saved prompt over text still being composed.
 *
 * Each key is sent in both shapes it arrives in: mid-composition (`isComposing`), and the
 * WebKit one, delivered after `compositionend` with only `keyCode` 229 to say the input
 * method took it. See `isImeKeystroke`.
 */
describe('AskSurface — a composition in the composer', () => {
  const COMPOSING = { isComposing: true, keyCode: 229 } as const;
  const JUST_ENDED = { isComposing: false, keyCode: 229 } as const;

  it('does not send on the ↵ that accepts a candidate', async () => {
    const user = await renderAsk();
    await user.type(composer(), 'nihon');

    fireEvent.keyDown(composer(), { key: 'Enter', code: 'Enter', ...COMPOSING });
    fireEvent.keyDown(composer(), { key: 'Enter', code: 'Enter', ...JUST_ENDED });
    await act(async () => {});
    expect(sent()).toHaveLength(0);

    // The control: the user's own ↵ still sends what is there.
    fireEvent.keyDown(composer(), { key: 'Enter', code: 'Enter', keyCode: 13 });
    await waitFor(() => expect(sent()).toHaveLength(1));
  });

  it('neither clears the composer nor hides the panel on the ⎋ that dismisses a candidate', async () => {
    const user = await renderAsk();
    await user.type(composer(), 'nihon');

    fireEvent.keyDown(composer(), { key: 'Escape', code: 'Escape', ...COMPOSING });
    fireEvent.keyDown(composer(), { key: 'Escape', code: 'Escape', ...JUST_ENDED });
    await act(async () => {});

    expect(composer()).toHaveValue('nihon');
    expect(called('hide_surface')).toHaveLength(0);
  });

  it('does not expand a saved prompt on a ⇥ the input method is using', async () => {
    const user = await renderAsk();
    await user.type(composer(), 'tr hello');
    expect(screen.getByLabelText('Matching saved prompts')).toHaveTextContent('Translate to French');

    fireEvent.keyDown(composer(), { key: 'Tab', code: 'Tab', ...COMPOSING });
    await act(async () => {});

    expect(composer()).toHaveValue('tr hello');
  });
});

describe('AskSurface — follow-up thread', () => {
  it('keeps the same conversation id across follow-ups', async () => {
    const user = await renderAsk();
    await ask(user, 'first question');
    delta('first answer');
    done();

    await ask(user, 'second question');
    delta('second answer');

    expect(sent()).toHaveLength(2);
    expect(convOf(1)).toBe(convOf(0));
    for (const text of ['first question', 'first answer', 'second question', 'second answer']) {
      expect(screen.getByText(text)).toBeInTheDocument();
    }
  });

  it('refuses a second send while one is still streaming', async () => {
    const user = await renderAsk();
    await ask(user, 'first');
    await user.type(composer(), 'second');
    await user.keyboard('{Enter}');
    // Still one request; the composer keeps the text rather than dropping it.
    expect(sent()).toHaveLength(1);
    expect(composer()).toHaveValue('second');
  });

  it('starts a fresh conversation on ⌘N', async () => {
    const user = await renderAsk();
    await ask(user, 'a question');
    delta('an answer');
    done();

    await user.keyboard('{Meta>}n{/Meta}');

    expect(screen.queryByText('a question')).toBeNull();
    await ask(user, 'unrelated');
    expect(convOf(1)).not.toBe(convOf(0));
    expect(messagesOf(1)).toEqual([{ role: 'user', content: 'unrelated' }]);
  });
});

describe('AskSurface — selected-text context', () => {
  beforeEach(() => {
    selection = SELECTED_TEXT;
  });

  it('offers the frontmost selection as a visible chip with a character count', async () => {
    await renderAsk();
    expect(await screen.findByText('Selected text')).toBeInTheDocument();
    expect(screen.getByText('23 characters')).toBeInTheDocument();
  });

  it('takes the opening’s capture from the host, and reads none of its own', async () => {
    // In the hub, Rust's one read per opening is the hub's (`fresh: true`, `useSelection`). Ask
    // reading again could reach Rust before it and find nothing, or read twice; so the hub hands
    // its capture down, and Ask asks for none.
    const user = userEvent.setup();
    render(
      <AskSurface
        selection={{ text: SELECTED_TEXT, chars: SELECTED_TEXT.length, truncated: false, appName: 'Mail', bundleId: 'com.apple.mail' }}
      />,
    );
    await waitFor(() => expect(footerModel()).toHaveTextContent('Opus 5'));
    expect(await screen.findByText('Mail')).toBeInTheDocument();
    expect(called('ask_selection')).toEqual([]);
    await ask(user, 'explain this');
    expect(messagesOf(0)[0]?.content).toBe(`explain this\n\nContext from Mail:\n"""\n${SELECTED_TEXT}\n"""`);
  });

  it('adopts the host’s capture when it lands after Ask is on screen', async () => {
    // A show onto the Ask tab: the hub's fresh read answers a moment after Ask arrived.
    const view = render(<AskSurface selection={null} />);
    await waitFor(() => expect(footerModel()).toHaveTextContent('Opus 5'));
    expect(screen.queryByText('Mail')).toBeNull();

    view.rerender(
      <AskSurface
        selection={{ text: SELECTED_TEXT, chars: SELECTED_TEXT.length, truncated: false, appName: 'Mail', bundleId: null }}
      />,
    );

    expect(await screen.findByText('Mail')).toBeInTheDocument();
    expect(screen.getByText('23 characters')).toBeInTheDocument();
    expect(called('ask_selection')).toEqual([]);
  });

  it('names the app the selection came from, now that ask_selection says which', async () => {
    // `get_selected_text` sent the text alone, so the chip could only ever say "Selected text";
    // `ask_selection` names the application, and the user can see where the context is from
    // before anything is sent (spec §8.4).
    selectionApp = 'Safari';
    const user = await renderAsk();
    expect(await screen.findByText('Safari')).toBeInTheDocument();
    // Mounted on its own (no host capture), Ask reads the selection itself, without `fresh`.
    expect(called('ask_selection').map((c) => c.args)).toEqual([{}]);
    await ask(user, 'explain this');
    expect(messagesOf(0)[0]?.content).toBe(`explain this\n\nContext from Safari:\n"""\n${SELECTED_TEXT}\n"""`);
  });

  it('sends the attached context inside the question, and records it on the turn', async () => {
    const user = await renderAsk();
    await screen.findByText('Selected text');
    await ask(user, 'explain this');

    expect(messagesOf(0)).toEqual([
      { role: 'user', content: `explain this\n\nContext:\n"""\n${SELECTED_TEXT}\n"""` },
    ]);
    expect(screen.getByText(/^Sent with 23 characters$/)).toBeInTheDocument();
  });

  it('detaches the chip with ⌘⇧↵ and then sends nothing implicitly', async () => {
    const user = await renderAsk();
    await screen.findByText('Selected text');

    await user.keyboard('{Meta>}{Shift>}{Enter}{/Shift}{/Meta}');

    expect(screen.queryByText('23 characters')).toBeNull();
    await ask(user, 'plain question');
    expect(messagesOf(0)).toEqual([{ role: 'user', content: 'plain question' }]);
  });

  it('detaches the chip from its own button too', async () => {
    const user = await renderAsk();
    await screen.findByText('Selected text');
    await user.click(screen.getByRole('button', { name: 'Detach context' }));
    expect(screen.queryByText('23 characters')).toBeNull();
  });

  it('does not attach the context again on a follow-up', async () => {
    const user = await renderAsk();
    await screen.findByText('Selected text');
    await ask(user, 'first');
    done();
    await ask(user, 'follow up');

    const thread = messagesOf(1);
    // The first turn keeps the attachment it was answered with — the thread has to
    // stay coherent — but the new question carries nothing the user did not attach.
    expect(thread[0]?.content).toContain(SELECTED_TEXT);
    expect(thread[thread.length - 1]).toEqual({ role: 'user', content: 'follow up' });
  });

  it('shows a truncation indicator and sends only what it promised', async () => {
    settings = { 'ai.contextCharLimit': 10 };
    const user = await renderAsk();

    expect(await screen.findByText('10 of 23 characters')).toBeInTheDocument();
    expect(screen.getByText('truncated')).toBeInTheDocument();

    await ask(user, 'q');
    const content = messagesOf(0)[0]?.content ?? '';
    expect(content).toContain(SELECTED_TEXT.slice(0, 10));
    expect(content).not.toContain(SELECTED_TEXT);
  });

  it('shows exactly what will be sent when the chip is expanded', async () => {
    const user = await renderAsk();
    await user.click(await screen.findByText('Selected text'));
    expect(screen.getByLabelText('Context that will be sent')).toHaveTextContent(SELECTED_TEXT);
  });

  it('shows no chip when nothing was selected in the frontmost app', async () => {
    selection = null;
    await renderAsk();
    expect(screen.queryByRole('button', { name: 'Detach context' })).toBeNull();
  });
});

describe('AskSurface — model switching', () => {
  it('switches provider and model with ⌘M and remembers the choice', async () => {
    const user = await renderAsk();

    await user.keyboard('{Meta>}m{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Choose a provider and model' });
    await user.type(within(dialog).getByLabelText('Filter models…'), 'llama');
    await user.keyboard('{Enter}');

    await waitFor(() => expect(footerModel()).toHaveTextContent('Llama 3.3 70B'));
    expect(called('set_setting').map((c) => c.args)).toEqual([
      { key: 'ai.defaultProvider', value: 'compatible' },
      { key: 'ai.defaultModel', value: 'llama3.3:70b' },
    ]);
  });

  it('sends to the newly chosen model', async () => {
    const user = await renderAsk();
    await user.keyboard('{Meta>}m{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Choose a provider and model' });
    await user.click(within(dialog).getByText('Llama 3.3 70B'));

    await ask(user, 'q');
    expect(sent()[0]?.args).toMatchObject({ provider: 'compatible', model: 'llama3.3:70b' });
  });

  it('badges locally-served models, so "nothing leaves this machine" is visible', async () => {
    const user = await renderAsk();
    await user.keyboard('{Meta>}m{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Choose a provider and model' });

    const localRow = within(dialog).getByText('Llama 3.3 70B').closest('[role="option"]');
    expect(localRow).not.toBeNull();
    expect(within(localRow as HTMLElement).getByText('Local')).toBeInTheDocument();

    const hostedRow = within(dialog).getByText('Opus 5').closest('[role="option"]');
    expect(within(hostedRow as HTMLElement).queryByText('Local')).toBeNull();
  });

  it('names the provider that has no key instead of leaving it out', async () => {
    // It offers no models, so it produces no rows — and a provider with no rows is
    // invisible, which would make ⌘M the one place that cannot fix it. So it heads a group
    // of its own, saying so.
    const user = await renderAsk();
    await user.keyboard('{Meta>}m{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Choose a provider and model' });

    const gemini = providerHeader(dialog, 'Google Gemini');
    expect(gemini).toHaveTextContent('No key');
    expect(within(gemini).getByRole('button', { name: 'Add key for Google Gemini' })).toBeInTheDocument();
    // And a configured one says that a key is saved, rather than being bare rows.
    expect(providerHeader(dialog, 'Anthropic')).toHaveTextContent('Key saved');
  });

  it('shows the endpoint objection beside the provider it belongs to', async () => {
    endpointObjection = 'ai.compatibleBaseUrl is http://10.0.0.9:11434/v1 — plaintext HTTP to a remote host.';
    const user = await renderAsk();
    await user.keyboard('{Meta>}m{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Choose a provider and model' });

    const compatible = providerHeader(dialog, 'OpenAI-compatible');
    expect(compatible).toHaveTextContent('plaintext HTTP to a remote host');
    // A key would not fix a URL, so none is offered for this one — while the
    // keyless provider beside it still gets its button.
    expect(within(compatible).queryByRole('button')).toBeNull();
    expect(within(dialog).getAllByRole('button', { name: /^Add key for/ })).toHaveLength(1);
  });

  it('asks the backend for the catalogue once, and only again on Refresh', async () => {
    const user = await renderAsk();
    expect(called('list_ai_providers')).toHaveLength(1);

    await user.keyboard('{Meta>}m{/Meta}');
    await screen.findByRole('dialog', { name: 'Choose a provider and model' });
    await user.keyboard('{Escape}');
    await user.keyboard('{Meta>}m{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Choose a provider and model' });

    // Every open would otherwise be one network round trip per configured provider.
    expect(called('list_ai_providers')).toHaveLength(1);

    await user.click(within(dialog).getByRole('button', { name: 'Refresh' }));
    await waitFor(() => expect(called('list_ai_providers')).toHaveLength(2));
  });

  it('restores the remembered choice on the next open', async () => {
    settings = { 'ai.defaultProvider': 'compatible', 'ai.defaultModel': 'llama3.3:70b' };
    render(<AskSurface />);
    await waitFor(() => expect(footerModel()).toHaveTextContent('Llama 3.3 70B'));
    // Not merely displayed — it is what the next send actually uses.
    const user = userEvent.setup();
    await ask(user, 'q');
    expect(sent()[0]?.args).toMatchObject({ provider: 'compatible', model: 'llama3.3:70b' });
  });

  it('closes the picker on Esc without changing the model', async () => {
    const user = await renderAsk();
    await user.keyboard('{Meta>}m{/Meta}');
    await screen.findByRole('dialog', { name: 'Choose a provider and model' });
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(called('set_setting')).toHaveLength(0);
  });
});

describe('AskSurface — the missing key', () => {
  const keyField = (provider = 'Google Gemini'): HTMLElement => screen.getByLabelText(`${provider} API key`);

  it('offers a field instead of sending to a provider with no key', async () => {
    const user = await renderAsk();
    await user.type(composer(), 'g what is a monad');
    await user.keyboard('{Enter}');

    // Nothing left the machine: the gate is checked from the catalogue before the
    // request, not inferred from a failure afterwards.
    expect(sent()).toHaveLength(0);
    expect(await screen.findByLabelText('Add an API key for Google Gemini')).toBeInTheDocument();
    // And the question is still there, because it is about to be asked.
    expect(composer()).toHaveValue('g what is a monad');
  });

  it('stores the key and then sends the question that was waiting', async () => {
    const user = await renderAsk();
    await user.type(composer(), 'g what is a monad');
    await user.keyboard('{Enter}');
    await screen.findByLabelText('Add an API key for Google Gemini');

    await user.type(keyField(), FIXTURE_KEY);
    await user.click(screen.getByRole('button', { name: 'Save and send' }));

    await waitFor(() => expect(called('set_ai_key')).toHaveLength(1));
    expect(called('set_ai_key')[0]?.args).toEqual({ provider: 'gemini', key: FIXTURE_KEY });
    await waitFor(() => expect(sent()).toHaveLength(1));
    expect(sent()[0]?.args).toMatchObject({ provider: 'gemini', model: 'gemini-2.5-pro' });
    expect(messagesOf(0)).toEqual([{ role: 'user', content: 'what is a monad' }]);
  });

  it('re-reads the catalogue after storing a key, so the panel stops saying "no key"', async () => {
    const user = await renderAsk();
    await user.type(composer(), 'g hello');
    await user.keyboard('{Enter}');
    await screen.findByLabelText('Add an API key for Google Gemini');
    await user.type(keyField(), FIXTURE_KEY);
    await user.click(screen.getByRole('button', { name: 'Save and send' }));

    await waitFor(() => expect(called('list_ai_providers')).toHaveLength(2));
    await user.keyboard('{Meta>}m{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Choose a provider and model' });
    expect(within(dialog).getByText('Gemini 2.5 Pro')).toBeInTheDocument();
    expect(providerHeader(dialog, 'Google Gemini')).toHaveTextContent('Key saved');
  });

  it('never keeps or displays the key it was given', async () => {
    const user = await renderAsk();
    await user.type(composer(), 'g hello');
    await user.keyboard('{Enter}');
    await screen.findByLabelText('Add an API key for Google Gemini');

    const field = keyField();
    // Not readable by anything watching the DOM, and empty on arrival: there is no
    // command that returns a stored key, so a field that showed one would be lying.
    expect(field).toHaveAttribute('type', 'password');
    expect(field).toHaveValue('');

    await user.type(field, FIXTURE_KEY);
    await user.click(screen.getByRole('button', { name: 'Save and send' }));
    await waitFor(() => expect(sent()).toHaveLength(1));

    // The prompt is gone, so nothing is still holding the value, and exactly one
    // command ever carried it.
    expect(screen.queryByLabelText('Google Gemini API key')).toBeNull();
    expect(calls.filter((c) => 'key' in c.args).map((c) => c.cmd)).toEqual(['set_ai_key']);
  });

  it('offers the same field from ⌘M, for a provider the user has not set up', async () => {
    const user = await renderAsk();
    await user.keyboard('{Meta>}m{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Choose a provider and model' });
    await user.click(within(dialog).getByRole('button', { name: 'Add key for Google Gemini' }));

    expect(screen.queryByRole('dialog')).toBeNull();
    expect(await screen.findByLabelText('Add an API key for Google Gemini')).toBeInTheDocument();
  });

  it('never sends a draft when a key is saved from ⌘M — only a question the user already sent (#11)', async () => {
    // The bug hunt's #11: saving a key sent whatever the composer held, so a half-written
    // question went to the provider the moment its key was stored — and the button said so.
    const user = await renderAsk();
    await user.type(composer(), 'a draft I have not sent');
    await user.keyboard('{Meta>}m{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Choose a provider and model' });
    await user.click(within(dialog).getByRole('button', { name: 'Add key for Google Gemini' }));

    await user.type(await screen.findByLabelText('Google Gemini API key'), FIXTURE_KEY);
    expect(screen.queryByRole('button', { name: 'Save and send' })).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Save' }));

    await waitFor(() => expect(called('set_ai_key')).toHaveLength(1));
    await waitFor(() => expect(screen.queryByLabelText('Add an API key for Google Gemini')).toBeNull());
    expect(sent()).toHaveLength(0);
    expect(composer()).toHaveValue('a draft I have not sent');
  });

  it('never carries a key typed for one provider into another’s field, or into a reopened one', async () => {
    // The review's repro: the prompt was one component instance whose typed value survived a
    // change of provider, so Gemini's text sat in Anthropic's field and Save sent it as
    // Anthropic's key.
    const user = await renderAsk();
    const openFor = async (button: string) => {
      await user.keyboard('{Meta>}m{/Meta}');
      const dialog = await screen.findByRole('dialog', { name: 'Choose a provider and model' });
      await user.click(within(dialog).getByRole('button', { name: button }));
    };

    await openFor('Add key for Google Gemini');
    await user.type(screen.getByLabelText('Google Gemini API key'), 'typed-for-gemini');

    await openFor('Replace key for Anthropic');
    expect(screen.getByLabelText('Anthropic API key')).toHaveValue('');

    await user.type(screen.getByLabelText('Anthropic API key'), 'typed-for-anthropic');
    await openFor('Replace key for Anthropic');
    expect(screen.getByLabelText('Anthropic API key')).toHaveValue('');
    expect(called('set_ai_key')).toHaveLength(0);
  });

  it('replaces a stored key from ⌘M, never showing the one it replaces', async () => {
    // A key that stopped working could not be swapped from Ask: the prompt was reachable
    // only while a key was missing.
    const user = await renderAsk();
    await user.keyboard('{Meta>}m{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Choose a provider and model' });
    await user.click(within(dialog).getByRole('button', { name: 'Replace key for Anthropic' }));

    const prompt = await screen.findByLabelText('Replace the API key for Anthropic');
    expect(prompt).toHaveTextContent('Replace the Anthropic API key');
    const field = within(prompt).getByLabelText('Anthropic API key');
    expect(field).toHaveAttribute('type', 'password');
    expect(field).toHaveValue('');

    await user.type(field, FIXTURE_KEY);
    await user.click(within(prompt).getByRole('button', { name: 'Save' }));

    await waitFor(() => expect(called('set_ai_key')[0]?.args).toEqual({ provider: 'anthropic', key: FIXTURE_KEY }));
    await waitFor(() => expect(screen.queryByLabelText('Replace the API key for Anthropic')).toBeNull());
    expect(sent()).toHaveLength(0);
  });

  it('offers a key on a first run, when there is no model to send to at all', async () => {
    keys = new Set();
    endpointObjection = 'ai.compatibleBaseUrl is empty — set it to a local server, or pick a hosted provider.';
    settings = { 'ai.defaultProvider': 'anthropic' };

    const user = userEvent.setup();
    render(<AskSurface />);
    await waitFor(() => expect(footerModel()).toHaveTextContent('No model'));

    await user.type(composer(), 'why is the sky blue');
    await user.keyboard('{Enter}');

    // A dead end here is the first thing a new user would meet, so the provider
    // `ai.defaultProvider` names gets a field rather than a toast.
    const prompt = await screen.findByLabelText('Add an API key for Anthropic');
    expect(sent()).toHaveLength(0);

    await user.type(within(prompt).getByLabelText('Anthropic API key'), FIXTURE_KEY);
    await user.click(within(prompt).getByRole('button', { name: 'Save and send' }));

    await waitFor(() => expect(sent()).toHaveLength(1));
    expect(sent()[0]?.args).toMatchObject({ provider: 'anthropic', model: 'claude-opus-5' });
    expect(messagesOf(0)).toEqual([{ role: 'user', content: 'why is the sky blue' }]);
    await waitFor(() => expect(footerModel()).toHaveTextContent('Opus 5'));
  });

  it('keeps the question when the prompt is dismissed with Esc', async () => {
    const user = await renderAsk();
    await user.type(composer(), 'g hello');
    await user.keyboard('{Enter}');
    await screen.findByLabelText('Add an API key for Google Gemini');

    await user.keyboard('{Escape}');

    expect(screen.queryByLabelText('Add an API key for Google Gemini')).toBeNull();
    expect(composer()).toHaveValue('g hello');
    expect(called('set_ai_key')).toHaveLength(0);
    // Esc dismissed the prompt; it did not also hide the panel.
    expect(called('hide_surface')).toHaveLength(0);
  });

  it('says what is wrong with a refused endpoint rather than sending to it', async () => {
    endpointObjection = 'ai.compatibleBaseUrl is http://10.0.0.9:11434/v1 — plaintext HTTP to a remote host.';
    const user = await renderAsk();

    await user.type(composer(), 'loc summarise this');
    await user.keyboard('{Enter}');

    expect(sent()).toHaveLength(0);
    const status = await screen.findByRole('status');
    expect(status).toHaveTextContent('plaintext HTTP to a remote host');
    // No key field: a key is not what is wrong.
    expect(screen.queryByLabelText(/API key$/)).toBeNull();
  });

  it('offers a key when the send is rejected because one went away', async () => {
    // The catalogue said there was a key; by the time the request went out there
    // was not. The provider's own words stay on the thread, with a field beside them.
    const user = await renderAsk();
    sendResponse = async () => {
      keys.delete('anthropic');
      throw new Error('no API key stored for anthropic');
    };

    await ask(user, 'q');

    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent('no API key stored for anthropic');
    expect(await screen.findByLabelText('Add an API key for Anthropic')).toBeInTheDocument();
  });
});

describe('AskSurface — provider errors', () => {
  it('shows the provider status and message verbatim, never a generic failure', async () => {
    const user = await renderAsk();
    await ask(user, 'q');

    act(() => {
      emitMock('ai:error', {
        conversationId: convOf(),
        turnId: turnOf(),
        status: 429,
        message: 'rate_limit_error: token rate limit exceeded, retry after 21s',
      });
    });

    const alert = screen.getByRole('alert');
    expect(alert).toHaveTextContent('HTTP 429');
    expect(alert).toHaveTextContent('rate_limit_error: token rate limit exceeded, retry after 21s');
  });

  it('offers to replace a rejected key right there, without replacing the real message', async () => {
    // The hint used to send the user to "this provider's API key in Settings", a control
    // that did not exist.
    const user = await renderAsk();
    await ask(user, 'q');

    act(() => {
      emitMock('ai:error', {
        conversationId: convOf(),
        turnId: turnOf(),
        status: 401,
        message: 'authentication_error: invalid x-api-key',
      });
    });

    const alert = screen.getByRole('alert');
    expect(alert).toHaveTextContent('HTTP 401');
    expect(alert).toHaveTextContent('invalid x-api-key');
    expect(alert).toHaveTextContent('Replace the Anthropic API key, then send again.');

    await user.click(within(alert).getByRole('button', { name: 'Replace key for Anthropic' }));
    const prompt = await screen.findByLabelText('Replace the API key for Anthropic');
    expect(within(prompt).getByLabelText('Anthropic API key')).toHaveFocus();
  });

  it('reports a rejected ask_send with the backend’s own words', async () => {
    sendResponse = async () => {
      throw new Error("'gpt-9' is not a model openai offers");
    };
    const user = await renderAsk();
    await ask(user, 'q');

    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent('Request failed');
    expect(alert).toHaveTextContent("'gpt-9' is not a model openai offers");
  });

  it('keeps a partial answer visible when the stream fails halfway', async () => {
    const user = await renderAsk();
    await ask(user, 'q');
    delta('half of an answer');
    act(() => {
      emitMock('ai:error', { conversationId: convOf(), turnId: turnOf(), status: 500, message: 'upstream connect error' });
    });

    expect(screen.getByText('half of an answer')).toBeInTheDocument();
    expect(screen.getByRole('alert')).toHaveTextContent('upstream connect error');
  });

  it('retries the failed question without making the user type it again', async () => {
    // The error said “try again” but offered no control, and dispatch had already emptied the
    // composer. The only way to follow its advice was to reconstruct the question from memory.
    // Retry is an explicit second send of the same wire question, in the same conversation, with
    // one visible user turn and a fresh turn id for the new stream.
    const user = await renderAsk();
    await ask(user, 'the question worth keeping');
    const conversationId = convOf();
    const failedTurn = turnOf();
    act(() => {
      emitMock('ai:error', {
        conversationId,
        turnId: failedTurn,
        status: 503,
        message: 'provider overloaded',
      });
    });

    const alert = screen.getByRole('alert');
    // Settings can move while the failed turn is waiting on screen. Retry belongs to that turn,
    // so it must not silently send the same thread to the newly selected provider or model.
    changeSetting('ai.defaultProvider', 'compatible');
    changeSetting('ai.defaultModel', 'llama3.3:70b');
    await waitFor(() => expect(footerModel()).toHaveTextContent('Llama 3.3 70B'));
    await user.click(within(alert).getByRole('button', { name: 'Retry' }));

    await waitFor(() => expect(sent()).toHaveLength(2));
    expect(sent()[1]?.args).toMatchObject({ conversationId, provider: 'anthropic', model: 'claude-opus-5' });
    expect(turnOf(1)).not.toBe(failedTurn);
    expect(messagesOf(1)).toEqual([{ role: 'user', content: 'the question worth keeping' }]);
    expect(document.querySelectorAll('.ask-turn-user')).toHaveLength(1);
    expect(screen.queryByRole('alert')).toBeNull();
    expect(screen.getByText('Thinking…')).toBeInTheDocument();
  });

  it('retries the exact attached question rather than dropping or duplicating its context', async () => {
    // The composer no longer owns an attachment after the first send. The user turn's `sent`
    // field is the durable account of what went out, so retry must use it byte for byte instead
    // of rebuilding from the now-empty chips or folding it into the visible question.
    selection = SELECTED_TEXT;
    const user = await renderAsk();
    await screen.findByText('Selected text');
    await ask(user, 'explain this');
    const first = messagesOf(0);
    act(() => {
      emitMock('ai:error', {
        conversationId: convOf(),
        turnId: turnOf(),
        status: 500,
        message: 'upstream connect error',
      });
    });

    await user.click(within(screen.getByRole('alert')).getByRole('button', { name: 'Retry' }));
    await waitFor(() => expect(sent()).toHaveLength(2));

    expect(messagesOf(1)).toEqual(first);
    expect(messagesOf(1)[0]?.content.match(new RegExp(SELECTED_TEXT, 'g'))).toHaveLength(1);
    expect(screen.getByText('explain this')).toBeInTheDocument();
    expect(screen.queryByText(`explain this\n\nContext:\n\"\"\"\n${SELECTED_TEXT}`)).toBeNull();
  });

  it('does not draw a Retry control on an old failure after the conversation moved on', async () => {
    // Retrying an older failure under later turns would fork the conversation, not repeat its last
    // action. A visible button that the hook correctly refuses would be a dead control, so it is
    // removed as soon as a follow-up becomes the last turn.
    const user = await renderAsk();
    await ask(user, 'first');
    act(() => {
      emitMock('ai:error', {
        conversationId: convOf(),
        turnId: turnOf(),
        status: 500,
        message: 'first failed',
      });
    });
    expect(within(screen.getByRole('alert')).getByRole('button', { name: 'Retry' })).toBeInTheDocument();

    await ask(user, 'continue instead');

    expect(within(screen.getByRole('alert')).queryByRole('button', { name: 'Retry' })).toBeNull();
    expect(screen.getByText('Thinking…')).toBeInTheDocument();
  });

  it('says so when no provider is configured at all, rather than doing nothing', async () => {
    catalogueOverride = [];
    const user = userEvent.setup();
    render(<AskSurface />);
    await waitFor(() => expect(footerModel()).toHaveTextContent('No model'));

    await user.type(composer(), 'a question');
    await user.keyboard('{Enter}');

    expect(sent()).toHaveLength(0);
    expect(await screen.findByRole('status')).toHaveTextContent('No provider configured yet');
  });
});

describe('AskSurface — empty state', () => {
  it('shows the model, recent conversations and saved prompts instead of a blank box', async () => {
    await renderAsk();
    expect(await screen.findByText('Why is my NSPanel stealing focus?')).toBeInTheDocument();
    expect(screen.getByText('Rewrite this changelog entry')).toBeInTheDocument();
    expect(screen.getByText('Translate to French')).toBeInTheDocument();
    expect(screen.getByText('tr')).toBeInTheDocument();
  });

  it('arms a saved prompt when its row is clicked', async () => {
    const user = await renderAsk();
    await user.click(await screen.findByText('Translate to French'));
    expect(composer()).toHaveValue('tr ');
  });

  it('gives way to the thread once a question has been asked', async () => {
    const user = await renderAsk();
    await ask(user, 'a question');
    expect(screen.queryByText('Rewrite this changelog entry')).toBeNull();
  });
});

describe('AskSurface — nothing set up yet', () => {
  /**
   * "if nothing is configured for the AI provider, then it asks you to configure the AI thing"
   * — the Ask tab is always on screen now, so the first thing many people see in it is a
   * provider with no key. The empty state says what to do and offers the control that does
   * it, rather than a model pill reading "No model configured".
   */
  async function renderUnconfigured(): Promise<User> {
    const user = userEvent.setup();
    render(<AskSurface />);
    await waitFor(() => expect(called('list_ai_providers').length).toBeGreaterThan(0));
    return user;
  }

  it('asks for the default provider\'s API key, and takes it right there', async () => {
    keys = new Set();
    settings = { 'ai.defaultProvider': 'anthropic' };
    catalogueOverride = null;
    // No key anywhere, and the key-less endpoint refused, so nothing can answer yet.
    endpointObjection = 'refused';
    const user = await renderUnconfigured();

    const setup = await screen.findByRole('region', { name: 'Set up Ask' });
    expect(setup).toHaveTextContent(/Add your Anthropic API key to start/);
    await user.click(within(setup).getByRole('button', { name: 'Add an Anthropic API key' }));

    await user.type(screen.getByLabelText('Anthropic API key'), FIXTURE_KEY);
    await user.click(screen.getByRole('button', { name: 'Save' }));

    await waitFor(() => expect(called('set_ai_key')[0]?.args).toEqual({ provider: 'anthropic', key: FIXTURE_KEY }));
    // Once a model can answer, the setup gives way to the ordinary empty state.
    await waitFor(() => expect(screen.queryByRole('region', { name: 'Set up Ask' })).toBeNull());
    expect(footerModel()).toHaveTextContent('Opus 5');
  });

  it('asks for the key of a provider chosen in Settings, not the one chosen before', async () => {
    keys = new Set();
    settings = { 'ai.defaultProvider': 'anthropic' };
    endpointObjection = 'refused';
    await renderUnconfigured();
    expect(await screen.findByRole('region', { name: 'Set up Ask' })).toHaveTextContent(/Anthropic API key/);

    changeSetting('ai.defaultProvider', 'gemini');
    await waitFor(() =>
      expect(screen.getByRole('region', { name: 'Set up Ask' })).toHaveTextContent(/Google Gemini API key/),
    );
  });

  it('asks you to choose a model when the provider needs no key', async () => {
    // A hosted OpenAI-compatible endpoint (Groq, OpenRouter) that answers nothing: no key would
    // help, and it already sent off the Mac, so the way on is to choose a model.
    keys = new Set();
    settings = { 'ai.defaultProvider': 'compatible' };
    catalogueOverride = [
      {
        id: 'compatible',
        name: 'OpenAI-compatible',
        configured: true,
        keyStored: false,
        requiresKey: false,
        local: false,
        endpointObjection: null,
        models: [],
        error: 'connection refused',
      },
    ];
    const user = await renderUnconfigured();

    const setup = await screen.findByRole('region', { name: 'Set up Ask' });
    expect(setup).toHaveTextContent(/Choose a model to start/);
    await user.click(within(setup).getByRole('button', { name: /^Choose a model/ }));

    expect(await screen.findByRole('dialog', { name: 'Choose a provider and model' })).toBeInTheDocument();
  });

  it('waits for a provider on this Mac that cannot answer yet, and says it will not send elsewhere', async () => {
    // It said "Choose a model to start" here, beside a key for Anthropic it would then have
    // fallen back to. The owner's rule from 0.3.0: adding a key never moves questions off the Mac
    // unless the user picks that provider (`resolveChoice`, `setupNeed`'s `held`).
    keys = new Set(['anthropic']);
    settings = { 'ai.defaultProvider': 'compatible' };
    endpointObjection = 'refused';
    const user = await renderUnconfigured();

    const setup = await screen.findByRole('region', { name: 'Set up Ask' });
    expect(setup).toHaveTextContent('refused');
    expect(setup).toHaveTextContent(/rather than send your question off this Mac/);
    await user.click(within(setup).getByRole('button', { name: /^Choose another model/ }));

    expect(await screen.findByRole('dialog', { name: 'Choose a provider and model' })).toBeInTheDocument();
    expect(sent()).toEqual([]);
  });

  it('stays out of the way once a model can answer', async () => {
    await renderAsk();
    expect(screen.queryByRole('region', { name: 'Set up Ask' })).toBeNull();
  });
});

describe('AskSurface — saved prompts', () => {
  it('surfaces the matching saved prompt as the keyword is typed', async () => {
    const user = await renderAsk();
    await user.type(composer(), 'tr');
    expect(screen.getByLabelText('Matching saved prompts')).toHaveTextContent('Translate to French');
  });

  it('expands the template on send, substituting what followed the keyword', async () => {
    const user = await renderAsk();
    await ask(user, 'tr good morning');
    expect(messagesOf(0)[0]?.content).toBe('Translate to French:\n\ngood morning');
  });

  it('expands the template into the composer on ⇥, so it can be edited first', async () => {
    const user = await renderAsk();
    await user.type(composer(), 'tr hello');
    await user.keyboard('{Tab}');
    expect(composer()).toHaveValue('Translate to French:\n\nhello');
  });

  it('inlines the attached selection rather than sending it twice', async () => {
    selection = SELECTED_TEXT;
    const user = await renderAsk();
    await screen.findByText('Selected text');
    await ask(user, 'ex');

    // The template already carries the selection, so no second copy is fenced on
    // after it — that would duplicate it in the request and bill for it twice.
    expect(messagesOf(0)).toEqual([{ role: 'user', content: `Explain this:\n\n${SELECTED_TEXT}` }]);
  });
});

describe('AskSurface — conversation history', () => {
  it('resumes a past conversation from ⌘Y', async () => {
    const user = await renderAsk();
    await user.keyboard('{Meta>}y{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Recent conversations' });

    await user.click(within(dialog).getByText('Why is my NSPanel stealing focus?'));

    expect(await screen.findByText('Answer from the archive.')).toBeInTheDocument();
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('continues a resumed conversation in place, replaying it to the provider', async () => {
    const user = await renderAsk();
    await user.keyboard('{Meta>}y{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Recent conversations' });
    await user.click(within(dialog).getByText('Why is my NSPanel stealing focus?'));
    await screen.findByText('Answer from the archive.');

    await ask(user, 'and the collection behaviour?');

    expect(convOf(0)).toBe('conv-archive');
    expect(messagesOf(0)).toEqual([
      { role: 'user', content: 'Why is my NSPanel stealing focus?' },
      { role: 'assistant', content: 'Answer from the archive.' },
      { role: 'user', content: 'and the collection behaviour?' },
    ]);
  });

  it('stops a turn that is still streaming before it opens another conversation', async () => {
    // `resume` replaced the thread and forgot the open turn without telling Rust, so the
    // answer went on streaming — at the user's expense, at the provider — into nothing.
    const user = await renderAsk();
    await ask(user, 'a question still being answered');
    const streaming = convOf();
    delta('half');

    await user.keyboard('{Meta>}y{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Recent conversations' });
    await user.click(within(dialog).getByText('Why is my NSPanel stealing focus?'));
    await screen.findByText('Answer from the archive.');

    expect(called('ask_cancel').map((c) => c.args)).toContainEqual({ conversationId: streaming });
    // And the stopped stream's words do not land in the thread that replaced it.
    delta(' and more', streaming, turnOf());
    expect(screen.queryByText(/and more/)).toBeNull();
  });

  it('deleting the open thread starts a new one', async () => {
    // A thread deleted from ⌘Y while it is on screen would otherwise go on taking follow-ups
    // under an id that no longer exists — each one kept again as a new thread with half its
    // history missing.
    settings['hotkey.delete'] = 'Alt+Backspace';
    const user = await renderAsk();
    await user.keyboard('{Meta>}y{/Meta}');
    let dialog = await screen.findByRole('dialog', { name: 'Recent conversations' });
    await user.click(within(dialog).getByText('Why is my NSPanel stealing focus?'));
    await screen.findByText('Answer from the archive.');

    await user.keyboard('{Meta>}y{/Meta}');
    dialog = await screen.findByRole('dialog', { name: 'Recent conversations' });
    const field = within(dialog).getByLabelText('Search conversations…');
    fireEvent.keyDown(field, { key: 'Backspace', code: 'Backspace', altKey: true });
    expect(called('delete_conversation')).toHaveLength(0);
    await waitFor(() => expect(dialog).toHaveTextContent('Press ↵ to delete'));
    pressDecidedEnter(field);

    await waitFor(() => expect(called('delete_conversation').map((c) => c.args)).toEqual([{ id: 'conv-archive' }]));
    expect(await screen.findByText('Deleted.')).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByText('Answer from the archive.')).toBeNull());
  });

  it('says so when the conversation was already gone, or could not be deleted', async () => {
    settings['hotkey.delete'] = 'Alt+Backspace';
    const user = await renderAsk();
    const deleteFirstRow = async () => {
      await user.keyboard('{Meta>}y{/Meta}');
      const dialog = await screen.findByRole('dialog', { name: 'Recent conversations' });
      const field = within(dialog).getByLabelText('Search conversations…');
      fireEvent.keyDown(field, { key: 'Backspace', code: 'Backspace', altKey: true });
      await waitFor(() => expect(dialog).toHaveTextContent('Press ↵ to delete'));
      pressDecidedEnter(field);
    };

    deleteAnswer = async () => false;
    await deleteFirstRow();
    expect(await screen.findByText('That conversation was already gone.')).toBeInTheDocument();

    await user.keyboard('{Escape}');
    deleteAnswer = async () => {
      throw new Error('database is locked');
    };
    await deleteFirstRow();
    expect(await screen.findByText('Could not delete it: database is locked')).toBeInTheDocument();
  });

  it('the archive lists a conversation saved since Ask was opened', async () => {
    // Ask keeps each turn as it ends, so the archive the panel loaded at mount is stale by the
    // first answer; ⌘Y reads it again when it opens.
    const saved = { ...RECENTS[0]!, id: 'conv-new', title: 'A question asked just now', preview: 'A question asked just now' };
    let asked = 0;
    listAnswer = async () => (++asked === 1 ? RECENTS : [saved, ...RECENTS]);
    const user = await renderAsk();
    await user.keyboard('{Meta>}y{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Recent conversations' });

    expect(await within(dialog).findByText('A question asked just now')).toBeInTheDocument();
  });

  it('searches the backend rather than only the preloaded rows', async () => {
    const user = await renderAsk();
    await user.keyboard('{Meta>}y{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Recent conversations' });
    await user.type(within(dialog).getByLabelText('Search conversations…'), 'nspanel');

    await waitFor(() => {
      const queries = called('list_conversations').map((c) => c.args.query);
      expect(queries).toContain('nspanel');
    });
  });

  it('Erase everything takes the thread on screen and ⌘Y’s rows, and a Clear takes neither', async () => {
    // The owner's decision (2026-11-05): Rust erases every kept conversation (`erase_history`). The
    // resumed thread stayed on screen and its follow-up resent it whole, under an id the erase took.
    const user = await renderAsk();
    await user.keyboard('{Meta>}y{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Recent conversations' });
    await user.click(within(dialog).getByText('Why is my NSPanel stealing focus?'));
    await screen.findByText('Answer from the archive.');

    act(() => emitMock('history:cleared', null));
    expect(screen.getByText('Answer from the archive.')).toBeInTheDocument();

    listAnswer = async () => [];
    act(() => emitMock('conversations:erased', null));
    await waitFor(() => expect(screen.queryByText('Answer from the archive.')).toBeNull());
    // Nor is it listed: the empty state's recents are read again, and so is ⌘Y.
    await waitFor(() => expect(screen.queryByText('Why is my NSPanel stealing focus?')).toBeNull());
    await user.keyboard('{Meta>}y{/Meta}');
    const after = await screen.findByRole('dialog', { name: 'Recent conversations' });
    expect(within(after).queryByText('Why is my NSPanel stealing focus?')).toBeNull();
    await user.keyboard('{Escape}');

    await ask(user, 'a fresh question');
    expect(convOf()).not.toBe('conv-archive');
    expect(messagesOf(sent().length - 1)).toEqual([{ role: 'user', content: 'a fresh question' }]);
  });
});

describe('AskSurface — a resumed conversation keeps its own provider', () => {
  /** The archive's conversation, had with `provider`'s `model`. */
  function hadWith(provider: string, model: string): typeof ARCHIVED {
    return { ...ARCHIVED, conversation: { ...ARCHIVED.conversation, provider, model } };
  }

  async function resume(user: User): Promise<void> {
    await user.keyboard('{Meta>}y{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Recent conversations' });
    await user.click(within(dialog).getByText('Why is my NSPanel stealing focus?'));
    await screen.findByText('Answer from the archive.');
  }

  const holdCard = () => screen.queryByRole('group', { name: 'Where this conversation goes' });

  it('asks the provider the conversation was had with, not the one chosen now', async () => {
    // The owner's ruling: resuming a conversation uses its stored provider. It went to whatever
    // ⌘M had chosen since, with every earlier message.
    keys = new Set(['anthropic', 'gemini']);
    archived = hadWith('gemini', 'gemini-2.5-pro');
    const user = await renderAsk();
    await resume(user);
    await waitFor(() => expect(footerModel()).toHaveTextContent('Gemini 2.5 Pro'));

    await ask(user, 'and the collection behaviour?');

    expect(sent()[0]?.args).toMatchObject({ provider: 'gemini', model: 'gemini-2.5-pro', conversationId: 'conv-archive' });
    expect(holdCard()).toBeNull();
  });

  it('says so, and sends nothing until ↵ says yes, when that provider can no longer answer', async () => {
    archived = hadWith('gemini', 'gemini-2.5-pro'); // Gemini's key is gone.
    const user = await renderAsk();
    await resume(user);

    await user.type(composer(), 'and the collection behaviour?');
    await user.keyboard('{Enter}');

    const card = await screen.findByRole('group', { name: 'Where this conversation goes' });
    expect(card).toHaveTextContent('This conversation was with Google Gemini, which can’t answer now.');
    expect(card).toHaveTextContent('Anthropic');
    expect(sent()).toHaveLength(0);
    expect(composer()).toHaveValue('and the collection behaviour?');

    await user.keyboard('{Enter}');

    await waitFor(() => expect(sent()).toHaveLength(1));
    expect(sent()[0]?.args).toMatchObject({ provider: 'anthropic', model: 'claude-opus-5' });
    expect(messagesOf(0)).toHaveLength(3);
    expect(holdCard()).toBeNull();
  });

  it('never sends a conversation that stayed on this Mac off it without asking — and Not now sends nothing', async () => {
    // Apple's model answered it; it cannot now (no Apple row in this catalogue), and the choice
    // is a cloud. The whole thread would go with the question.
    archived = hadWith('apple', 'apple-on-device');
    const user = await renderAsk();
    await resume(user);

    await user.type(composer(), 'and then?');
    await user.keyboard('{Enter}');
    const card = await screen.findByRole('group', { name: 'Where this conversation goes' });
    expect(card).toHaveTextContent('off this Mac');
    expect(card).toHaveTextContent('earlier messages go with it');
    await user.click(within(card).getByRole('button', { name: 'Not now' }));
    expect(holdCard()).toBeNull();
    expect(sent()).toHaveLength(0);
    expect(composer()).toHaveValue('and then?');

    await user.keyboard('{Enter}');
    await user.click(within(await screen.findByRole('group', { name: 'Where this conversation goes' })).getByRole('button', { name: 'Send' }));
    await waitFor(() => expect(sent()).toHaveLength(1));
    expect(sent()[0]?.args).toMatchObject({ provider: 'anthropic' });
  });

  it('asks once before a model picked with ⌘M takes a local conversation off this Mac', async () => {
    archived = hadWith('compatible', 'llama3.3:70b');
    const user = await renderAsk();
    await resume(user);
    await waitFor(() => expect(footerModel()).toHaveTextContent('Llama 3.3 70B'));

    // Its own provider answers on this Mac: nothing to ask.
    await ask(user, 'first');
    expect(sent()[0]?.args).toMatchObject({ provider: 'compatible', model: 'llama3.3:70b' });
    done();

    await user.keyboard('{Meta>}m{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Choose a provider and model' });
    await user.click(within(dialog).getByText('Opus 5'));
    await user.type(composer(), 'second');
    await user.keyboard('{Enter}');
    expect(await screen.findByRole('group', { name: 'Where this conversation goes' })).toHaveTextContent(
      'This conversation has stayed on this Mac. ↵ sends your question to Anthropic',
    );
    expect(sent()).toHaveLength(1);

    await user.keyboard('{Enter}');
    await waitFor(() => expect(sent()).toHaveLength(2));
    expect(sent()[1]?.args).toMatchObject({ provider: 'anthropic', model: 'claude-opus-5' });
    done();

    // Said yes once: the conversation is no longer only on this Mac, and is not asked about again.
    await ask(user, 'third');
    expect(sent()[2]?.args).toMatchObject({ provider: 'anthropic' });
  });
});

describe('AskSurface — the answer as an artefact', () => {
  async function answered(): Promise<User> {
    const user = await renderAsk();
    await ask(user, 'q');
    delta('The finished answer.');
    done();
    return user;
  }

  it('copies the answer with ⌘C', async () => {
    const user = await answered();
    await user.keyboard('{Meta>}c{/Meta}');
    await waitFor(() => expect(called('copy_text')).toHaveLength(1));
    expect(called('copy_text')[0]?.args.text).toBe('The finished answer.');
    expect(called('copy_text')[0]?.args.turnId).toBe(sent()[0]?.args.turnId);
  });

  it('files the answer as a new clip with ⌘⇧C', async () => {
    const user = await answered();
    await user.keyboard('{Meta>}{Shift>}c{/Shift}{/Meta}');
    await waitFor(() => expect(called('push_clip')).toHaveLength(1));
    expect(called('push_clip')[0]?.args).toEqual({ text: 'The finished answer.' });
    expect(await screen.findByRole('status')).toHaveTextContent('Copied and kept in your history.');
  });

  it('reports that neither copy nor history changed when the source disappears', async () => {
    pushResponse = async () => ({
      copied: false,
      kept: false,
      message:
        'Neither copied nor kept — The result was not saved in the history because a source clip was deleted or is no longer in your history.',
    });
    const user = await answered();
    await user.keyboard('{Meta>}{Shift>}c{/Shift}{/Meta}');
    const toast = await screen.findByRole('status');
    expect(toast).toHaveTextContent('Neither copied nor kept');
    expect(toast).toHaveTextContent('source clip was deleted');
    expect(toast).not.toHaveTextContent('Copied and kept');
  });

  it('treats a successful copy refused by history as an outcome, not an IPC error', async () => {
    pushResponse = async () => ({
      copied: true,
      kept: false,
      message: 'Copied, but not kept in your history — capture is paused.',
    });
    const user = await answered();
    await user.keyboard('{Meta>}{Shift>}c{/Shift}{/Meta}');
    const toast = await screen.findByRole('status');
    expect(toast).toHaveTextContent('Copied, but not kept in your history');
    expect(toast).not.toHaveTextContent('Could not file');
  });

  it('says a link it could not open was not opened, and offers to copy it', async () => {
    // A refused `open_url` was logged and nothing else, so the click looked broken, and with
    // no `href` there was no Copy Link anywhere either.
    const user = await renderAsk();
    await ask(user, 'q');
    delta('See [the docs](https://example.invalid/x).');
    done();
    vi.mocked(openExternal).mockResolvedValueOnce('only http, https and mailto links can be opened');

    await user.click(screen.getByRole('link', { name: 'the docs' }));
    await user.click(screen.getByRole('button', { name: 'Open in browser' }));
    const toast = await screen.findByRole('status');
    expect(toast).toHaveTextContent(
      'Not opened: only http, https and mailto links can be opened. ⌘C on the link copies it.',
    );

    await user.click(within(toast).getByRole('button', { name: 'Copy link' }));
    await waitFor(() => expect(called('copy_text')).toHaveLength(1));
    expect(called('copy_text')[0]?.args.text).toBe('https://example.invalid/x');
  });

  it('says there is nothing to copy rather than copying an empty string', async () => {
    const user = await renderAsk();
    await user.keyboard('{Meta>}c{/Meta}');
    expect(called('copy_text')).toHaveLength(0);
    expect(await screen.findByRole('status')).toHaveTextContent('No answer to copy yet');
  });
});

describe('AskSurface — waiting for the first word', () => {
  it('says it is thinking until the first delta lands, then shows the answer instead', async () => {
    // A slow first token used to look like nothing happening: an empty bubble and a caret.
    const user = await renderAsk();
    await ask(user, 'why is the sky blue');

    const thinking = screen.getByText('Thinking…');
    expect(thinking.closest('[aria-live="polite"]')).not.toBeNull();
    // Not inside a busy region while it waits: `aria-busy` holds back a live region's
    // announcements, and "Thinking…" exists to be heard.
    const log = screen.getByRole('log', { name: 'Conversation' });
    expect(log).toHaveAttribute('aria-busy', 'false');

    delta('Because ');
    expect(screen.queryByText('Thinking…')).toBeNull();
    expect(screen.getByText('Because')).toBeInTheDocument();
    // Busy once the answer is being written, so it is not read out a token at a time.
    expect(log).toHaveAttribute('aria-busy', 'true');
  });

  it('stops thinking when the turn fails before a word arrives', async () => {
    const user = await renderAsk();
    await ask(user, 'q');
    act(() => {
      emitMock('ai:error', { conversationId: convOf(), turnId: turnOf(), status: 500, message: 'upstream connect error' });
    });
    expect(screen.queryByText('Thinking…')).toBeNull();
  });
});

/**
 * Settings › Ask and this tab share a window, and this tab stays mounted behind Settings — so
 * what is chosen or stored there has to reach here without a reopen.
 */
describe('AskSurface — live updates', () => {
  it('re-reads the catalogue when a key is stored somewhere else', async () => {
    const user = await renderAsk();
    expect(called('list_ai_providers')).toHaveLength(1);

    keys.add('gemini');
    act(() => {
      emitMock('ai:providers-changed', { provider: 'gemini' });
    });
    await waitFor(() => expect(called('list_ai_providers')).toHaveLength(2));

    await user.keyboard('{Meta>}m{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Choose a provider and model' });
    await waitFor(() => expect(providerHeader(dialog, 'Google Gemini')).toHaveTextContent('Key saved'));
    expect(within(dialog).getByText('Gemini 2.5 Pro')).toBeInTheDocument();
  });

  it('hears its own key change once, rather than asking every provider twice', async () => {
    // `set_ai_key` announces itself, and the prompt that called it reloads anyway: one
    // change, one round trip.
    const user = await renderAsk();
    await user.keyboard('{Meta>}m{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Choose a provider and model' });
    await user.click(within(dialog).getByRole('button', { name: 'Add key for Google Gemini' }));
    await user.type(screen.getByLabelText('Google Gemini API key'), FIXTURE_KEY);
    announceKeyChanges = true;
    await user.click(screen.getByRole('button', { name: 'Save' }));

    await waitFor(() => expect(screen.queryByLabelText('Add an API key for Google Gemini')).toBeNull());
    await act(async () => {});
    expect(called('list_ai_providers')).toHaveLength(2);
  });

  it('switches to a provider chosen in Settings', async () => {
    await renderAsk();
    changeSetting('ai.defaultProvider', 'compatible');
    changeSetting('ai.defaultModel', '');
    await waitFor(() => expect(footerModel()).toHaveTextContent('Llama 3.3 70B'));
  });

  it('switches to a model chosen in Settings', async () => {
    MODELS.anthropic = [
      { id: 'claude-opus-5', label: 'Opus 5', local: false },
      { id: 'claude-sonnet-5', label: 'Sonnet 5', local: false },
    ];
    settings = { 'ai.defaultProvider': 'anthropic', 'ai.defaultModel': 'claude-opus-5' };
    await renderAsk();
    changeSetting('ai.defaultModel', 'claude-sonnet-5');
    await waitFor(() => expect(footerModel()).toHaveTextContent('Sonnet 5'));
  });

  it('never swaps the model under a turn that is still streaming', async () => {
    const user = await renderAsk();
    await ask(user, 'long question');
    delta('half');

    changeSetting('ai.defaultProvider', 'compatible');
    changeSetting('ai.defaultModel', '');
    await act(async () => {});
    // The answer arriving is Opus's, so the footer keeps saying so until it is done.
    expect(footerModel()).toHaveTextContent('Opus 5');

    done();
    await waitFor(() => expect(footerModel()).toHaveTextContent('Llama 3.3 70B'));
    await ask(user, 'next');
    expect(sent()[1]?.args).toMatchObject({ provider: 'compatible', model: 'llama3.3:70b' });
  });

  it('keeps a key change when a slower, older reload lands after it', async () => {
    // The review's repro: the URL moved to a host that took its time, then a key was added.
    // The key's reload answered first and the endpoint's — asked earlier, so it predates the
    // key — answered last, and the panel adopted whichever finished last.
    const user = await renderAsk();
    holdCatalogue = true;
    changeSetting('ai.compatibleBaseUrl', 'http://slow.local:11434/v1');
    await waitFor(() => expect(held).toHaveLength(1));
    holdCatalogue = false;

    keys.add('gemini');
    act(() => {
      emitMock('ai:providers-changed', { provider: 'gemini' });
    });
    await waitFor(() => expect(called('list_ai_providers')).toHaveLength(3));

    await act(async () => releaseHeld());
    await user.keyboard('{Meta>}m{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Choose a provider and model' });
    expect(providerHeader(dialog, 'Google Gemini')).toHaveTextContent('Key saved');
  });

  it('re-asks the providers when the OpenAI-compatible endpoint moves', async () => {
    // `endpointObjection` and the local models both depend on the URL, so a catalogue read
    // before the change describes an endpoint that is no longer the one configured.
    await renderAsk();
    expect(called('list_ai_providers')).toHaveLength(1);
    changeSetting('ai.compatibleBaseUrl', 'http://localhost:1234/v1');
    await waitFor(() => expect(called('list_ai_providers')).toHaveLength(2));
  });
});
