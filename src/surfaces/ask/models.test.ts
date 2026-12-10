import { describe, expect, it } from 'vitest';
import {
  costNote,
  catalogueWaitsFor,
  filterModelRows,
  findModel,
  keyAction,
  modelRows,
  pickerEntries,
  providerStatus,
  recommendedModel,
  remedyIsKey,
  resolveChoice,
  resumedRoute,
  sendGate,
  setupNeed,
  type PickerEntry,
} from './models';
import { isAtBottom } from './useStickyScroll';
import { ASK_SETTINGS } from './askSettings';
import type { AiModelInfo, AiProviderInfo } from './types';

/**
 * A catalogue entry as `list_ai_providers` returns one. Defaults describe a
 * hosted provider with a key, since that is the ordinary case; every test states
 * only the field it is about.
 */
function provider(over: Partial<AiProviderInfo> & Pick<AiProviderInfo, 'id' | 'name'>): AiProviderInfo {
  const requiresKey = over.requiresKey ?? true;
  const keyStored = over.keyStored ?? true;
  return {
    configured: keyStored || !requiresKey,
    keyStored,
    requiresKey,
    local: false,
    endpointObjection: null,
    error: null,
    models: [],
    ...over,
  };
}

/** Models by id alone: the label is the id, which is all the recommendation reads. */
function models(...ids: string[]): AiModelInfo[] {
  return ids.map((id) => ({ id, label: id, local: false }));
}

const PROVIDERS: AiProviderInfo[] = [
  provider({
    // Keyless, so it offers nothing: the backend does not ask a provider that can
    // only 401. This is the state a real catalogue reports for one never set up,
    // and the reason a picker built only from model rows would hide it entirely.
    id: 'gemini',
    name: 'Google Gemini',
    keyStored: false,
    models: [],
  }),
  provider({
    id: 'anthropic',
    name: 'Anthropic',
    models: [
      { id: 'claude-opus-5', label: 'Opus 5', local: false, contextWindow: 200_000 },
      { id: 'claude-sonnet-5', label: 'Sonnet 5', local: false, contextWindow: 200_000 },
      { id: 'claude-haiku-4-5-20251001', label: 'Haiku 4.5', local: false, contextWindow: 200_000 },
    ],
  }),
  provider({
    id: 'compatible',
    name: 'OpenAI-compatible',
    requiresKey: false,
    keyStored: false,
    local: true,
    models: [{ id: 'llama3.3:70b', label: 'Llama 3.3 70B', local: true, contextWindow: 128_000 }],
  }),
];

