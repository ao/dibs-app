/**
 * Wire shapes for the Ask surface's backend commands.
 *
 * These are NOT frozen contracts (spec §5) — `contracts.rs` owns those and
 * generates `@dibs/api`. Ask's own commands live in P2 stream D
 * (`src-tauri/src/ai/**`), and the five that matter — `list_ai_providers`,
 * `set_ai_key`, `delete_ai_key`, `ask_send`, `ask_cancel` — have landed and are
 * registered in `lib.rs`. Every interface below now mirrors the real DTO in
 * `src-tauri/src/ipc/commands.rs`, field for field. camelCase throughout,
 * because `#[serde(rename_all = "camelCase")]` is what the IPC layer emits.
 *
 * The conversation archive (`list_conversations`, `get_conversation`) and saved
 * prompts (`list_saved_prompts`) are *not* registered yet; those calls reject
 * under Tauri and are handled by `tolerant()` in `askIpc.ts`. Their shapes below
 * are still stream E's proposal.
 *
 * These should become generated types once stream D exports them. Keeping them
 * local (rather than adding to `packages/api`) is deliberate: `packages/api` is
 * orchestrator-owned and generated from Rust, and a hand-written type in there
 * would be indistinguishable from a generated one.
 */

import type { VaultRef } from '@dibs/api/generated/VaultRef';
import type { VaultOutcome } from '@dibs/api/generated/VaultOutcome';

export type { VaultOutcome };

/** A message in the visible thread. */
export interface AskMessage {
  id: string;
  role: 'user' | 'assistant';
  content: string;
  createdAt: string;
  vaultOutcomes?: VaultOutcome[];
}

/**
 * One model a provider can serve — `AiModelDto`.
 *
 * `label` and `displayName` are the same string: the backend serves both
 * spellings so neither side has to rename a field. This file reads `label`.
 */
export interface AiModelInfo {
  id: string;
  label: string;
  /** The backend's own spelling of `label`. Present on every real payload. */
  displayName?: string;
  /** Which provider serves it. Repeated per model by the backend. */
  provider?: string;
  /**
   * True when the model is served from this machine (Ollama, LM Studio, …).
   * The UI badges it, because "nothing leaves this machine" is a property worth
   * seeing before you paste a paragraph of someone's contract into a prompt
   * (spec §8.2).
   */
  local: boolean;
  /**
   * Optional because `list_ai_providers` does not carry it — no provider's
   * `/models` endpoint reports it consistently. Fixtures that know it may still
   * set it.
   */
  contextWindow?: number | null;
}

/**
 * A provider and the models it offers — `AiProviderDto` flattened over
 * `ProviderStatus`.
 *
 * `configured` and `keyStored` are deliberately different: `compatible` (a local
 * Ollama) is usable with no key at all, so it is `configured` while
 * `keyStored` is false. Branch on `configured` for "can I send to this", and on
 * `keyStored` for "is there a key in the Keychain".
 */
export interface AiProviderInfo {
  id: string;
  name: string;
  /** Whether this provider can be used right now. */
  configured: boolean;
  /** Whether a key is in the Keychain. Never the key itself — see `askIpc`. */
  keyStored: boolean;
  /** False for `compatible`, which a local server serves without one. */
  requiresKey: boolean;
  /** True when inference happens on this machine. Only ever `compatible`. */
  local: boolean;
  /**
   * Why this provider's endpoint is unusable, if it is — an empty, schemeless,
   * or plaintext-to-a-remote-host `compatible` base URL. Shown beside the
   * provider, because otherwise the user's next question is the thing that
   * explains it.
   */
  endpointObjection: string | null;
  /**
   * How the provider signs in when it is not with a key of its own — `SignIn` in
   * `ai/service.rs`, today only Amazon Bedrock's AWS profile. Rust sends `null` for every other
   * provider; optional here only so a fixture for one of those need not spell it out.
   */
  signIn?: AiSignIn | null;
  models: AiModelInfo[];
  /**
   * Why `models` is empty, when the provider was asked and refused. Per
   * provider, so one unreachable local server does not empty the picker.
   */
  error: string | null;
}

/** A provider's sign-in that is not a stored key — `SignIn` in `ai/service.rs`. */
export interface AiSignIn {
  /** What it signs in with, as the status line names it: "AWS profile primary1". */
  via: string;
  /** Why that cannot work, and what fixes it, when it cannot. */
  problem: string | null;
  /**
   * Dibs has not asked this provider for models because it is not the one in use: signing in
   * with an AWS profile can run a program and lands in the account's CloudTrail, so choosing
   * the provider is the consent. Choosing it reloads the catalogue (`catalogueWaitsFor`).
   *
   * Also true when what it needs is in `~/.aws` and that was not read: a catalogue not read for
   * Settings (`openProviderSettings`) reads nothing there for a Bedrock nobody chose, so
   * `problem` is null because nobody looked — not because the profile was found.
   */
  waitsForChoice: boolean;
}

