/**
 * Browser-only stand-in for the Ask commands.
 *
 * **This file never ships.** `askIpc.ts` only imports it when
 * `import.meta.env.DEV && !TEST && !isTauri`, and `import.meta.env.DEV` is
 * statically replaced, so `vite build` eliminates the whole module. It exists so
 * that `npm run dev:web` — no Rust, no macOS permissions, no native build — is a
 * real way to develop and look at this surface. Three of the seven streams work
 * that way (AGENTS.md), so it stays even though the AI backend has landed.
 *
 * It mirrors the **real** contracts, which is the only thing that makes it worth
 * keeping: `ask_send` takes an assembled `messages` thread and returns nothing,
 * the answer arrives over `emitMock('ai:delta')`, a cancelled turn ends with
 * `ai:done` carrying the partial text (never `ai:error`), `ask_cancel` returns a
 * boolean, and a keyless provider offers no models and rejects a send with the
 * same words `AiError::MissingKey` produces. If any of that drifts from
 * `src-tauri/src/ai/**`, this file is the bug.
 *
 * URL knobs, for driving states that are otherwise hard to reach:
 *
 * | Query param        | Effect                                                |
 * |--------------------|-------------------------------------------------------|
 * | `selection=short`  | A selection "in Safari" (served by `src/ipc/mock.ts`)   |
 * | `selection=big`    | One large enough to trip the truncation note           |
 * | `providers=nokeys` | No key anywhere — first run, and the inline key prompt  |
 * | `providers=none`   | An empty catalogue, as if every provider errored        |
 * | `endpoint=bad`     | A `compatible` base URL Dibs refuses, with objection  |
 * | `bedrock=unchosen` | Bedrock's AWS profile found, waiting to be chosen       |
 * | `bedrock=noprofile`| Bedrock's AWS profile missing, with the remedy          |
 *
 * Prompt knobs: a prompt containing `!error` streams a little and then fails
 * with a real-looking 429; `!slow` streams at a crawl so cancel is easy to hit.
 *
 * ## One recorder, one Apple, one finished-turn list
 *
 * Every call here is recorded in `src/ipc/mock.ts`'s wire recorder (`__recordDevCall`), because
 * tier 1 runs on `dev:web` and reads that recorder: a scenario asserting "no `ask_send` was sent"
 * passed by construction while this file answered `ask_send` unseen. Apple's on-device provider
 * stands as `mock.ts`'s on-device state says (`mockAppleStanding`), and a finished turn is kept
 * there too (`__recordFinishedTurn`), so the field card's ↵ pastes it as the app does. The 0.3.0
 * commands — `ask_on_device_status`, `ask_selection`, `ask_verb`, `ask_open_settings_pane` — are
 * not answered here at all: `mock.ts` answers them, once, for `dev:web` and for tests alike. Nor
 * is `push_clip`: the mock files a real clip and announces it (`clip:added`), which is how ⌘C on a
 * verb's card and ⌘⇧C in Ask learn that capture kept it.
 */
import { DEMO, DEMO_ANSWERS } from '../../ipc/demo';
import { emitMock } from '../../ipc/events';
import {
  HIDDEN_ANSWER,
  __recordDevCall,
  __recordFinishedTurn,
  handedClipRefusal,
  mockAppleStanding,
  mockKeepsAskHistory,
  onMockClipHidden,
  onMockHistoryErased,
  redactClipIn,
  resendable,
  sentAHiddenClip,
  threadsCitingClip,
} from '../../ipc/mock';
import type {
  AiProviderInfo,
  AskMessage,
  AskSendArgs,
  Conversation,
  ConversationSummary,
  LoadedConversation,
  SavedPrompt,
} from './types';

const TOKEN_MS = 16;
const SLOW_TOKEN_MS = 220;

function param(name: string): string | null {
  if (typeof window === 'undefined') return null;
  return new URLSearchParams(window.location.search).get(name);
}

/**
 * Dev-only display fixtures. **Not a source of truth for model availability.**
 *
 * The real list comes from each provider's `models()` call (spec §5.5) at
 * runtime, so a model retired upstream disappears from the picker without a
 * frontend change. These ids exist so the ⌘M picker has something plausible to
 * render in a browser tab.
 *
 * The **provider** ids, though, are exactly the five `ProviderId::ALL` serves —
 * `anthropic`, `openai`, `gemini`, `compatible`, `bedrock` — because those are also the
 * `ai.defaultProvider` variants and the Keychain account names. A fixture using
 * `ollama` or `google` here would make the harness disagree with every real
 * install, and `set_ai_key` would reject the id the picker just offered.
 *
 * With nothing chosen, `resolveChoice` takes the first configured provider's recommended
 * model (`recommendedModel`) — Sonnet 5 here — because `ai.defaultModel` ships empty.
 */