describe('recommendedModel', () => {
  it('takes Gemini’s own "latest flash" alias when it is listed', () => {
    const gemini = provider({
      id: 'gemini',
      name: 'Google Gemini',
      models: models('gemini-2.5-pro', 'gemini-2.5-flash', 'gemini-flash-latest'),
    });
    expect(recommendedModel(gemini)?.id).toBe('gemini-flash-latest');
  });

  it('otherwise takes the first Gemini flash that is a chat model', () => {
    // Every one of these says "flash" and none of them answers a question in text: a
    // default that landed on the TTS or the embedding model would fail the first send.
    const gemini = provider({
      id: 'gemini',
      name: 'Google Gemini',
      models: models(
        'gemini-2.5-pro',
        'gemini-2.5-flash-lite',
        'gemini-2.5-flash-image',
        'gemini-2.5-flash-preview-tts',
        'gemini-live-2.5-flash',
        'gemini-2.5-flash-native-audio-dialog',
        'gemini-embedding-flash-001',
        'gemini-2.5-flash',
      ),
    });
    expect(recommendedModel(gemini)?.id).toBe('gemini-2.5-flash');
  });

  it('takes the first Sonnet for Anthropic', () => {
    const anthropic = provider({
      id: 'anthropic',
      name: 'Anthropic',
      models: models('claude-opus-5', 'claude-sonnet-5', 'claude-sonnet-4-5'),
    });
    expect(recommendedModel(anthropic)?.id).toBe('claude-sonnet-5');
  });

  it('takes the newest numbered full model for OpenAI, never a mini, nano, pro or dated one', () => {
    // The research's finding: OpenAI defaulted to `gpt-5-mini` for speed. Rust now asks for low
    // reasoning effort, so the full model starts as soon and answers better (`openai_stages`).
    const openai = provider({
      id: 'openai',
      name: 'OpenAI',
      models: models(
        'gpt-5-mini',
        'gpt-5-2025-08-07',
        'gpt-5',
        'gpt-5-nano',
        'gpt-5-pro',
        'gpt-5-codex',
        'gpt-5-chat-latest',
        'gpt-4o',
        'gpt-4.1',
      ),
    });
    expect(recommendedModel(openai)?.id).toBe('gpt-5');
  });

  it('takes the newest full model whatever order OpenAI lists them in, and a mini only when no full model is listed', () => {
    const openai = (...ids: string[]) => provider({ id: 'openai', name: 'OpenAI', models: models(...ids) });
    expect(recommendedModel(openai('gpt-4.1', 'gpt-5', 'gpt-5.1-mini'))?.id).toBe('gpt-5');
    expect(recommendedModel(openai('gpt-5', 'gpt-5.1', 'gpt-4.1'))?.id).toBe('gpt-5.1');
    expect(recommendedModel(openai('gpt-10', 'gpt-9.5'))?.id).toBe('gpt-10');
    expect(recommendedModel(openai('gpt-4.1-mini', 'gpt-5-mini', 'gpt-4o-mini'))?.id).toBe('gpt-5-mini');
  });

  it('says beside an OpenAI full model that it costs more than its listed mini, and nowhere else', () => {
    const openai = provider({ id: 'openai', name: 'OpenAI', models: models('gpt-5', 'gpt-5-mini', 'gpt-5.1') });
    expect(costNote(openai, openai.models[0]!)).toBe('costs several times as much per token as gpt-5-mini');
    expect(costNote(openai, openai.models[1]!), 'not on the mini').toBeNull();
    expect(costNote(openai, openai.models[2]!), 'no 5.1 mini listed').toBeNull();
  });

  it('never auto-picks a GPT-4 model for OpenAI: with no GPT-5 or later, the user picks with ⌘M', () => {
    const openai = (...ids: string[]) => provider({ id: 'openai', name: 'OpenAI', models: models(...ids) });
    expect(recommendedModel(openai('gpt-4.1', 'gpt-4o', 'gpt-4o-mini'))).toBeNull();
    expect(recommendedModel(openai('gpt-4o', 'gpt-4.1', 'gpt-5-mini'))?.id).toBe('gpt-5-mini');
    expect(recommendedModel(openai('dall-e-3', 'gpt-4.1', 'gpt-6'))?.id).toBe('gpt-6');
  });

  it('falls back to the first model listed when nothing matches, or for any other provider', () => {
    expect(
      recommendedModel(provider({ id: 'anthropic', name: 'Anthropic', models: models('claude-opus-5') }))?.id,
    ).toBe('claude-opus-5');
    expect(recommendedModel(PROVIDERS[2] as AiProviderInfo)?.id).toBe('llama3.3:70b');
  });

  it('has nothing to recommend from a provider that lists nothing', () => {
    expect(recommendedModel(PROVIDERS[0] as AiProviderInfo)).toBeNull();
  });

  /** Amazon Bedrock, listing what us-east-1 lists: inference profiles first, then on-demand models. */
  const bedrock = (...ids: string[]) => provider({ id: 'bedrock', name: 'Amazon Bedrock', models: models(...ids) });

  it('takes the newest Claude Sonnet inference profile on Bedrock, in its geography before global', () => {
    // The user's own account lists both of these. Sonnet 5 is the newer; and between two
    // profiles of one model, the one named for a geography keeps the request in it, where
    // `global.` may route it to any Region in the world.
    expect(
      recommendedModel(
        bedrock(
          'global.anthropic.claude-sonnet-4-5-20250929-v1:0',
          'us.anthropic.claude-3-7-sonnet-20250219-v1:0',
          'us.anthropic.claude-sonnet-5',
          'us.anthropic.claude-opus-5',
          'anthropic.claude-3-haiku-20240307-v1:0',
        ),
      )?.id,
    ).toBe('us.anthropic.claude-sonnet-5');
    expect(
      recommendedModel(
        bedrock('global.anthropic.claude-sonnet-4-5-20250929-v1:0', 'us.anthropic.claude-sonnet-4-5-20250929-v1:0'),
      )?.id,
    ).toBe('us.anthropic.claude-sonnet-4-5-20250929-v1:0');
    // Versions compare as numbers, and the old `claude-3-5-sonnet` naming still sorts below 4.
    expect(
      recommendedModel(
        bedrock('us.anthropic.claude-3-5-sonnet-20241022-v2:0', 'us.anthropic.claude-sonnet-4-20250514-v1:0'),
      )?.id,
    ).toBe('us.anthropic.claude-sonnet-4-20250514-v1:0');
  });

  it('prefers a Sonnet through an inference profile to the same Sonnet on demand', () => {
    // Profiles are the route AWS keeps current models on, and the on-demand id of a model that
    // has a profile is the one AWS retires first.
    expect(
      recommendedModel(
        bedrock('anthropic.claude-3-5-sonnet-20240620-v1:0', 'us.anthropic.claude-3-5-sonnet-20240620-v1:0'),
      )?.id,
    ).toBe('us.anthropic.claude-3-5-sonnet-20240620-v1:0');
  });

  it('then any Claude on Bedrock, then the first model listed', () => {
    expect(
      recommendedModel(bedrock('us.amazon.nova-pro-v1:0', 'us.anthropic.claude-opus-5', 'meta.llama3-8b-instruct-v1:0'))
        ?.id,
    ).toBe('us.anthropic.claude-opus-5');
    expect(recommendedModel(bedrock('us.amazon.nova-pro-v1:0', 'meta.llama3-8b-instruct-v1:0'))?.id).toBe(
      'us.amazon.nova-pro-v1:0',
    );
  });
});

