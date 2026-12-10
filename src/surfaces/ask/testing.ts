/**
 * Ask's test fixtures, as Rust sends them.
 *
 * Not a `*.test.ts` file, so vitest does not collect it. Out of `AskSurface.test.tsx` so that
 * `src/ipc/wireShapes.test.ts` can hold them to the shapes Rust actually serialises — which is
 * how `ARCHIVED` stopped being a flat `Conversation`. It was one, every Ask test passed against
 * it, and the real `get_conversation` answers `{ conversation, messages }`: the resume they
 * asserted had never worked in the app.
 */
import type { AskSelection, AskVerbResult, ConversationSummary, LoadedConversation, OnDeviceStatus, SavedPrompt } from './types';

export const PROMPTS: SavedPrompt[] = [
  {
    id: 'sp-tr',
    keyword: 'tr',
    title: 'Translate to French',
    template: 'Translate to French:\n\n{{input}}',
    provider: null,
    model: null,
  },
  {
    id: 'sp-ex',
    keyword: 'ex',
    title: 'Explain the selection',
    template: 'Explain this:\n\n{{selection}}',
    provider: null,
    model: null,
  },
  {
    // Pinned to a provider that has no key — the realistic way the pre-flight gate
    // gets hit, since a keyless provider offers no models to pick in the first place.
    id: 'sp-g',
    keyword: 'g',
    title: 'Ask Gemini',
    template: '{{input}}',
    provider: 'gemini',
    model: 'gemini-2.5-pro',
  },
  {
    // Pinned to the local endpoint, so a refused base URL has a route to the send.
    id: 'sp-loc',
    keyword: 'loc',
    title: 'Ask the local model',
    template: '{{input}}',
    provider: 'compatible',
    model: 'llama3.3:70b',
  },
];

const WHEN = '2026-09-15T09:00:00Z';

export const RECENTS: ConversationSummary[] = [
  {
    id: 'conv-archive',
    title: 'Why is my NSPanel stealing focus?',
    provider: 'anthropic',
    model: 'claude-opus-5',
    createdAt: WHEN,
    updatedAt: WHEN,
    messageCount: 2,
    preview: 'Why is my NSPanel stealing focus?',
  },
  {
    id: 'conv-2',
    title: 'Rewrite this changelog entry',
    provider: 'openai',
    model: 'gpt-5',
    createdAt: WHEN,
    updatedAt: WHEN,
    messageCount: 4,
    preview: 'Rewrite this changelog entry',
  },
];

/** `get_conversation` for `conv-archive`: nested, with the turns as stored. */
export const ARCHIVED: LoadedConversation = {
  conversation: {
    id: 'conv-archive',
    title: 'Why is my NSPanel stealing focus?',
    provider: 'anthropic',
    model: 'claude-opus-5',
    createdAt: WHEN,
    updatedAt: WHEN,
  },
  messages: [
    {
      id: 'm1',
      conversationId: 'conv-archive',
      role: 'user',
      content: 'Why is my NSPanel stealing focus?',
      createdAt: WHEN,
      usage: null,
    },
    {
      id: 'm2',
      conversationId: 'conv-archive',
      role: 'assistant',
      content: 'Answer from the archive.',
      createdAt: WHEN,
      usage: { inputTokens: 12, outputTokens: 4 },
    },
  ],
};

// ─── 0.3.0: Apple's on-device model, the selection, the one-key verbs ────────────────────────
//
// Here rather than in each test, so `src/ipc/wireShapes.test.ts` holds them to what Rust sends:
// a field renamed on one side fails there by name instead of passing in every test.

/** `ask_on_device_status` on a Mac like the owner's: Apple Intelligence off, so Ask off. */
export const ON_DEVICE_AI_OFF: OnDeviceStatus = {
  state: 'appleIntelligenceOff',
  reason: 'appleIntelligenceNotEnabled',
  title: 'Apple Intelligence is off',
  detail:
    'Turn it on in System Settings › Apple Intelligence & Siri and Ask turns on by itself, answered on this Mac. Or add an API key, or use a local model.',
  askOn: false,
  appleChosen: false,
  canOpenSettings: true,
  notice: null,
};

/** `ask_selection`'s answer for `text`, from `appName` (or no app named). */
export function askSelectionOf(text: string, appName: string | null = null): AskSelection {
  return { text, chars: text.length, truncated: false, appName, bundleId: null };
}

/** `ask_verb` started: a summary, on this Mac. */
export const VERB_SUMMARY: AskVerbResult = {
  started: true,
  title: 'Summary',
  via: 'Apple on-device model',
  onDevice: true,
  sourceLabel: 'Deploy runbook',
  chars: 34,
  truncated: false,
};