interface DevProvider extends AiProviderInfo {
  /** Models this provider offers once it has a key. */
  offers: AiProviderInfo['models'];
}

const PROVIDERS: DevProvider[] = [
  {
    id: 'anthropic',
    name: 'Anthropic',
    configured: true,
    keyStored: true,
    requiresKey: true,
    local: false,
    endpointObjection: null,
    error: null,
    models: [],
    offers: [
      { id: 'claude-opus-5', label: 'Opus 5', local: false, contextWindow: 200_000 },
      { id: 'claude-sonnet-5', label: 'Sonnet 5', local: false, contextWindow: 200_000 },
      { id: 'claude-fable-5-1', label: 'Fable 5.1', local: false, contextWindow: 200_000 },
      { id: 'claude-haiku-4-5-20251001', label: 'Haiku 4.5', local: false, contextWindow: 200_000 },
    ],
  },
  {
    id: 'openai',
    name: 'OpenAI',
    configured: true,
    keyStored: true,
    requiresKey: true,
    local: false,
    endpointObjection: null,
    error: null,
    models: [],
    offers: [
      { id: 'gpt-5', label: 'GPT-5', local: false, contextWindow: 400_000 },
      { id: 'gpt-5-mini', label: 'GPT-5 mini', local: false, contextWindow: 400_000 },
    ],
  },
  {
    // Keyless out of the box, so the inline key prompt is one ⌘M away in a
    // browser tab rather than something only a real install can show you.
    id: 'gemini',
    name: 'Google Gemini',
    configured: false,
    keyStored: false,
    requiresKey: true,
    local: false,
    endpointObjection: null,
    error: null,
    models: [],
    offers: [{ id: 'gemini-2.5-pro', label: 'Gemini 2.5 Pro', local: false, contextWindow: 1_000_000 }],
  },
  {
    // The local one: usable with no key at all, which is why `configured` and
    // `keyStored` are different fields.
    id: 'compatible',
    name: 'OpenAI-compatible',
    configured: true,
    keyStored: false,
    requiresKey: false,
    local: true,
    endpointObjection: null,
    error: null,
    models: [],
    offers: [
      { id: 'llama3.3:70b', label: 'Llama 3.3 70B', local: true, contextWindow: 128_000 },
      { id: 'qwen2.5-coder:32b', label: 'Qwen2.5 Coder 32B', local: true, contextWindow: 32_768 },
    ],
  },
  {
    // Signed in with an AWS profile and no key, as the user who asked for it is. `bedrock=` in
    // the URL reaches the other two states the row can be in.
    id: 'bedrock',
    name: 'Amazon Bedrock',
    configured: true,
    keyStored: false,
    requiresKey: false,
    local: false,
    endpointObjection: null,
    signIn: { via: 'AWS profile default', problem: null, waitsForChoice: false },
    error: null,
    models: [],
    offers: [
      { id: 'us.anthropic.claude-sonnet-5', label: 'US Anthropic Claude Sonnet 5', local: false },
      { id: 'amazon.nova-pro-v1:0', label: 'Amazon Nova Pro', local: false },
    ],
  },
  {
    // Apple's on-device model (0.3.0): no key, on this Mac, and offered only while `mock.ts`'s
    // on-device state says it can answer (`catalogue` below).
    id: 'apple',
    name: 'Apple on-device',
    configured: false,
    keyStored: false,
    requiresKey: false,
    local: true,
    endpointObjection: null,
    error: null,
    models: [],
    offers: [
      { id: 'apple-on-device', label: 'Apple on-device model', displayName: 'Apple on-device model', provider: 'apple', local: true },
    ],
  },
];

/** Keys the browser session has "stored". Never a value — only whether. */
const keysHeld = new Set(PROVIDERS.filter((p) => p.keyStored).map((p) => p.id));

/**
 * The catalogue, derived the way the backend derives it: a provider with no key
 * is never asked for models, so it reports none.
 */