describe('resolveChoice', () => {
  it('uses the remembered provider and model', () => {
    const choice = resolveChoice(PROVIDERS, {
      [ASK_SETTINGS.provider]: 'compatible',
      [ASK_SETTINGS.model]: 'llama3.3:70b',
    });
    expect(choice).toEqual({ provider: 'compatible', model: 'llama3.3:70b' });
  });

  it('uses the recommended model when none is saved', () => {
    // `ai.defaultModel` ships empty, which means "Dibs picks" — and what it picks is a
    // model this provider actually lists, never a literal that is a 404 elsewhere.
    const choice = resolveChoice(PROVIDERS, {
      [ASK_SETTINGS.provider]: 'anthropic',
      [ASK_SETTINGS.model]: '',
    });
    expect(choice).toEqual({ provider: 'anthropic', model: 'claude-sonnet-5' });
  });

  it('keeps the remembered provider but replaces a model it no longer offers with the recommended one', () => {
    const choice = resolveChoice(PROVIDERS, {
      [ASK_SETTINGS.provider]: 'anthropic',
      [ASK_SETTINGS.model]: 'claude-retired-1',
    });
    expect(choice).toEqual({ provider: 'anthropic', model: 'claude-sonnet-5' });
  });

  // The three below are about hosted providers among themselves, so they are asked of a catalogue
  // with nothing on this Mac in it: with one there, it answers first (the block further down).
  const HOSTED = PROVIDERS.filter((p) => !p.local);

  it('prefers a provider that has a key when nothing is remembered', () => {
    // Gemini is first in the list but unconfigured; sending there would return a
    // 401 that looks like the user's fault.
    expect(resolveChoice(HOSTED, {})).toEqual({ provider: 'anthropic', model: 'claude-sonnet-5' });
  });

  it('falls back to the first provider with models when none is configured', () => {
    const none = PROVIDERS.map((p) => ({ ...p, configured: false, keyStored: false }));
    expect(resolveChoice(none, {})).toEqual({ provider: 'anthropic', model: 'claude-sonnet-5' });
  });

  it('ignores a remembered provider that now offers nothing, for one that has a key', () => {
    // A key removed: the panel must not keep sending to a model that is no longer on offer
    // and present the 404 as the user's fault. A *hosted* provider only — a local or
    // on-device one that stops answering is the exception, and the block below says why.
    const choice = resolveChoice(HOSTED, {
      [ASK_SETTINGS.provider]: 'gemini',
      [ASK_SETTINGS.model]: 'gemini-2.5-pro',
    });
    expect(choice).toEqual({ provider: 'anthropic', model: 'claude-sonnet-5' });
  });

  it('returns null when there is nothing to choose', () => {
    expect(resolveChoice([], {})).toBeNull();
    expect(resolveChoice([provider({ id: 'x', name: 'X' })], {})).toBeNull();
  });
});

describe('sendGate', () => {
  it('lets a configured provider through', () => {
    expect(sendGate(PROVIDERS, { provider: 'anthropic', model: 'claude-opus-5' })).toEqual({ ok: true });
  });

  it('lets a keyless local provider through, because it needs no key', () => {
    expect(sendGate(PROVIDERS, { provider: 'compatible', model: 'llama3.3:70b' })).toEqual({ ok: true });
  });

  it('stops a provider that requires a key and has none, naming it', () => {
    const gate = sendGate(PROVIDERS, { provider: 'gemini', model: 'gemini-2.5-pro' });
    expect(gate).toMatchObject({ ok: false, reason: 'missing-key', providerId: 'gemini' });
    expect(remedyIsKey(PROVIDERS, { provider: 'gemini', model: 'gemini-2.5-pro' })).toBe(true);
  });

  it('does not care whether the model is one the provider listed', () => {
    // The gate is about credentials, not catalogues. An unknown model is the
    // backend's call, and it says so precisely.
    expect(sendGate(PROVIDERS, { provider: 'anthropic', model: 'claude-retired-1' })).toEqual({ ok: true });
  });

  it('stops an endpoint Dibs refuses, and hands back the backend’s sentence', () => {
    const refused = [
      provider({
        id: 'compatible',
        name: 'OpenAI-compatible',
        requiresKey: false,
        keyStored: false,
        endpointObjection: 'ai.compatibleBaseUrl is empty.',
      }),
    ];
    const gate = sendGate(refused, { provider: 'compatible', model: 'anything' });
    expect(gate).toMatchObject({ ok: false, reason: 'endpoint', message: 'ai.compatibleBaseUrl is empty.' });
    // Not a key problem, so no key field is offered for it.
    expect(remedyIsKey(refused, { provider: 'compatible', model: 'anything' })).toBe(false);
  });

  it('never blocks on a provider it does not know about', () => {
    // An empty or stale catalogue must not be the reason a question goes unasked;
    // the backend decides, and its rejection is shown verbatim.
    expect(sendGate([], { provider: 'anthropic', model: 'claude-opus-5' })).toEqual({ ok: true });
  });
});

