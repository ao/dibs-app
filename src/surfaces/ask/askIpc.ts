/**
 * Ask's calls into the core.
 *
 * Everything goes through `src/ipc/client`'s `invoke` — never
 * `@tauri-apps/api` (enforced by `cargo test --test architecture`).
 *
 * ## What is real and what is not
 *
 * Five AI commands are landed and registered in `lib.rs`: `list_ai_providers`,
 * `set_ai_key`, `delete_ai_key`, `ask_send`, `ask_cancel`. Those talk to a real
 * provider with the user's own key. The archive (`list_conversations`,
 * `get_conversation`), saved prompts, the selection capture and `push_clip` /
 * `copy_text` / `open_url` are **not** registered, so under Tauri they reject —
 * which is why every one of them below has a documented fallback. A surface whose
 * history list is empty is usable; a surface that throws on mount is not.
 *
 * The browser harness (`npm run dev:web`, never Tauri, never a production
 * bundle, never tests) serves those same commands from `./devBackend`, which
 * drives real `ai:delta` / `ai:done` / `ai:error` events through `emitMock`. What
 * you see in a browser tab is therefore the production code path with a different
 * source of tokens — that is what keeps the no-Rust workflow honest.
 *
 * ## Keys
 *
 * A key goes one way only. `set_ai_key` writes it to the Keychain and there is no
 * command that returns one — `ApiKey` is not `Serialize` on the Rust side, so a
 * command that tried would not compile (AGENTS.md rule 6). The UI can therefore
 * only ever show *that* a key is stored (`keyStored`), never its value, and
 * nothing here should ever be given a way to read one back.
 */
import type { Clip, Note, NoteSummary } from '@dibs/api';
import type { ClipSort } from '../clipboard/search';
import { invoke, isTauri } from '../../ipc/client';
import { clipUncertain } from '../clipboard/format';
import { writeSettingInTurn } from '../settings/settingsIpc';
import type { AttachedItem } from './attachments';
import type {
  AiProviderInfo,
  AskSelection,
  AskSendArgs,
  AskVerbArgs,
  AskVerbResult,
  Conversation,
  ConversationSummary,
  LoadedConversation,
  OnDeviceStatus,
  SavedPrompt,
  SystemSettingsPane,
} from './types';

/**
 * Commands the browser dev backend answers. Deliberately explicit: anything not
 * in here (`get_settings`, `set_setting`, …) reaches the real shared mock, so
 * settings persistence is exercised against the same code path the app uses.
 */
export const ASK_DEV_COMMANDS: ReadonlySet<string> = new Set([
  'ask_send',
  'ask_cancel',
  'list_ai_providers',
  'set_ai_key',
  'delete_ai_key',
  'list_conversations',
  'get_conversation',
  'delete_conversation',
  'conversations_citing_clip',
  'list_saved_prompts',
  'copy_text',
  'open_url',
]);

/**
 * `import.meta.env.DEV` is statically replaced, so the dynamic import below is
 * dead-code-eliminated from `vite build` — the dev backend and its canned
 * responses can never reach a shipped bundle. `TEST` keeps it out of the test
 * run too: a test that stubs `invoke` should see its stub, not a fallback.
 */
const DEV_BACKEND_ACTIVE = import.meta.env.DEV && !import.meta.env.TEST && !isTauri;

async function call<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  if (DEV_BACKEND_ACTIVE && ASK_DEV_COMMANDS.has(cmd)) {
    const { devInvoke } = await import('./devBackend');
    return devInvoke<T>(cmd, args);
  }
  return invoke<T>(cmd, args);
}

/**
 * Turn a rejection into a message worth showing a human.
 *
 * Tauri rejects commands with a plain string, `Error`s carry `.message`, and a
 * thrown object carries neither — all three happen, and "[object Object]" in
 * the UI is exactly the generic failure spec §10 forbids.
 */
export function errorMessage(err: unknown): string {
  if (typeof err === 'string') return err;
  if (err instanceof Error) return err.message;
  if (err && typeof err === 'object' && 'message' in err) return String((err as { message: unknown }).message);
  return String(err);
}

/**
 * Start a turn.
 *
 * Resolves as soon as the request is in flight — the answer arrives as
 * `ai:delta` / `ai:done` / `ai:error` tagged with the `conversationId` we sent.
 *
 * It rejects **only** on a pre-flight failure: no key, an unknown model, a
 * refused endpoint. The backend leaves the event sink untouched in that case, so
 * no `ai:error` follows and a rejection can be shown directly without any risk of
 * double-reporting the same failure.
 */
export function askSend(args: AskSendArgs): Promise<void> {
  return call<void>('ask_send', args as unknown as Record<string, unknown>);
}