function catalogue(): AiProviderInfo[] {
  if (param('providers') === 'none') return [];
  const noKeys = param('providers') === 'nokeys';
  const badEndpoint = param('endpoint') === 'bad';

  return PROVIDERS.map(({ offers, ...provider }) => {
    const keyStored = noKeys ? false : keysHeld.has(provider.id);
    const objection =
      provider.id === 'compatible' && badEndpoint
        ? 'ai.compatibleBaseUrl is http://192.168.1.20:11434/v1 — plaintext HTTP to a host that is not this machine. Use https, or point it at localhost.'
        : null;
    const bedrock = provider.id === 'bedrock' && !keyStored ? param('bedrock') : null;
    const signIn =
      provider.signIn && bedrock === 'unchosen'
        ? { ...provider.signIn, waitsForChoice: true }
        : provider.signIn && bedrock === 'noprofile'
          ? {
              ...provider.signIn,
              problem:
                'There is no AWS profile named default in ~/.aws/config or ~/.aws/credentials. Run ' +
                '`aws configure --profile default` in Terminal, name another profile, or add a Bedrock API key.',
            }
          : provider.signIn;
    const apple = provider.id === 'apple' ? mockAppleStanding() : null;
    const configured = apple?.available ?? ((keyStored || !provider.requiresKey) && !signIn?.problem);
    const asked = configured && !objection && !signIn?.waitsForChoice;
    return {
      ...provider,
      keyStored,
      configured,
      endpointObjection: objection ?? apple?.objection ?? null,
      signIn: signIn ?? null,
      models: asked ? offers : [],
    };
  });
}

const SAVED_PROMPTS: SavedPrompt[] = [
  {
    id: 'sp-tr',
    keyword: 'tr',
    title: 'Translate to French',
    template: 'Translate the following into French. Reply with the translation only.\n\n{{input}}',
    provider: null,
    model: null,
  },
  {
    id: 'sp-ex',
    keyword: 'ex',
    title: 'Explain this selection',
    template: 'Explain this concisely, for a working engineer:\n\n{{selection}}',
    provider: null,
    model: null,
  },
  {
    id: 'sp-sql',
    keyword: 'sql',
    title: 'Write SQL',
    template: 'Write a single SQL query for: {{input}}\n\nReturn only the query in a code block.',
    provider: 'compatible',
    model: 'qwen2.5-coder:32b',
  },
  {
    id: 'sp-fix',
    keyword: 'fix',
    title: 'Fix grammar, keep voice',
    template: 'Fix grammar and punctuation. Keep the voice. Return only the corrected text.\n\n{{input}}',
    provider: null,
    model: null,
  },
];

interface DevConversation extends Conversation {
  cancelled: boolean;
  /** The turn streaming now, as `ask_send` named it; echoed on its events as Rust does. */
  turnId?: string;
}

const conversations = new Map<string, DevConversation>();

// A clip hidden in the shared mock leaves these threads too, as Rust's `set_secret` leaves the one
// archive (`store::conversations::redact_clip_on`): ⌘Y reads them here in `npm run dev:web`.
onMockClipHidden((id) => redactClipIn(conversations.values(), id));
const timers = new Map<string, number[]>();
/** The fixture archive is laid out once: a ⌘Y emptied by Erase everything is not filled again. */
let seeded = false;

// Erase everything in the shared mock erases these threads too, as Rust's `erase_history` erases the
// one archive (the owner's decision, 2026-11-05): every turn stopped, as `ask_cancel` stops one, then
// every thread gone, so ⌘Y in `npm run dev:web` lists none.
onMockHistoryErased(() => {
  for (const conv of conversations.values()) {
    if ((timers.get(conv.id)?.length ?? 0) === 0) continue;
    conv.cancelled = true;
    clearTimers(conv.id);
    emitMock('ai:done', { conversationId: conv.id, turnId: conv.turnId });
  }
  conversations.clear();
  seeded = true;
});

let counter = 0;
function id(prefix: string): string {
  counter += 1;
  return `${prefix}-${String(counter).padStart(4, '0')}`;
}

function nowIso(): string {
  return new Date().toISOString();
}