/**
 * What a provider's row says about it — the user's report, word for word: "once i have setup a
 * model, say gemini for example, i can't see that i have an api key setup or not".
 */
describe('providerStatus', () => {
  it('says a key is saved, and that one is missing', () => {
    expect(providerStatus(PROVIDERS[1] as AiProviderInfo)).toEqual({ text: 'Key saved', tone: 'ready' });
    expect(providerStatus(PROVIDERS[0] as AiProviderInfo)).toEqual({ text: 'No key', tone: 'missing' });
  });

  it('says a stored key was rejected, in the provider’s own words', () => {
    const rejected = provider({
      id: 'anthropic',
      name: 'Anthropic',
      error: 'anthropic returned 401: authentication_error: invalid x-api-key',
    });
    expect(providerStatus(rejected)).toEqual({
      text: 'Key rejected — anthropic returned 401: authentication_error: invalid x-api-key',
      tone: 'failed',
    });
  });

  it('calls Google’s answer to a bad key what it is, though it comes as a 400', () => {
    // Gemini refuses an invalid key with 400 INVALID_ARGUMENT, not 401 (`gemini.rs`,
    // `a_400_surfaces_googles_own_message`) — and Gemini is the provider the report named.
    const gemini = provider({
      id: 'gemini',
      name: 'Google Gemini',
      error: 'gemini returned 400: API key not valid. Please pass a valid API key.',
    });
    expect(providerStatus(gemini).text).toBe(
      'Key rejected — gemini returned 400: API key not valid. Please pass a valid API key.',
    );
    // A 400 about anything else is not the key's fault.
    const tooLong = provider({ id: 'gemini', name: 'Google Gemini', error: 'gemini returned 400: request too large' });
    expect(providerStatus(tooLong).text).toBe('Key saved, but gemini returned 400: request too large');
  });

  it('does not blame the key for a failure that is not about it', () => {
    // "Key rejected" over a dropped connection would send someone to replace a key that
    // was fine — being wrong about a remedy is worse than offering none (`errorHint`).
    const offline = provider({
      id: 'openai',
      name: 'OpenAI',
      error: 'could not reach openai: connection refused',
    });
    expect(providerStatus(offline)).toEqual({
      text: 'Key saved, but could not reach openai: connection refused',
      tone: 'failed',
    });
  });

  it('reads a local endpoint that takes no key as ready, not as missing one', () => {
    // `configured` and `keyStored` are different facts for exactly this provider: keying
    // the status off `keyStored` alone labelled every local model "No key".
    expect(providerStatus(PROVIDERS[2] as AiProviderInfo)).toEqual({
      text: 'No key needed (local)',
      tone: 'ready',
    });
  });

  it('says why a hosted OpenAI-compatible endpoint has no key without calling it a fault', () => {
    const hosted = provider({ id: 'compatible', name: 'OpenAI-compatible', requiresKey: false, keyStored: false });
    expect(providerStatus(hosted)).toEqual({ text: 'No key saved (optional for this endpoint)', tone: 'ready' });
  });

  it('puts the endpoint objection first, since a key would not fix it', () => {
    const refused = provider({
      id: 'compatible',
      name: 'OpenAI-compatible',
      requiresKey: false,
      keyStored: false,
      endpointObjection: 'plaintext HTTP to a remote host.',
    });
    expect(providerStatus(refused)).toEqual({ text: 'plaintext HTTP to a remote host.', tone: 'failed' });
  });

  /** Bedrock signed in with an AWS profile, as `ai/service.rs` reports it. */
  const viaProfile = (over: Partial<AiProviderInfo> = {}) =>
    provider({
      id: 'bedrock',
      name: 'Amazon Bedrock',
      requiresKey: false,
      keyStored: false,
      configured: true,
      signIn: { via: 'AWS profile primary1', problem: null, waitsForChoice: false },
      ...over,
    });

  it('names the AWS profile Bedrock signs in with, rather than talking about a key', () => {
    // "No key saved (optional for this endpoint)" was the line this row would otherwise get:
    // true, and no help to someone who signed in with `aws configure`.
    expect(providerStatus(viaProfile())).toEqual({ text: 'Using AWS profile primary1', tone: 'ready' });
  });

  it('says a profile Bedrock is not using yet will be used once Bedrock is chosen', () => {
    const waiting = viaProfile({ signIn: { via: 'AWS profile default', problem: null, waitsForChoice: true } });
    expect(providerStatus(waiting)).toEqual({ text: 'Will use AWS profile default once chosen in Settings › Ask', tone: 'ready' });
  });

  it('says what to run when the profile is missing, and passes on why signing in failed', () => {
    const missing = viaProfile({
      configured: false,
      signIn: { via: 'AWS profile primary1', problem: 'There is no AWS profile named primary1 …', waitsForChoice: false },
    });
    expect(providerStatus(missing)).toEqual({ text: 'There is no AWS profile named primary1 …', tone: 'missing' });
    const expired = viaProfile({ error: 'The AWS SSO session for profile primary1 has ended …' });
    expect(providerStatus(expired)).toEqual({ text: 'The AWS SSO session for profile primary1 has ended …', tone: 'failed' });
  });

  it('says a stored Bedrock key whose Region is the profile’s lists its models once Bedrock is chosen', () => {
    // Listed for Ask, nothing under `~/.aws` is read for a Bedrock nobody chose — so a key with no
    // Region typed, whose Region is the profile's, waits for the choice like the profile does.
    const waiting = viaProfile({ keyStored: true, signIn: { via: 'AWS profile primary1', problem: null, waitsForChoice: true } });
    expect(providerStatus(waiting)).toEqual({ text: 'Key saved — models listed once chosen in Settings › Ask', tone: 'ready' });
  });

  it('says a stored Bedrock key is used in place of the profile', () => {
    // The key wins; a user who forgot one was stored should not wonder why the profile they
    // just configured is ignored.
    expect(providerStatus(viaProfile({ keyStored: true }))).toEqual({
      text: 'Key saved — used instead of AWS profile primary1',
      tone: 'ready',
    });
  });

  it('passes on an error from a provider with no key to blame', () => {
    const stopped = provider({
      id: 'compatible',
      name: 'OpenAI-compatible',
      requiresKey: false,
      keyStored: false,
      local: true,
      error: 'could not reach compatible: connection refused',
    });
    expect(providerStatus(stopped)).toEqual({ text: 'could not reach compatible: connection refused', tone: 'failed' });
  });
});