/**
 * Abort a streaming answer. `null` means "every turn this window started".
 *
 * Resolves `false` when there was nothing streaming — cancelling a turn that just
 * finished is a no-op, not an error. A cancelled turn ends with an `ai:done`
 * carrying whatever partial text arrived, never an `ai:error`.
 */
export function askCancel(conversationId: string | null): Promise<boolean> {
  return call<boolean>('ask_cancel', { conversationId });
}

/**
 * Store an API key for a provider (spec §10's inline prompt).
 *
 * The key crosses the IPC boundary exactly once, in this direction, on its way to
 * the Keychain. It is never returned, never persisted in settings.json, and must
 * never be held in component state after this resolves.
 */
export function setAiKey(provider: string, key: string): Promise<void> {
  return call<void>('set_ai_key', { provider, key });
}

/** Forget a provider's key. */
export function deleteAiKey(provider: string): Promise<void> {
  return call<void>('delete_ai_key', { provider });
}

/**
 * Run a read that the surface can live without.
 *
 * Rejections stay rejections in the functions below rather than being swallowed
 * there, because "no conversations" and "conversation history is unavailable" are
 * different things to put in front of a user. Callers that genuinely do not care
 * wrap the call in this instead of writing the same try/catch five times.
 */
export async function tolerant<T>(pending: Promise<T>, fallback: T, what: string): Promise<T> {
  try {
    return await pending;
  } catch (err) {
    console.debug(`${what} unavailable`, errorMessage(err));
    return fallback;
  }
}

/**
 * Providers and their models.
 *
 * **One network round trip per configured provider, every call, no caching on
 * either side.** Call `loadProviderCatalogue` in `./providerCatalogue` instead of
 * this — it is the cache, and it is the only thing that should call this
 * directly.
 *
 * `forSettings` is Settings › Ask on screen: Amazon Bedrock's row there says whether its AWS
 * profile exists, so Rust may read `~/.aws` for it. Without it, Rust reads nothing there unless
 * Bedrock is the provider Ask uses (`ai::service::ListedFor`).
 */
export async function listProviders({ forSettings }: { forSettings: boolean }): Promise<AiProviderInfo[]> {
  return (await call<AiProviderInfo[]>('list_ai_providers', { forSettings })) ?? [];
}

/**
 * The resumable archive, newest first. `questionsOnly` is All's: it searches on every keystroke,
 * so it reads titles and questions and leaves the answers to ⌘Y (`conversations::Within`).
 */
export async function listConversations(
  query: string,
  limit: number,
  opts: { questionsOnly?: boolean } = {},
): Promise<ConversationSummary[]> {
  const args = opts.questionsOnly === true ? { query, limit, questionsOnly: true } : { query, limit };
  return (await call<ConversationSummary[]>('list_conversations', args)) ?? [];
}

/**
 * How many kept Ask conversations cite a clip — what hiding it will take out of them, asked just
 * before the hide (`store::conversations::citing_clip`).
 */
export async function conversationsCitingClip(clipId: string): Promise<number> {
  return (await call<number>('conversations_citing_clip', { clipId })) ?? 0;
}

/** Delete a kept conversation for good. Resolves whether there was one (`false`: already gone). */
export async function deleteConversation(id: string): Promise<boolean> {
  return (await call<boolean>('delete_conversation', { id })) === true;
}

/**
 * One conversation with its messages, for resuming — unwrapped from the nested
 * `LoadedConversation` Rust sends (see that type for what reading it flat cost).
 *
 * Rejects for a thread that is gone (`null`): the caller's toast is the right answer to a resume
 * of something deleted. A stored `system` turn is left out, because the thread has no way to show
 * one and replaying it as the user's words would be worse.
 */
export async function getConversation(id: string): Promise<Conversation> {
  const loaded = await call<LoadedConversation | null>('get_conversation', { id });
  if (loaded === null || loaded === undefined) throw new Error('it is no longer there');
  return {
    ...loaded.conversation,
    messages: loaded.messages.flatMap(({ id: messageId, role, content, createdAt, vaultOutcomes }) =>
      role === 'system' ? [] : [{ id: messageId, role, content, createdAt, vaultOutcomes }],
    ),
  };
}

/** Keyword-invoked prompts. */
export async function listSavedPrompts(): Promise<SavedPrompt[]> {
  return (await call<SavedPrompt[]>('list_saved_prompts')) ?? [];
}

