import { ASK_SETTINGS, stringSetting } from './askSettings';
import { APPLE_PROVIDER_ID, type AiModelInfo, type AiProviderInfo, type ModelChoice } from './types';

export interface ResolvedModel {
  provider: AiProviderInfo;
  model: AiModelInfo;
}

/** Look up a choice, or null when it names something that is not offered. */
export function findModel(providers: AiProviderInfo[], choice: ModelChoice | null): ResolvedModel | null {
  if (!choice) return null;
  const provider = providers.find((p) => p.id === choice.provider);
  const model = provider?.models.find((m) => m.id === choice.model);
  return provider && model ? { provider, model } : null;
}

/**
 * The model Dibs picks for a provider when the user has not named one, or `null` when the
 * provider lists nothing — or, for OpenAI, nothing of GPT-5 or later.
 *
 * `ai.defaultModel` ships empty and means "Dibs picks". It used to ship as `claude-opus-5`, a
 * guess about one provider's catalogue that was a 404 everywhere else — so a user who switched
 * to Gemini was sent to a model Gemini has never heard of. The pick is made from the list the
 * provider itself returned, so it can only ever name something on offer:
 *
 * - **Gemini**: its own `gemini-flash-latest` alias, else the first flash that answers in text.
 *   Most of the catalogue says "flash" — lite, image, TTS, live, native-audio and embedding
 *   models among them — and a default that landed on one of those fails the first send.
 * - **Anthropic**: the first Sonnet, the vendor's own everyday model.
 * - **OpenAI**: the newest numbered full model of GPT-5 or later (`gpt-5.1` over `gpt-5`,
 *   never `-mini`, `-nano`, `-pro`, `-codex` or `-chat-latest`), then the newest GPT-5-or-later
 *   mini, and **never a GPT-4** — with none of those, nothing is picked and the user chooses with
 *   ⌘M. Rust sends no `reasoning_effort` unless Think harder is on (`openai_stages`), and GPT-5.1
 *   and later default to none, so the full model starts as soon as the mini did; it costs
 *   several times as much per token. Newest by version rather than first listed: `/v1/models`
 *   promises no order, and no id is hardcoded, so a model OpenAI retires is never the pick.
 * - **Amazon Bedrock**: the newest Claude Sonnet through an inference profile — current Claude
 *   models answer only through one — and, between two profiles of one model, the one named for
 *   a geography (`us.`) over `global.`, which may route the question to any Region in the
 *   world. Then any Claude, the first listed being a profile (`bedrock.rs` lists those first).
 * - **Anything else**, or no match: the first model listed, which is what this did for every
 *   provider before.
 */
export function recommendedModel(provider: AiProviderInfo): AiModelInfo | null {
  const listed = provider.models;
  const first = (test: (id: string) => boolean) => listed.find((m) => test(m.id));
  let pick: AiModelInfo | undefined;
  switch (provider.id) {
    case 'gemini':
      pick =
        first((id) => id === 'gemini-flash-latest') ??
        first((id) => id.includes('flash') && !NOT_A_CHAT_FLASH.test(id));
      break;
    case 'anthropic':
      pick = first((id) => id.includes('sonnet'));
      break;
    case 'openai':
      // GPT-5 and later only; a key that reaches only GPT-4 models gets no pick at all.
      return (
        newestByVersion(listed, /^gpt-([\d.]+)$/, 5) ?? newestByVersion(listed, /^gpt-([\d.]+)-mini$/, 5) ?? null
      );
    case 'bedrock':
      pick = newestSonnetProfile(listed) ?? first((id) => id.includes('anthropic.claude'));
      break;
  }
  return pick ?? listed[0] ?? null;
}

/**
 * The model whose id carries the highest version in `pattern`'s first group, compared as dotted
 * numbers part by part — `10` above `9.5`, `5.1` above `5` — or `undefined` when none matches.
 */
function newestByVersion(listed: AiModelInfo[], pattern: RegExp, atLeast = 0): AiModelInfo | undefined {
  let best: { model: AiModelInfo; version: number[] } | undefined;
  for (const model of listed) {
    const version = pattern.exec(model.id)?.[1]?.split('.').map((part) => Number(part) || 0);
    if (version === undefined || (version[0] ?? 0) < atLeast) continue;
    if (best === undefined || compareVersions(version, best.version) > 0) best = { model, version };
  }
  return best?.model;
}