describe('keyAction', () => {
  it('adds a key where one is needed, and replaces one that is stored', () => {
    expect(keyAction(PROVIDERS[0] as AiProviderInfo)).toBe('add');
    expect(keyAction(PROVIDERS[1] as AiProviderInfo)).toBe('replace');
  });

  it('offers no key to a local endpoint, or to one whose URL is the problem', () => {
    expect(keyAction(PROVIDERS[2] as AiProviderInfo)).toBeNull();
    const refused = provider({
      id: 'compatible',
      name: 'OpenAI-compatible',
      requiresKey: false,
      keyStored: false,
      endpointObjection: 'plaintext HTTP to a remote host.',
    });
    expect(keyAction(refused)).toBeNull();
  });

  it('offers Bedrock’s optional key beside its profile', () => {
    const bedrock = provider({ id: 'bedrock', name: 'Amazon Bedrock', requiresKey: false, keyStored: false });
    expect(keyAction(bedrock)).toBe('add');
  });

  it('offers an optional key to a hosted OpenAI-compatible endpoint', () => {
    // Groq and OpenRouter take a key on this provider; a local Ollama does not.
    const hosted = provider({ id: 'compatible', name: 'OpenAI-compatible', requiresKey: false, keyStored: false });
    expect(keyAction(hosted)).toBe('add');
  });
});

describe('catalogueWaitsFor', () => {
  it('is true only for a provider whose sign-in waits to be chosen', () => {
    // Choosing it is when its models are first listed, so choosing it must reload.
    const waiting = provider({
      id: 'bedrock',
      name: 'Amazon Bedrock',
      signIn: { via: 'AWS profile default', problem: null, waitsForChoice: true },
    });
    expect(catalogueWaitsFor([...PROVIDERS, waiting], 'bedrock')).toBe(true);
    expect(catalogueWaitsFor([...PROVIDERS, waiting], 'anthropic')).toBe(false);
    expect(catalogueWaitsFor(PROVIDERS, 'bedrock')).toBe(false);
    expect(catalogueWaitsFor(PROVIDERS, 42)).toBe(false);
  });
});

describe('findModel', () => {
  it('resolves a choice to its provider and model', () => {
    const found = findModel(PROVIDERS, { provider: 'compatible', model: 'llama3.3:70b' });
    expect(found?.provider.name).toBe('OpenAI-compatible');
    expect(found?.model.local).toBe(true);
  });

  it('returns null for a choice that is not offered', () => {
    expect(findModel(PROVIDERS, { provider: 'compatible', model: 'gone' })).toBeNull();
    expect(findModel(PROVIDERS, null)).toBeNull();
  });
});