/** Seeded so the empty state has a believable archive on first paint. */
function seed(): void {
  if (seeded || conversations.size > 0) return;
  seeded = true;
  const seeds: [string, string, string][] = [
    ['Why is my NSPanel stealing focus?', 'anthropic', 'claude-opus-5'],
    ['Rewrite this changelog entry', 'openai', 'gpt-5'],
    ['Explain SQLite WAL mode', 'compatible', 'llama3.3:70b'],
    ['Translate the release note to French', 'anthropic', 'claude-haiku-4-5-20251001'],
    ['jq to flatten nested arrays', 'compatible', 'qwen2.5-coder:32b'],
    ['What does kAXSelectedTextAttribute return for a web view?', 'anthropic', 'claude-sonnet-5'],
  ];
  seeds.forEach(([title, provider, model], i) => {
    const convId = id('conv');
    const created = new Date(Date.now() - (i + 1) * 3_600_000).toISOString();
    conversations.set(convId, {
      id: convId,
      title,
      provider,
      model,
      createdAt: created,
      updatedAt: created,
      cancelled: false,
      messages: [
        { id: id('msg'), role: 'user', content: title, createdAt: created },
        {
          id: id('msg'),
          role: 'assistant',
          // `?demo=1` (src/ipc/demo.ts): a believable answer for the website's screenshots.
          content:
            (DEMO ? DEMO_ANSWERS[title] : undefined) ??
            `Short archived answer to **${title}**\n\nResumed conversations replay from \`get_conversation\`.`,
          createdAt: created,
        },
      ],
    });
  });
}

/** The last user message — what the caller just asked. */
function question(args: AskSendArgs): string {
  return [...args.messages].reverse().find((m) => m.role === 'user')?.content ?? '';
}

function answerFor(args: AskSendArgs): string {
  const asked = question(args);
  const [q = '', ...rest] = asked.split('\n\nContext');
  const ctx = rest.length > 0 ? `\n\nI can see the context you attached (${rest.join('').length} characters).` : '';
  const thread =
    args.messages.length > 1 ? `\n\nThis is turn ${Math.ceil(args.messages.length / 2)} of the thread.` : '';
  return (
    `Here is a considered answer to **${q.trim().slice(0, 120) || 'your question'}**.${ctx}${thread}\n\n` +
    'The three things that matter:\n\n' +
    '1. Tokens arrive over `ai:delta`, so the layout must not jump as they land.\n' +
    '2. Autoscroll sticks to the bottom *until you scroll up*, and then stops.\n' +
    '3. A code fence renders with highlighting and its own copy button:\n\n' +
    '```ts\n' +
    'export async function stream(conversationId: string, messages: AskWireMessage[]) {\n' +
    '  // 300ms keypress-to-cursor is the budget (spec §8.1).\n' +
    '  await askSend({ conversationId, messages });\n' +
    '  return waitFor(conversationId); // resolves on ai:done\n' +
    '}\n' +
    '```\n\n' +
    '> A blockquote, for the part that is a caveat rather than an instruction.\n\n' +
    'See [the design](https://example.invalid/dibs-design) for the rest.\n'
  );
}

/** Split into human-sized chunks — a real stream is not one character at a time. */
function chunk(text: string): string[] {
  return text.match(/\s*\S+|\s+/g) ?? [];
}

function schedule(convId: string, fn: () => void, ms: number): void {
  const handle = window.setTimeout(fn, ms);
  timers.set(convId, [...(timers.get(convId) ?? []), handle]);
}

function clearTimers(convId: string): void {
  for (const handle of timers.get(convId) ?? []) window.clearTimeout(handle);
  timers.delete(convId);
}