function compareVersions(a: number[], b: number[]): number {
  for (let i = 0; i < Math.max(a.length, b.length); i += 1) {
    const difference = (a[i] ?? 0) - (b[i] ?? 0);
    if (difference !== 0) return difference;
  }
  return 0;
}

/**
 * What ⌘M says beside an OpenAI full model when its mini is listed too: Dibs recommends the
 * full model (`recommendedModel`), and it costs several times as much per token, which is the
 * user's to weigh. `null` for every other row. No price is quoted — prices change, and a stale
 * one would be wrong in the one place it is read.
 */
export function costNote(provider: AiProviderInfo, model: AiModelInfo): string | null {
  if (provider.id !== 'openai' || !/^gpt-[\d.]+$/.test(model.id)) return null;
  const mini = provider.models.find((m) => m.id === `${model.id}-mini`);
  return mini ? `costs several times as much per token as ${mini.id}` : null;
}

/** A Bedrock inference profile of a Claude Sonnet: a geography or `global`, then the model id. */
const SONNET_PROFILE = /^([a-z-]+)\.anthropic\.(claude-[a-z0-9-]*sonnet[a-z0-9-]*)/;

/**
 * Bedrock's newest Claude Sonnet profile. The version is the model name's small numbers, read
 * in order once its date and its `-v1:0` revision are dropped — `claude-sonnet-5` is [5],
 * `claude-sonnet-4-5-20250929-v1:0` [4, 5], `claude-3-7-sonnet-20250219-v1:0` [3, 7] — because
 * Anthropic moved the family name from after the number to before it at Claude 4.
 */
function newestSonnetProfile(listed: AiModelInfo[]): AiModelInfo | undefined {
  let best: { model: AiModelInfo; version: number[]; geographic: boolean } | undefined;
  for (const model of listed) {
    const match = SONNET_PROFILE.exec(model.id);
    if (!match) continue;
    const name = (match[2] ?? '').replace(/-\d{8}/g, '').replace(/-v\d+(:\d+)?$/, '');
    const version = (name.match(/\d+/g) ?? []).map(Number);
    const geographic = match[1] !== 'global';
    const order = best === undefined ? 1 : compareVersions(version, best.version);
    if (order > 0 || (order === 0 && geographic && best?.geographic === false)) {
      best = { model, version, geographic };
    }
  }
  return best?.model;
}

/** The Gemini flashes that are not chat models — see `recommendedModel`. */
const NOT_A_CHAT_FLASH = /lite|image|tts|live|audio|embedding/;

/**
 * Whether a saved provider answers on this Mac: Apple's on-device model — by its id, so a binary
 * that does not list it still counts — or any provider the catalogue calls local (Ollama, LM Studio).
 */
export function staysOnTheMac(providers: readonly AiProviderInfo[], providerId: string | null): boolean {
  if (providerId === null) return false;
  if (providerId === APPLE_PROVIDER_ID) return true;
  return providers.some((p) => p.id === providerId && p.local);
}

/**
 * Which provider+model the next send uses.
 *
 * Order: the remembered provider, with the remembered model if it still lists it and its
 * recommended model if not; then the first provider that has a key; then the first provider at
 * all. The remembered choice is validated against what is currently offered rather than
 * trusted — a model gets retired, or a key gets removed, and a panel that silently keeps
 * sending to a dead model id would present a 404 from the provider as if the user had done
 * something wrong.
 *
 * When the saved provider cannot answer, a provider the user set up — a local server, then a hosted
 * one with a key or a sign-in — is chosen before Apple's model, and Apple's before any other (see
 * the fallback below).
 *
 * **Except from a provider that answers on this Mac**, which is never swapped for one that does
 * not: with nothing to answer, the choice is `null` and Ask says why (`setupNeed`'s `held`). The
 * owner's rule for 0.3.0, in their words — "adding a key never moves questions off the Mac unless
 * the user picks that provider". Someone who chose Apple's model or Ollama chose not to send their
 * questions to a company, and the day the model was still downloading or the server was stopped,
 * the fallback sent the next ↵ to whichever cloud had a key in the Keychain.
 */