describe('modelRows / filterModelRows', () => {
  it('flattens every provider’s models into rows, in catalogue order', () => {
    expect(modelRows(PROVIDERS).map((r) => r.model.id)).toEqual([
      'claude-opus-5',
      'claude-sonnet-5',
      'claude-haiku-4-5-20251001',
      'llama3.3:70b',
    ]);
  });

  it('filters on provider name, model label and model id', () => {
    const rows = modelRows(PROVIDERS);
    expect(filterModelRows(rows, 'haiku').map((r) => r.model.id)).toEqual(['claude-haiku-4-5-20251001']);
    expect(filterModelRows(rows, 'compatible').map((r) => r.model.id)).toEqual(['llama3.3:70b']);
    expect(filterModelRows(rows, '70b').map((r) => r.model.id)).toEqual(['llama3.3:70b']);
  });

  it('finds on-device models by typing "local"', () => {
    expect(filterModelRows(modelRows(PROVIDERS), 'local').map((r) => r.model.id)).toEqual(['llama3.3:70b']);
  });
});

/** An entry as a short string, so a whole picker reads as one assertion. */
function shape(entry: PickerEntry): string {
  return entry.kind === 'provider' ? `# ${entry.provider.id}` : entry.row.model.id;
}

describe('pickerEntries', () => {
  it('gives every provider a header, with its models under it', () => {
    // A provider with nothing to list still gets its header: it is the one place in ⌘M where
    // "this one has no key" can be read and fixed. `groupStart` was computed for this and
    // never drawn, and the keyless provider was a line above the list instead.
    expect(pickerEntries(PROVIDERS, '').map(shape)).toEqual([
      '# gemini',
      '# anthropic',
      'claude-opus-5',
      'claude-sonnet-5',
      'claude-haiku-4-5-20251001',
      '# compatible',
      'llama3.3:70b',
    ]);
  });

  it('carries each header’s status and the key verb it offers', () => {
    const headers = pickerEntries(PROVIDERS, '').filter((e) => e.kind === 'provider');
    expect(headers.map((e) => [e.provider.id, e.status.text, e.keyAction])).toEqual([
      ['gemini', 'No key', 'add'],
      ['anthropic', 'Key saved', 'replace'],
      ['compatible', 'No key needed (local)', null],
    ]);
  });

  it('keeps only the headers of providers with a match, so none is left attached to nothing', () => {
    expect(pickerEntries(PROVIDERS, 'haiku').map(shape)).toEqual(['# anthropic', 'claude-haiku-4-5-20251001']);
    expect(pickerEntries(PROVIDERS, 'llama').map(shape)).toEqual(['# compatible', 'llama3.3:70b']);
  });

  it('finds a provider with nothing to list by its name', () => {
    // Typing "gem" to fix Gemini must reach the header that offers the key.
    expect(pickerEntries(PROVIDERS, 'gem').map(shape)).toEqual(['# gemini']);
  });

  it('is empty when nothing matches', () => {
    expect(pickerEntries(PROVIDERS, 'bluetooth')).toEqual([]);
  });
});

describe('isAtBottom', () => {
  it('is true at the bottom and within the slack', () => {
    expect(isAtBottom({ scrollTop: 900, scrollHeight: 1_000, clientHeight: 100 })).toBe(true);
    expect(isAtBottom({ scrollTop: 880, scrollHeight: 1_000, clientHeight: 100 })).toBe(true);
  });

  it('is false once the user has genuinely scrolled up', () => {
    expect(isAtBottom({ scrollTop: 400, scrollHeight: 1_000, clientHeight: 100 })).toBe(false);
  });

  it('is true for content shorter than the viewport', () => {
    expect(isAtBottom({ scrollTop: 0, scrollHeight: 50, clientHeight: 300 })).toBe(true);
  });

  it('tolerates the sub-pixel remainder a fully scrolled element reports', () => {
    // Zero slack here would read this as "scrolled up" and stop following.
    expect(isAtBottom({ scrollTop: 899.6, scrollHeight: 1_000, clientHeight: 100 })).toBe(true);
  });
});