function startStream(conv: DevConversation, args: AskSendArgs, keeping: boolean): void {
  const turnId = args.turnId;
  conv.turnId = turnId;
  const asked = question(args);
  const wantsError = /!error/.test(asked);
  const step = /!slow/.test(asked) ? SLOW_TOKEN_MS : TOKEN_MS;
  const pieces = chunk(answerFor(args));
  const upTo = wantsError ? Math.min(12, pieces.length) : pieces.length;

  let accumulated = '';
  for (let i = 0; i < upTo; i += 1) {
    const piece = pieces[i] ?? '';
    schedule(
      conv.id,
      () => {
        if (conv.cancelled) return;
        accumulated += piece;
        emitMock('ai:delta', { conversationId: conv.id, turnId, delta: piece });
      },
      step * (i + 1),
    );
  }

  schedule(
    conv.id,
    () => {
      if (conv.cancelled) return;
      // `keep_turn`'s rule: an answer that streamed across the hide of a clip it was sent is kept
      // without it.
      const content = sentAHiddenClip(args.messages) ? HIDDEN_ANSWER : accumulated;
      if (keeping) {
        conv.messages.push({ id: id('msg'), role: 'assistant', content, createdAt: nowIso() });
        conv.updatedAt = nowIso();
      }
      if (wantsError) {
        emitMock('ai:error', {
          conversationId: conv.id,
          turnId,
          status: 429,
          message:
            'rate_limit_error: number of request tokens has exceeded your per-minute rate limit. ' +
            'Retry after 21s.',
        });
      } else {
        // Kept as Rust keeps a finished answer, so `paste_text` will paste it (`mock.ts`).
        if (typeof turnId === 'string') __recordFinishedTurn(turnId);
        emitMock('ai:done', { conversationId: conv.id, turnId });
      }
    },
    step * (upTo + 1),
  );
}

/**
 * `ask_send`: rejects on a pre-flight problem, otherwise returns nothing and
 * streams.
 *
 * The rejection wording is `AiError::MissingKey`'s, verbatim, so the harness
 * exercises the same message a real install would show. The UI must still not
 * *match* on it — see `sendGate` — but it is what the user reads.
 */
function send(sentArgs: AskSendArgs): void {
  // Rust's `refuse_handed_clips`, first as in `ask_send`: a handed clip that is hidden, or one Ask
  // never reads, refuses the question (fix round 3) — an @-chip's too (the bug hunt).
  const refused = handedClipRefusal(sentArgs.messages);
  if (refused !== null) throw new Error(refused);
  // Then `resendable`: what a clip hidden since took out of the archive is not sent again.
  const args: AskSendArgs = { ...sentArgs, messages: resendable(sentArgs.messages) };
  seed();
  const providerId = args.provider ?? 'anthropic';
  const provider = catalogue().find((p) => p.id === providerId);
  if (provider?.endpointObjection) throw new Error(provider.endpointObjection);
  if (provider && provider.requiresKey && !provider.keyStored) {
    throw new Error(`no API key stored for ${providerId}`);
  }
  if (args.messages.length === 0) throw new Error('nothing to send');

  const asked = question(args);
  const existing = conversations.get(args.conversationId);
  const conv: DevConversation = existing ?? {
    // The id is the caller's, exactly as the real backend treats it.
    id: args.conversationId,
    // Empty, as Rust's `keep_turn` creates it: a title cut from the question would outlive a hide
    // that redacted the question (REREVIEW2 N10). ⌘Y draws the opening instead.
    title: '',
    provider: providerId,
    model: args.model ?? '',
    createdAt: nowIso(),
    updatedAt: nowIso(),
    cancelled: false,
    messages: [],
  };
  conv.cancelled = false;
  conv.provider = providerId;
  conv.model = args.model ?? conv.model;
  // Kept only while `ai::keep_history` says so (the bug hunt). The thread is still held, unkept, so ⎋
  // can stop it; ⌘Y and All list only threads with a kept turn (`summaries`, `get_conversation`).
  const keeping = mockKeepsAskHistory();
  if (keeping) conv.messages.push({ id: id('msg'), role: 'user', content: asked, createdAt: nowIso() });
  conversations.set(conv.id, conv);
  startStream(conv, args, keeping);
}

/** `questionsOnly` is All's search, which leaves the answers out (`conversations::Within`). */
function summaries(query: string, limit: number, questionsOnly = false): ConversationSummary[] {
  seed();
  const q = query.trim().toLowerCase();
  const searched = (m: AskMessage) => !questionsOnly || m.role === 'user';
  return [...conversations.values()]
    // A thread with no kept turn was never kept, as Rust's `keep_turn` writes the row with its first.
    .filter((c) => c.messages.length > 0)
    .filter(
      (c) =>
        !q || c.title.toLowerCase().includes(q) || c.messages.some((m) => searched(m) && m.content.toLowerCase().includes(q)),
    )
    .sort((a, b) => Date.parse(b.updatedAt) - Date.parse(a.updatedAt))
    .slice(0, limit)
    .map((c) => ({
      id: c.id,
      title: c.title,
      provider: c.provider,
      model: c.model,
      createdAt: c.createdAt,
      updatedAt: c.updatedAt,
      messageCount: c.messages.length,
      preview: firstLine(c.messages[0]?.content ?? c.title),
    }));
}