export function resolveChoice(
  providers: AiProviderInfo[],
  settings: Record<string, unknown>,
): ModelChoice | null {
  const savedProvider = stringSetting(settings, ASK_SETTINGS.provider);
  const savedModel = stringSetting(settings, ASK_SETTINGS.model);
  const withModels = providers.filter((p) => p.models.length > 0);

  const remembered = withModels.find((p) => p.id === savedProvider);
  if (remembered) {
    const model = remembered.models.find((m) => m.id === savedModel) ?? recommendedModel(remembered);
    if (model) return { provider: remembered.id, model: model.id };
  }
  if (staysOnTheMac(providers, savedProvider)) return null;
  if (withModels.length === 0) return null;

  // The saved provider can answer nothing — no key yet, or its server is down — so the next
  // send goes to one that can, with *that* provider's recommendation: a model id saved for
  // another provider means nothing here. In this order:
  //
  // 1. **A local server the user set up** (Ollama answering): on this Mac, and theirs.
  // 2. **A hosted provider the user set up** — a key stored, or Bedrock's sign-in: the provider in
  //    use. 0.2.1 asked the shipped `anthropic` and fell back here to whichever provider had a
  //    key, never writing it down, so an OpenAI-only user reads exactly like this — and putting
  //    Apple's model first moved them onto it (the bug hunt's #5). A user whose questions Apple's
  //    model answers has `apple` saved instead: Rust writes it when it turns Ask on or chooses
  //    Apple, and leaves the provider alone when a key is stored (`ai::on_device`).
  // 3. **Apple's model**, on this Mac, with nobody's key needed.
  // 4. Whatever else is configured, then anything listed.
  const localSetUp = withModels.find((p) => p.configured && p.id !== APPLE_PROVIDER_ID && staysOnTheMac(providers, p.id));
  const hostedSetUp = withModels.find(
    (p) => p.configured && !staysOnTheMac(providers, p.id) && (p.keyStored || (p.signIn != null && !p.signIn.problem)),
  );
  const onTheMac = withModels.find((p) => p.configured && staysOnTheMac(providers, p.id));
  const fallback = localSetUp ?? hostedSetUp ?? onTheMac ?? withModels.find((p) => p.configured) ?? withModels[0];
  const model = fallback ? recommendedModel(fallback) : null;
  return fallback && model ? { provider: fallback.id, model: model.id } : null;
}

/**
 * A conversation reopened from the history (`Conversation.provider`, `.model`), as the Ask tab
 * holds it while it is on screen.
 */
export interface ResumedThread {
  readonly conversationId: string;
  /** Where its questions go: the provider it was had with, until the user picks or agrees to another. */
  readonly choice: ModelChoice;
  /** Its messages have stayed on this Mac — Apple's model, or a local server — so far. */
  readonly onTheMac: boolean;
}

/**
 * Where the next question in a resumed conversation goes — **the owner's ruling**: the provider
 * that conversation was had with, not whatever is chosen now; and if that one cannot answer, or
 * the conversation stayed on this Mac and the question would take it off, the user is asked
 * first. The whole thread goes with every question (`ask_send` reads no history), so a provider
 * swapped in silently would be sent every earlier message too.
 *
 * - `go`: send to `choice` — the thread's own provider, with its model, or that provider's
 *   recommended one when the model is no longer listed (the same company either way).
 * - `ask`: nothing is sent until the user says yes to `choice`, for the reason in `why`.
 * - `none`: the thread's provider cannot answer and nothing else is chosen.
 */
export type ResumedRoute =
  | { readonly kind: 'go'; readonly choice: ModelChoice }
  | { readonly kind: 'ask'; readonly choice: ModelChoice; readonly why: string }
  | { readonly kind: 'none'; readonly why: string };