/**
 * What was selected in the frontmost app, or `null` when there is nothing to offer —
 * `ask_selection`.
 *
 * Rust reads it once per opening of the panel, behind the gates (Ask on, not an ignored app, not
 * a secure field, no credential pattern, at most 32 KiB), only while the panel is on screen, and
 * drops it on hide. **`fresh: true` starts the opening's read** — the hub's, on `surface:shown`
 * (`useSelection`) — and every other caller in the same opening (Ask's chip, a verb) asks without
 * it and gets that same capture. So the Selection row and Ask's chip are two readings of one
 * capture, never two reads of another application. It replaced `get_selected_text`, which sent
 * the text alone: no application name for the chip, and none of those gates.
 *
 * Never throws: an older binary without the command, no Accessibility grant and no selection all
 * look the same from here, and none of them is a reason to put an error on a surface the user
 * opened to type a question. Whitespace is nothing to offer, as it always was.
 */
export async function askSelection(options: { readonly fresh?: boolean } = {}): Promise<AskSelection | null> {
  try {
    const selection = await call<AskSelection | null>('ask_selection', options.fresh === true ? { fresh: true } : {});
    if (selection === null || typeof selection !== 'object' || typeof selection.text !== 'string') return null;
    return selection.text.trim() === '' ? null : selection;
  } catch {
    return null;
  }
}

/**
 * Where Apple's on-device model stands on this Mac — `ask_on_device_status`. Never refused, Ask
 * off included: it reads availability and sends nothing.
 *
 * `takeNotice` asks for the one-time "Ask is on now" sentence, which Rust hands over once ever —
 * so only the hub passes `true`; the tour and Settings read the state alone.
 */
export function askOnDeviceStatus(takeNotice: boolean): Promise<OnDeviceStatus> {
  return call<OnDeviceStatus>('ask_on_device_status', { takeNotice });
}

/** Open System Settings at a pane — `ask_open_settings_pane`. Rejects with a sentence if macOS would not. */
export function askOpenSettingsPane(pane: SystemSettingsPane): Promise<void> {
  return call<void>('ask_open_settings_pane', { pane });
}

/**
 * Start a one-key verb — `ask_verb` — streamed like `ask_send` and tagged with the same two ids.
 *
 * Rejects (a sentence) before anything streams: a hidden clip, nothing to work on, Ask off for a
 * rewrite or a summary, no model. Resolves `started: false` for a refusal that has a door — the
 * translation languages not downloaded — with the pane that fixes it.
 */
export function askVerb(args: AskVerbArgs): Promise<AskVerbResult> {
  return call<AskVerbResult>('ask_verb', args as unknown as Record<string, unknown>);
}

/**
 * Put text on the system clipboard (⌘C).
 *
 * Rust owns the pasteboard — the webview has no business writing UTIs, and
 * `Clipboard::write` is the trait that already does it (spec §5.4). The
 * `navigator.clipboard` branch is a fallback, not the design: it exists so the
 * button still works in a browser tab and before `copy_text` lands.
 */
export async function copyToClipboard(text: string, turnId?: string): Promise<void> {
  try {
    await call<void>('copy_text', { text, turnId });
  } catch (err) {
    // Inside Dibs, Rust's refusal is the privacy decision. Falling back to the webview clipboard
    // there would publish the same hidden-derived text without `ConcealedType`.
    if (isTauri || !navigator.clipboard?.writeText) throw err;
    await navigator.clipboard.writeText(text);
  }
}

/** One of decision 10's independent clipboard/history outcomes. */
export interface CopyOutcome {
  readonly copied: boolean;
  readonly kept: boolean;
  readonly message: string;
}

/** File text as a new clip and copy it (⌘⇧C). Rust reports both outcomes. */
export function pushClip(text: string): Promise<CopyOutcome> {
  return call<CopyOutcome>('push_clip', { text });
}

/**
 * Open a link from a model's answer in the user's browser.
 *
 * Never a bare `<a href>` navigation: the panel is a single long-lived webview
 * created at startup and kept warm (spec §8.1). Letting it navigate to a URL a
 * model produced would destroy the surface and blow the 300ms budget on the
 * next ⌥Space, so the URL leaves through the OS instead.
 *
 * Resolves to why the link was not opened, or `null` when it was. A refusal used to end in a
 * `console.debug` here, so a click on a link Rust refused did nothing on screen at all; the
 * reason now goes back to the link, and from there to the surface (`Markdown`'s `AnswerLinks`).
 */
export async function openExternal(url: string): Promise<string | null> {
  try {
    await call<void>('open_url', { url });
    return null;
  } catch (err) {
    // Only the browser harness, which has no shell to delegate to. Inside the app a refusal
    // — `open_url`'s scheme allowlist, or Launch Services failing — must not become a window
    // opened on the model's URL from this webview.
    if (isTauri) return errorMessage(err);
    window.open(url, '_blank', 'noreferrer');
    return null;
  }
}

/** Hide the panel (Esc with nothing in flight). */
export async function hideAsk(): Promise<void> {
  try {
    await invoke<void>('hide_surface', { surface: 'ask' });
  } catch (err) {
    // No panel in a browser tab. Not worth a toast.
    console.debug('hide_surface unavailable', errorMessage(err));
  }
}