/** A row in the resumable conversation archive (spec §8.2). */
export interface ConversationSummary {
  id: string;
  title: string;
  provider: string;
  model: string;
  createdAt: string;
  updatedAt: string;
  messageCount: number;
  /** First line of the opening question, for the list row. */
  preview: string;
}

/**
 * `get_conversation`'s answer on the wire — `store::conversations::LoadedConversation`: the
 * thread and its turns, **nested**, or `null` for a thread that is gone.
 *
 * Not `Conversation`, which is what the surface works with. This was typed as the flat shape,
 * so `conversation.id` read `undefined` against the real binary and a resumed thread forked a
 * new conversation on its next question; every double but `src/ipc/mock.ts` agreed with the
 * type rather than with Rust. `askIpc.getConversation` unwraps it, and
 * `src/ipc/wireShapes.test.ts` holds every double to the shape Rust actually sends.
 */
export interface LoadedConversation {
  conversation: Omit<Conversation, 'messages'>;
  messages: StoredMessage[];
}

/** One turn as stored — `store::conversations::StoredMessage`. */
export interface StoredMessage {
  id: string;
  conversationId: string;
  role: 'user' | 'assistant' | 'system';
  content: string;
  createdAt: string;
  usage: { inputTokens: number; outputTokens: number } | null;
  vaultOutcomes?: VaultOutcome[];
}

/** A conversation with its messages, for resuming. */
export interface Conversation {
  id: string;
  title: string;
  provider: string;
  model: string;
  createdAt: string;
  updatedAt: string;
  messages: AskMessage[];
}

/** A named prompt invoked by keyword (`tr` → translate to French). */
export interface SavedPrompt {
  id: string;
  keyword: string;
  title: string;
  /** Supports `{{input}}` and `{{selection}}` placeholders. */
  template: string;
  /** Non-null pins this prompt to a provider/model regardless of the default. */
  provider: string | null;
  model: string | null;
}

/**
 * What a question is about: the frontmost app's selection, or a clip the host handed over.
 *
 * **Not a wire shape.** `ask_selection` answers an [`AskSelection`], with the application's name
 * and whether Rust capped it, and `askIpc.askSelection` is where Ask's chip reads it from; the host
 * fills the same fields in for a clip it hands over ("Ask AI about this"), whose preview can be
 * shorter than the clip. (`get_selected_text`, which sent the text alone with none of the gates,
 * is gone from Rust.)
 * `truncated` means the text is not all of the thing it came from. The UI shows it either way —
 * spec §8.4: what will be sent is always visible before it is sent.
 */
export interface SelectionCapture {
  text: string;
  appName: string | null;
  bundleId: string | null;
  truncated: boolean;
}

/**
 * One message on the way to a provider — the backend's `AskMessage`.
 *
 * Anything the backend does not recognise in `role` is treated as the user's own
 * words, so the union is a promise this side keeps rather than a validation the
 * other side performs.
 */
export interface AskWireMessage {
  role: 'user' | 'assistant' | 'system';
  content: string;
  /** Typed vault identities; this IPC shape has no field for vault note text. */
  vault?: VaultRef[];
  /** Unicode-scalar insertion offsets in `content`, parallel to `vault`. */
  vaultOffsets?: number[];
}

/**
 * Arguments for `ask_send`.
 *
 * `conversationId` is required and is *minted by this surface* — `ask_send`
 * returns immediately and never tells us an id, and the `ai:*` events are tagged
 * with the one we sent. `messages` is the whole thread: the backend sends exactly
 * what it is handed and reads no history from the store.
 */
export interface AskSendArgs {
  conversationId: string;
  messages: AskWireMessage[];
  /** Omitted falls back to `ai.defaultProvider`. */
  provider?: string;
  /** Omitted falls back to `ai.defaultModel`. */
  model?: string;
  /** A system prompt, when something supplies one. */
  system?: string;
  /**
   * This turn's own name, minted here like the conversation id and echoed on every `ai:*`
   * event of it. A conversation's turns share its id, and a stopped turn still ends with
   * `ai:done` — so without this, that late end closed the next turn of the same conversation.
   */
  turnId?: string;
}

/** A provider failure, rendered verbatim (spec §10 — never swallowed). */
export interface AskError {
  /** HTTP status when there was one, null for transport/local failures. */
  status: number | null;
  message: string;
}

/** Which provider+model the next send will use. */
export interface ModelChoice {
  provider: string;
  model: string;
}