export function resumedRoute(
  providers: readonly AiProviderInfo[],
  thread: ResumedThread,
  current: ModelChoice | null,
): ResumedRoute {
  const nameOf = (id: string) =>
    providers.find((p) => p.id === id)?.name ?? (id === APPLE_PROVIDER_ID ? 'Apple on-device' : id || 'a provider');
  const own = providers.find(
    (p) => p.id === thread.choice.provider && p.configured && !p.endpointObjection && p.models.length > 0,
  );
  const ownModel = own ? (own.models.find((m) => m.id === thread.choice.model) ?? recommendedModel(own)) : null;
  const history = 'this conversation’s earlier messages go with it';
  if (own && ownModel) {
    const choice = { provider: own.id, model: ownModel.id };
    if (thread.onTheMac && !staysOnTheMac(providers, own.id)) {
      return {
        kind: 'ask',
        choice,
        why: `This conversation has stayed on this Mac. ↵ sends your question to ${own.name} — and ${history}.`,
      };
    }
    return { kind: 'go', choice };
  }
  const gone = `This conversation was with ${nameOf(thread.choice.provider)}, which can’t answer now.`;
  if (current === null) return { kind: 'none', why: `${gone} Press ⌘M to pick a model.` };
  const leaves = thread.onTheMac && !staysOnTheMac(providers, current.provider);
  return {
    kind: 'ask',
    choice: current,
    why: leaves
      ? `${gone} ↵ asks ${nameOf(current.provider)} instead, off this Mac — and ${history}.`
      : `${gone} ↵ asks ${nameOf(current.provider)} instead — and ${history}.`,
  };
}

/** One model, flattened out of its provider for the ⌘M list and its filter. */
export interface ModelRow {
  providerId: string;
  providerName: string;
  model: AiModelInfo;
}

export function modelRows(providers: AiProviderInfo[]): ModelRow[] {
  return providers.flatMap((provider) =>
    provider.models.map((model) => ({
      providerId: provider.id,
      providerName: provider.name,
      model,
    })),
  );
}

/** How a provider stands, as the one line Settings › Ask and ⌘M both show beside its name. */
export interface ProviderStatusLine {
  readonly text: string;
  /** `ready` can answer, `missing` needs a key, `failed` was asked and could not. */
  readonly tone: 'ready' | 'missing' | 'failed';
}

/**
 * A key the provider refused, in Rust's own words for it: `AiError::Provider` displays as
 * `"{provider} returned {status}: {message}"`. A 401 or 403 by that format — and a 400 that
 * says "API key", because Google answers a bad key with 400 `INVALID_ARGUMENT` ("API key not
 * valid", `gemini.rs`'s `a_400_surfaces_googles_own_message`), and Gemini is the provider the
 * report was about. Any other 400 is about the request, not the key.
 */
const KEY_REFUSED = / returned 40[13]:| returned 400: .*\bapi[ _]?key/i;

/**
 * What a provider's row says about it.
 *
 * The report this answers, in the user's words: *"once i have setup a model, say gemini for
 * example, i can't see that i have an api key setup or not"*. `keyStored` was on the wire all
 * along and drawn nowhere except as an "Add key" badge on rows a keyless provider never has.
 *
 * "Key rejected" only for a 401 or 403. A stored key beside a dropped connection is a key that
 * may be fine, and calling it rejected would send someone to replace it — being wrong about a
 * remedy is worse than offering none (`errorHint` learned that from a 503). The provider's own
 * sentence follows either way, so nothing is lost by declining to guess.
 */