describe('a saved local or on-device provider is never swapped for one that sends off the Mac', () => {
  /**
   * The owner's rule for 0.3.0, in their words: "Adding a key never moves questions off the Mac
   * unless the user picks that provider." `resolveChoice` falls back from a saved provider with
   * no models to the first one with a key, which is right for a hosted provider whose key went
   * and wrong for this one: someone who chose Apple's on-device model, or Ollama, chose *not* to
   * send their questions to a company — and the day the model is downloading or the server is
   * stopped, the next ↵ went to Anthropic because a key happened to be in the Keychain.
   */
  const APPLE_DOWNLOADING = provider({
    id: 'apple',
    name: 'Apple on-device',
    requiresKey: false,
    keyStored: false,
    local: true,
    configured: false,
    endpointObjection: 'Apple’s model is still downloading.',
    models: [],
  });
  const APPLE_READY = provider({
    id: 'apple',
    name: 'Apple on-device',
    requiresKey: false,
    keyStored: false,
    local: true,
    models: [{ id: 'apple-on-device', label: 'Apple on-device model', local: true }],
  });
  const OLLAMA_STOPPED = provider({
    id: 'compatible',
    name: 'OpenAI-compatible',
    requiresKey: false,
    keyStored: false,
    local: true,
    error: 'connection refused',
    models: [],
  });
  const anthropic = PROVIDERS.find((p) => p.id === 'anthropic')!;

  it('resolves a saved on-device provider with no model to nothing, not to the provider with a key', () => {
    expect(resolveChoice([APPLE_DOWNLOADING, anthropic], { [ASK_SETTINGS.provider]: 'apple' })).toBeNull();
  });

  it('resolves a saved local server that is not answering to nothing, too', () => {
    expect(resolveChoice([OLLAMA_STOPPED, anthropic], { [ASK_SETTINGS.provider]: 'compatible' })).toBeNull();
  });

  it('holds to Apple even when a binary does not list it at all', () => {
    // An older Rust, or a catalogue read that failed for it alone: "apple" is on-device by name.
    expect(resolveChoice([anthropic], { [ASK_SETTINGS.provider]: 'apple' })).toBeNull();
  });

  it('uses the on-device model once it is there', () => {
    expect(resolveChoice([APPLE_READY, anthropic], { [ASK_SETTINGS.provider]: 'apple' })).toEqual({
      provider: 'apple',
      model: 'apple-on-device',
    });
  });

  it('still falls back for a saved hosted provider, which already sent off the Mac', () => {
    // The rule is about not *starting* to send elsewhere; a user who chose Gemini chose a cloud.
    expect(
      resolveChoice([provider({ id: 'gemini', name: 'Google Gemini', keyStored: false }), anthropic], {
        [ASK_SETTINGS.provider]: 'gemini',
      }),
    ).toEqual({ provider: 'anthropic', model: 'claude-sonnet-5' });
  });

  it('says why nothing will answer, in the provider’s own words, and that a key would not change it', () => {
    const need = setupNeed([APPLE_DOWNLOADING, anthropic], { [ASK_SETTINGS.provider]: 'apple' }, null);
    expect(need).toEqual({
      kind: 'held',
      providerId: 'apple',
      providerName: 'Apple on-device',
      reason: 'Apple’s model is still downloading.',
    });
    const stopped = setupNeed([OLLAMA_STOPPED, anthropic], { [ASK_SETTINGS.provider]: 'compatible' }, null);
    expect(stopped).toMatchObject({ kind: 'held', reason: 'connection refused' });
  });
});

describe('a saved provider that cannot answer: one on this Mac answers before any cloud', () => {
  /**
   * The review's blocker. The fallback walked the catalogue in `ProviderId` order, where Apple is
   * last, and took the first provider with a key — so a user who never chose a provider (the
   * shipped `anthropic`, with no key), whose questions Apple's model had been answering, was moved
   * to OpenAI the moment they added an OpenAI key. "Adding a key never moves questions off the Mac
   * unless the user picks that provider": while something on this Mac can answer, nothing hosted is
   * chosen for them.
   */
  const ANTHROPIC_NO_KEY = provider({ id: 'anthropic', name: 'Anthropic', keyStored: false, models: [] });
  const OPENAI_KEYED = provider({ id: 'openai', name: 'OpenAI', models: models('gpt-5', 'gpt-5-mini') });
  const APPLE = provider({
    id: 'apple',
    name: 'Apple on-device',
    requiresKey: false,
    keyStored: false,
    local: true,
    models: [{ id: 'apple-on-device', label: 'Apple on-device model', local: true }],
  });
  const OLLAMA = provider({
    id: 'compatible',
    name: 'OpenAI-compatible',
    requiresKey: false,
    keyStored: false,
    local: true,
    models: [{ id: 'llama3.3:70b', label: 'Llama 3.3 70B', local: true }],
  });

  it('keeps a cloud the user set up with a key, the saved provider being the keyless default (#5, I2)', () => {
    // The bug hunt's #5: an OpenAI-only user of 0.2.1 — the shipped `anthropic` saved, never keyed,
    // OpenAI answering through this very fallback — was moved onto Apple's model by it. The case
    // the earlier rule was for, a user whose questions Apple's model answered, now has `apple`
    // saved: Rust writes it when it turns Ask on or chooses Apple (`ai::on_device`), and leaves the
    // provider alone when a key is stored. So a key here is a provider in use, and it is kept.
    const catalogue = [ANTHROPIC_NO_KEY, OPENAI_KEYED, APPLE];
    expect(resolveChoice(catalogue, { [ASK_SETTINGS.provider]: 'anthropic' })).toEqual({ provider: 'openai', model: 'gpt-5' });
    expect(resolveChoice([OPENAI_KEYED, APPLE], {})).toEqual({ provider: 'openai', model: 'gpt-5' });
  });

  it('answers on the Mac, with nothing set up elsewhere, before a cloud nobody chose', () => {
    // Its control: no provider with a key, and Apple's model can answer.
    const unkeyed = provider({ id: 'openai', name: 'OpenAI', keyStored: false, configured: false, models: models('gpt-5') });
    expect(resolveChoice([ANTHROPIC_NO_KEY, unkeyed, APPLE], { [ASK_SETTINGS.provider]: 'anthropic' })).toEqual({
      provider: 'apple',
      model: 'apple-on-device',
    });
  });

  it('keeps a local server set up before a cloud with a key, and both before Apple’s model', () => {
    expect(resolveChoice([ANTHROPIC_NO_KEY, OPENAI_KEYED, OLLAMA, APPLE], { [ASK_SETTINGS.provider]: 'anthropic' })).toEqual({
      provider: 'compatible',
      model: 'llama3.3:70b',
    });
  });

  it('counts a local server as on this Mac too', () => {
    expect(resolveChoice([ANTHROPIC_NO_KEY, OPENAI_KEYED, OLLAMA], { [ASK_SETTINGS.provider]: 'anthropic' })).toEqual({
      provider: 'compatible',
      model: 'llama3.3:70b',
    });
  });

  it('still uses a cloud with a key when nothing on this Mac can answer', () => {
    const downloading = { ...APPLE, configured: false, models: [], endpointObjection: 'Apple’s model is still downloading.' };
    expect(resolveChoice([ANTHROPIC_NO_KEY, OPENAI_KEYED, downloading], { [ASK_SETTINGS.provider]: 'anthropic' })).toEqual({
      provider: 'openai',
      model: 'gpt-5',
    });
  });

  it('never overrides a cloud the user chose and can still use', () => {
    const anthropic = PROVIDERS.find((p) => p.id === 'anthropic')!;
    expect(resolveChoice([anthropic, APPLE], { [ASK_SETTINGS.provider]: 'anthropic' })).toEqual({
      provider: 'anthropic',
      model: 'claude-sonnet-5',
    });
  });
});