// ─── Apple's on-device model, the selection, and the one-key verbs (0.3.0) ──────────────────
//
// Hand-written like everything above, for the same reason: Ask's commands are not frozen
// contracts. Each mirrors the DTO the Rust side of stream A serialises, camelCase on the wire.

/** The provider id of Apple's on-device model — the `ai.defaultProvider` variant appended in 0.3.0. */
export const APPLE_PROVIDER_ID = 'apple';

/** Where Apple's on-device model stands on this Mac (`ask_on_device_status`). */
export type OnDeviceState = 'available' | 'appleIntelligenceOff' | 'downloading' | 'unsupported';

/** Why it is not `available`, as Rust names it. */
export type OnDeviceReason =
  | 'appleIntelligenceNotEnabled'
  | 'modelNotReady'
  | 'deviceNotEligible'
  | 'osTooOld'
  | 'notBuilt'
  | 'unknown';

/**
 * `ask_on_device_status`'s answer, and the `ai:on-device-changed` payload (with `notice: null`).
 *
 * Never refused — it reads availability and sends nothing, so it answers with Ask off too. The
 * words are Rust's: `title` and `detail` are drawn as sent, never rewritten here, so the tour,
 * Settings › Ask and Ask's off card say one thing in one voice.
 */
export interface OnDeviceStatus {
  state: OnDeviceState;
  /** `null` when available. */
  reason: OnDeviceReason | null;
  /** The headline: "Ask is on, answered on this Mac". */
  title: string;
  /** One or two sentences under it. */
  detail: string;
  /** `ai.enabled`, now. */
  askOn: boolean;
  /** `ai.defaultProvider === 'apple'`. */
  appleChosen: boolean;
  /** Offer "Open Apple Intelligence settings" (`ask_open_settings_pane`). */
  canOpenSettings: boolean;
  /**
   * Only when asked with `takeNotice: true`: the one-time sentence that Ask turned itself on,
   * handed over once ever. Only the hub asks for it.
   */
  notice: string | null;
}

/** A pane of System Settings Dibs may open (`ask_open_settings_pane`). */
export type SystemSettingsPane = 'appleIntelligence' | 'translationLanguages';

/**
 * `ask_selection`'s answer: the frontmost application's selection, read once per panel show and
 * dropped on hide, or `null` for nothing to offer. Rust has already applied the gates — Ask on,
 * not an ignored app, not a secure field, no credential pattern, at most 32 KiB.
 */
export interface AskSelection {
  text: string;
  chars: number;
  /** The text is less than what was selected (the 32 KiB cap). */
  truncated: boolean;
  appName: string | null;
  bundleId: string | null;
}

/** The one-key verbs: ⌘⇧R, ⌘⇧S, ⌘⇧T. */
export type AskVerb = 'rewrite' | 'summarise' | 'translate';

/** What a verb works on. Rust reads the text itself for every kind but `text`. */
export type AskVerbSource =
  | { kind: 'clip'; id: string }
  | { kind: 'note'; id: string }
  | { kind: 'vault'; id: string; vaultId: import('@dibs/api/generated/VaultId').VaultId; heading?: string | null }
  | { kind: 'selection' }
  | { kind: 'text'; text: string; label?: string | null };

/**
 * `ask_verb`'s arguments, flat on the wire as `ask_send`'s are. Streamed like `ask_send` —
 * `ai:delta` / `ai:done` / `ai:error` with `{ conversationId, turnId }` — and a finished verb
 * answer is one `paste_text` accepts, exactly like an ask.
 */
export interface AskVerbArgs {
  conversationId: string;
  turnId: string;
  verb: AskVerb;
  source: AskVerbSource;
  /** From the saved choice, as the field's ask sends them; `null` lets Rust decide (translate). */
  provider?: string | null;
  model?: string | null;
  /** Translate only; `null` is the user's own language. */
  target?: string | null;
  /**
   * Translate only: the user said yes to a model making a translation this Mac cannot — the card's
   * offer. Without it Rust answers `started: false` with `offer` rather than send the text.
   */
  viaModel?: boolean;
}

/**
 * What `ask_verb` answered. `started: false` is a refusal with a door — translation languages not
 * downloaded, say — and nothing streams; every other refusal rejects with a sentence instead.
 */
export type AskVerbResult =
  | {
      started: true;
      /** "Summary", "Rewrite", "Translation into French". */
      title: string;
      /** Who answers: "Apple on-device model", "On-device translation". */
      via: string;
      /** Answered on this Mac. */
      onDevice: boolean;
      /** What it worked on, as the card names it. */
      sourceLabel: string;
      chars: number;
      truncated: boolean;
    }
  | {
      started: false;
      message: string;
      settingsPane: SystemSettingsPane | null;
      /** Who would make it instead — "Claude Opus 5 · Anthropic" — when ↵ may ask them (`viaModel`). */
      offer?: string | null;
    };