export function providerStatus(provider: AiProviderInfo): ProviderStatusLine {
  if (provider.endpointObjection) return { text: provider.endpointObjection, tone: 'failed' };
  // A provider that signs in another way — Bedrock's AWS profile — says which way, unless a key
  // is stored, which is used instead and is said to be.
  const signIn = provider.signIn ?? null;
  if (signIn !== null && !provider.keyStored) {
    if (signIn.problem) return { text: signIn.problem, tone: 'missing' };
    if (provider.error) return { text: provider.error, tone: 'failed' };
    return signIn.waitsForChoice
      ? { text: `Will use ${signIn.via} once chosen in Settings › Ask`, tone: 'ready' }
      : { text: `Using ${signIn.via}`, tone: 'ready' };
  }
  if (provider.requiresKey && !provider.keyStored) return { text: 'No key', tone: 'missing' };
  if (provider.error) {
    if (!provider.keyStored) return { text: provider.error, tone: 'failed' };
    return KEY_REFUSED.test(provider.error)
      ? { text: `Key rejected — ${provider.error}`, tone: 'failed' }
      : { text: `Key saved, but ${provider.error}`, tone: 'failed' };
  }
  if (provider.keyStored) {
    // A Bedrock key with no Region typed goes to the profile's Region, and the profile is not read
    // for a Bedrock nobody chose (`ListedFor` in `ai/service.rs`), so its models wait too.
    if (signIn?.waitsForChoice) return { text: 'Key saved — models listed once chosen in Settings › Ask', tone: 'ready' };
    return signIn !== null
      ? { text: `Key saved — used instead of ${signIn.via}`, tone: 'ready' }
      : { text: 'Key saved', tone: 'ready' };
  }
  return provider.local
    ? { text: 'No key needed (local)', tone: 'ready' }
    : { text: 'No key saved (optional for this endpoint)', tone: 'ready' };
}

/**
 * Whether choosing `providerId` is what lets its models be listed: a sign-in that waits to be
 * chosen (`AiSignIn.waitsForChoice`). Choosing it must then reload the catalogue, or the provider
 * just chosen would go on offering nothing.
 */
export function catalogueWaitsFor(providers: AiProviderInfo[], providerId: unknown): boolean {
  return providers.some((p) => p.id === providerId && p.signIn?.waitsForChoice === true);
}

/** The key verb a provider's row offers. */
export type KeyAction = 'add' | 'replace';

/**
 * Add a key, replace the stored one, or nothing.
 *
 * A stored key can always be replaced — `openKeyPrompt` used to be reachable only when a key
 * was missing, so a key that had stopped working could never be swapped from Ask at all.
 * Nothing is offered where a key cannot help: a local endpoint that takes none, or a URL
 * Dibs refuses to call, which no key fixes. A *hosted* OpenAI-compatible endpoint (Groq,
 * OpenRouter) does take one, so it is offered there.
 */
export function keyAction(provider: AiProviderInfo): KeyAction | null {
  if (provider.keyStored) return 'replace';
  if (provider.endpointObjection) return null;
  if (provider.requiresKey) return 'add';
  return provider.local ? null : 'add';
}

/** One entry in ⌘M: a provider's header, or one of its models. */
export type PickerEntry =
  | {
      readonly kind: 'provider';
      readonly provider: AiProviderInfo;
      readonly status: ProviderStatusLine;
      readonly keyAction: KeyAction | null;
    }
  | { readonly kind: 'model'; readonly row: ModelRow };

/**
 * ⌘M's list: every provider's header, each followed by its models, filtered.
 *
 * Every provider gets a header — including one with nothing to list, which is the point. A
 * model list comes from the provider itself, so a keyless provider has no rows, and a picker
 * built from rows alone made it vanish from the one place that could fix it.
 *
 * Filtering keeps a header only where something under it matched, or where its own name did:
 * a header attached to nothing reads as a rendering bug, but "gem" has to reach Gemini's
 * header when Gemini is the provider with no key.
 */
export function pickerEntries(providers: AiProviderInfo[], query: string): PickerEntry[] {
  const q = query.trim().toLowerCase();
  return providers.flatMap((provider): PickerEntry[] => {
    const rows = filterModelRows(modelRows([provider]), query);
    if (q !== '' && rows.length === 0 && !provider.name.toLowerCase().includes(q)) return [];
    return [
      { kind: 'provider', provider, status: providerStatus(provider), keyAction: keyAction(provider) },
      ...rows.map((row): PickerEntry => ({ kind: 'model', row })),
    ];
  });
}

/**
 * Whether a send can even be attempted, decided from the catalogue rather than
 * from a failure message.
 *
 * `ask_send` rejects with a plain string, so `AiError::MissingKey` — the one error
 * with an inline remedy — arrives flattened. Recognising it by matching that
 * string would break the first time the wording changed. The catalogue already
 * carries the same facts structurally (`requiresKey`, `keyStored`,
 * `endpointObjection`), so the check happens here, before the round trip, and the
 * inline key prompt appears instead of an error banner over an empty answer.
 *
 * Unknown to the catalogue is deliberately `ok`: an empty or stale catalogue must
 * never be the reason a question does not get asked. The backend decides, and its
 * rejection is rendered verbatim.
 */