describe('resumedRoute: a conversation reopened from the history keeps its own provider', () => {
  const GEMINI = provider({ id: 'gemini', name: 'Google Gemini', models: models('gemini-2.5-pro', 'gemini-flash-latest') });
  const ANTHROPIC = provider({ id: 'anthropic', name: 'Anthropic', models: models('claude-sonnet-5') });
  const LOCAL = provider({ id: 'compatible', name: 'Ollama', requiresKey: false, keyStored: false, local: true, models: models('llama3.3:70b') });
  const NOW = { provider: 'anthropic', model: 'claude-sonnet-5' };
  const had = (provider: string, model: string, onTheMac = false) => ({ conversationId: 'c', choice: { provider, model }, onTheMac });

  it('goes to the provider and model it was had with, whatever is chosen now', () => {
    expect(resumedRoute([ANTHROPIC, GEMINI], had('gemini', 'gemini-2.5-pro'), NOW)).toEqual({
      kind: 'go',
      choice: { provider: 'gemini', model: 'gemini-2.5-pro' },
    });
    // A model no longer listed: the same provider's recommended one, nothing asked.
    expect(resumedRoute([GEMINI], had('gemini', 'gemini-1.0-pro'), NOW)).toEqual({
      kind: 'go',
      choice: { provider: 'gemini', model: 'gemini-flash-latest' },
    });
  });

  it('asks before the current choice stands in for a provider that cannot answer', () => {
    const route = resumedRoute([ANTHROPIC, { ...GEMINI, keyStored: false, configured: false, models: [] }], had('gemini', 'gemini-2.5-pro'), NOW);
    expect(route).toMatchObject({ kind: 'ask', choice: NOW });
    expect(route.kind === 'ask' && route.why).toContain('This conversation was with Google Gemini, which can’t answer now.');
    expect(resumedRoute([], had('gemini', 'x'), null)).toMatchObject({ kind: 'none' });
  });

  it('never takes a conversation that stayed on this Mac off it without asking', () => {
    // Apple's model gone, and a cloud is the choice now.
    const off = resumedRoute([ANTHROPIC], had('apple', 'apple-on-device', true), NOW);
    expect(off).toMatchObject({ kind: 'ask', choice: NOW });
    expect(off.kind === 'ask' && off.why).toContain('off this Mac');
    // The local server picked away from, for a cloud.
    expect(resumedRoute([ANTHROPIC, LOCAL], had('anthropic', 'claude-sonnet-5', true), NOW)).toMatchObject({ kind: 'ask' });
    // Its own local server, still answering: nothing to ask.
    expect(resumedRoute([ANTHROPIC, LOCAL], had('compatible', 'llama3.3:70b', true), NOW)).toEqual({
      kind: 'go',
      choice: { provider: 'compatible', model: 'llama3.3:70b' },
    });
  });
});