function firstLine(text: string): string {
  return text.replace(/\s+/g, ' ').trim().slice(0, 140);
}

/** A thread as `get_conversation` sends it: `{ conversation, messages }`, the turns as stored. */
function loadedConversation(conv: DevConversation): LoadedConversation {
  const { cancelled: _cancelled, turnId: _turnId, messages, ...conversation } = conv;
  return {
    conversation,
    messages: messages.map((m: AskMessage) => ({
      id: m.id,
      conversationId: conv.id,
      role: m.role,
      content: m.content,
      createdAt: m.createdAt,
      usage: null,
    })),
  };
}

export async function devInvoke<T>(cmd: string, args: Record<string, unknown>): Promise<T> {
  // Before the delay, as `mock.ts` records: "was this sent?" is asked of calls still in flight.
  __recordDevCall(cmd, args);
  // A real IPC round trip is not free; an instant one hides ordering bugs.
  await new Promise((resolve) => setTimeout(resolve, 8));

  switch (cmd) {
    case 'ask_send':
      return send(args as unknown as AskSendArgs) as T;

    case 'ask_cancel': {
      const convId = args.conversationId ? String(args.conversationId) : null;
      const targets = convId
        ? [conversations.get(convId)].filter((c): c is DevConversation => c !== undefined)
        : [...conversations.values()].filter((c) => (timers.get(c.id)?.length ?? 0) > 0);

      let stopped = false;
      for (const conv of targets) {
        if ((timers.get(conv.id)?.length ?? 0) === 0) continue;
        conv.cancelled = true;
        clearTimers(conv.id);
        stopped = true;
        // A cancelled turn finishes with `ai:done` and the partial text it already
        // sent, exactly as `TauriEventSink::finished` does — a cancellation is not
        // a failure and must never arrive as one.
        emitMock('ai:done', { conversationId: conv.id, turnId: conv.turnId });
      }
      return stopped as T;
    }

    case 'list_ai_providers':
      return catalogue() as T;

    case 'set_ai_key': {
      const provider = String(args.provider);
      if (!PROVIDERS.some((p) => p.id === provider)) throw new Error(`unknown provider \`${provider}\``);
      if (String(args.key).trim() === '') throw new Error('the key is empty');
      // Only *that* a key exists is recorded. The value is dropped on the floor
      // here for the same reason the real backend hands it to the Keychain and
      // keeps no accessor: nothing in the webview may hold one.
      keysHeld.add(provider);
      // Announced as `ipc::commands::set_ai_key` announces it, so Settings › Ask and the Ask
      // tab — one window here as in the app — hear a key the other one saved.
      emitMock('ai:providers-changed', { provider });
      return undefined as T;
    }

    case 'delete_ai_key': {
      const provider = String(args.provider);
      keysHeld.delete(provider);
      emitMock('ai:providers-changed', { provider });
      return undefined as T;
    }

    case 'list_conversations':
      return summaries(String(args.query ?? ''), Number(args.limit ?? 20), args.questionsOnly === true) as T;

    case 'conversations_citing_clip':
      return threadsCitingClip(conversations.values(), String(args.clipId)) as T;

    case 'delete_conversation': {
      // As `ipc::commands::delete_conversation`: its turn stopped, then gone; `false` if already.
      const convId = String(args.id);
      clearTimers(convId);
      return conversations.delete(convId) as T;
    }

    case 'get_conversation': {
      // `Ok(None)` for a thread that is gone, and nested — `LoadedConversation` — as Rust sends
      // it. This answered a flat thread, which is what kept a resumed thread's lost id invisible.
      const conv = conversations.get(String(args.id));
      if (!conv || conv.messages.length === 0) return null as T;
      return loadedConversation(conv) as T;
    }

    case 'list_saved_prompts':
      return SAVED_PROMPTS as T;

    case 'copy_text':
      await navigator.clipboard?.writeText(String(args.text)).catch(() => {
        console.info('[ask dev] copy_text (clipboard blocked)', String(args.text).slice(0, 120));
      });
      return undefined as T;

    case 'open_url':
      // Deliberately unimplemented so `openExternal`'s window.open fallback runs.
      throw new Error('dev backend: open_url is the browser fallback path');

    default:
      throw new Error(`ask dev backend: unhandled command '${cmd}'`);
  }
}