export type SendGate =
  | { ok: true }
  | { ok: false; reason: 'missing-key'; providerId: string; providerName: string; message: string }
  | { ok: false; reason: 'endpoint'; providerId: string; providerName: string; message: string };

export function sendGate(providers: AiProviderInfo[], choice: ModelChoice): SendGate {
  const provider = providers.find((p) => p.id === choice.provider);
  if (!provider) return { ok: true };

  if (provider.endpointObjection) {
    return {
      ok: false,
      reason: 'endpoint',
      providerId: provider.id,
      providerName: provider.name,
      message: provider.endpointObjection,
    };
  }
  if (provider.requiresKey && !provider.keyStored) {
    return {
      ok: false,
      reason: 'missing-key',
      providerId: provider.id,
      providerName: provider.name,
      message: `${provider.name} has no API key stored yet.`,
    };
  }
  return { ok: true };
}

/**
 * Whether the remedy for a *rejected* send is "add a key".
 *
 * Same structural check as `sendGate`, for the case where the rejection came back
 * anyway — a key deleted in another window, or a catalogue this surface had not
 * refreshed. Still no string-matching on the message; the message itself is
 * rendered untouched beside the prompt.
 */
export function remedyIsKey(providers: AiProviderInfo[], choice: ModelChoice): boolean {
  const gate = sendGate(providers, choice);
  return !gate.ok && gate.reason === 'missing-key';
}

/** Case-insensitive filter over provider name, model label and model id. */
export function filterModelRows(rows: ModelRow[], query: string): ModelRow[] {
  const q = query.trim().toLowerCase();
  if (!q) return rows;
  return rows.filter(
    (r) =>
      r.providerName.toLowerCase().includes(q) ||
      r.model.label.toLowerCase().includes(q) ||
      r.model.id.toLowerCase().includes(q) ||
      // So typing "local" finds every on-device model, which is the query
      // someone worried about egress will actually type.
      (r.model.local && 'local'.startsWith(q)),
  );
}

/** What Ask needs before it can answer anything, when it cannot yet. */
export type SetupNeed =
  | { readonly kind: 'key'; readonly providerId: string; readonly providerName: string }
  /**
   * The provider the user chose answers on this Mac and has nothing to answer with yet — Apple's
   * model downloading, Ollama stopped — and Ask will not send elsewhere instead (`resolveChoice`).
   * `reason` is the provider's own sentence when it gave one.
   */
  | { readonly kind: 'held'; readonly providerId: string; readonly providerName: string; readonly reason: string | null }
  | { readonly kind: 'model' };

/**
 * The one setup step standing between Ask and its first answer, or `null` when a model can
 * answer now.
 *
 * "if nothing is configured for the AI provider, then it asks you to configure the AI thing."
 * A missing key is the common case — every hosted provider needs one and none ship with one —
 * so it is asked for by name: the provider the user chose, or else the first one still
 * waiting for a key. Anything else (a key-less endpoint that is down, a provider with no
 * models) is a choice only the model picker can offer.
 */
export function setupNeed(
  providers: AiProviderInfo[],
  settings: Record<string, unknown>,
  resolved: ResolvedModel | null,
): SetupNeed | null {
  if (resolved !== null) return null;
  const preferredId = stringSetting(settings, ASK_SETTINGS.provider);
  if (staysOnTheMac(providers, preferredId)) {
    const held = providers.find((p) => p.id === preferredId);
    return {
      kind: 'held',
      providerId: preferredId!,
      providerName: held?.name ?? 'Apple on-device',
      reason: held?.endpointObjection ?? held?.error ?? null,
    };
  }
  const preferred =
    providers.find((p) => p.id === preferredId) ?? providers.find((p) => p.requiresKey && !p.keyStored);
  if (preferred !== undefined && preferred.requiresKey && !preferred.keyStored) {
    return { kind: 'key', providerId: preferred.id, providerName: preferred.name };
  }
  return { kind: 'model' };
}