/**
 * Read the persisted model choice.
 *
 * Preferences are backend settings, never component state (AGENTS.md rule 7),
 * so "remembers the last choice" is `get_settings` + `set_setting` rather than
 * `localStorage` — which would also be invisible to the settings UI and lost on
 * a sync (spec §16).
 */
export async function readSettings(): Promise<Record<string, unknown>> {
  try {
    return (await invoke<Record<string, unknown>>('get_settings')) ?? {};
  } catch (err) {
    console.debug('get_settings unavailable', errorMessage(err));
    return {};
  }
}

/**
 * Persist one setting. Silent on failure — losing a preference is not fatal. In turn with every
 * other write of this window (`settings/settingsIpc.ts`), so the provider and the model chosen
 * one after the other land in that order.
 */
export async function writeSetting(key: string, value: unknown): Promise<void> {
  try {
    await writeSettingInTurn(key, value);
  } catch (err) {
    console.debug(`set_setting(${key}) unavailable`, errorMessage(err));
  }
}

// ─── Tools and @-chips ───────────────────────────────────────────────────────

/**
 * The user's ✓ (`approved`) or ✗ on an ask-first tool call — `ask_tool_decision`.
 *
 * Resolves `false` when nothing was waiting on that id any more (answered, timed out, or its
 * turn stopped); that is a late click, not an error. A rejection is the command being absent —
 * an older binary — and is reported as `false` too, since nothing will run either way.
 */
export async function askToolDecision(approvalId: string, approved: boolean): Promise<boolean> {
  try {
    return Boolean(await call<boolean>('ask_tool_decision', { approvalId, approved }));
  } catch (err) {
    console.debug('ask_tool_decision unavailable', errorMessage(err));
    return false;
  }
}

/**
 * What an @-chip attaches, read by Rust — `ask_attachment`. Rejects for a hidden clip, which
 * Rust never sends, and for one that is gone; the surface says so beside the composer.
 *
 * `file` (`id` is the path) is the field's ⌘↵ on a file row. Another stream adds that kind; until
 * it lands Rust refuses it by name, and the chip says why and the question goes without it.
 */
export async function askAttachment(
  kind: 'clip' | 'note' | 'recent' | 'vault' | 'file',
  options: {
    id?: string;
    count?: number;
    heading?: string | null;
    vaultId?: import('@dibs/api/generated/VaultId').VaultId;
  } = {},
): Promise<AttachedItem[]> {
  return (
    (await call<AttachedItem[]>('ask_attachment', {
      kind,
      id: options.id,
      count: options.count,
      vaultId: options.vaultId,
      heading: options.heading ?? null,
    })) ?? []
  );
}

/**
 * Clips for the `@clip` picker, in the user's clipboard sort and with the best matches first —
 * hidden ones left out, and those Rust never sends to a model (`clipUncertain`): a picker row
 * that `ask_attachment` then refuses is a control that cannot work (AGENTS.md §1.1).
 */
export async function pickerClips(query: string, sort: ClipSort): Promise<Clip[]> {
  const clips = (await call<Clip[]>('list_clips', { query, mode: 'mixed', sort, limit: 40 })) ?? [];
  return clips.filter((clip) => (clip.meta as { secret?: unknown } | null)?.secret !== true && !clipUncertain(clip));
}

/** Notes for the `@note` picker. */
export async function pickerNotes(query: string): Promise<NoteSummary[]> {
  return (await call<NoteSummary[]>('list_notes', { query, limit: 40 })) ?? [];
}

/**
 * One vault search result, as `vault_search` answers it: the note, the heading the match is
 * under, and a line of it. What `@vault` attaches is not this — Rust reads the note itself
 * (`ask_attachment` with `kind: 'vault'`), leaving out a private note and any passage that looks
 * like a credential, which the field's own search does not.
 */
export interface VaultHit {
  path: string;
  title: string;
  heading?: string | null;
  snippet?: string | null;
  vaultId?: import('@dibs/api/generated/VaultId').VaultId;
}

/**
 * Vault notes for the `@vault` picker — `vault_search`. Rejects without a vault, which the picker
 * says in words rather than as an empty list.
 */
export async function searchVault(query: string): Promise<VaultHit[]> {
  return (await call<VaultHit[]>('vault_search', { query, limit: 30 })) ?? [];
}

/** One clip, for a citation's peek. `null` when it is gone. */
export async function getClip(id: string): Promise<Clip | null> {
  try {
    return await call<Clip>('get_clip', { id });
  } catch {
    return null;
  }
}

/** One note, for a citation's peek. `null` when it is gone. */
export async function getNote(id: string): Promise<Note | null> {
  return (await call<Note | null>('get_note', { id })) ?? null;
}
