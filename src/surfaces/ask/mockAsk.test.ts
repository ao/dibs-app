/**
 * The `dev:web` harness (`src/ipc/mock.ts`) answers the 0.3.0 Ask commands as Rust does — and,
 * above all, refuses what Rust refuses (AGENTS.md §1.5's corollary): a double that rewrote a hidden
 * clip would let tier 1 pass against the one verb the product refuses.
 */
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { onDibsEvent } from '../../ipc/events';
import { __resetMock, __setAskSelection, __setOnDeviceState, mockCalls, mockInvoke } from '../../ipc/mock';
import type { AskVerbResult, OnDeviceStatus } from './types';

beforeEach(() => {
  __resetMock();
});

afterEach(() => {
  __resetMock();
});

/** The first clip the harness serves, and a hidden one made from the second. */
async function clips(): Promise<{ plain: string; hidden: string }> {
  const list = await mockInvoke<{ id: string }[]>('list_clips', { query: '', mode: 'fuzzy', sort: 'firstCopiedAt', limit: 2 });
  const [plain, other] = list;
  await mockInvoke('set_clip_secret', { clipId: other!.id, secret: true });
  return { plain: plain!.id, hidden: other!.id };
}

describe('ask_on_device_status', () => {
  it('answers with Ask off, in the contract’s words, and never refuses', async () => {
    const status = await mockInvoke<OnDeviceStatus>('ask_on_device_status', { takeNotice: false });
    expect(status).toMatchObject({
      state: 'appleIntelligenceOff',
      title: 'Apple Intelligence is off',
      canOpenSettings: true,
      askOn: false,
      notice: null,
    });
  });

  it('turns Ask on, with Apple chosen, when the model becomes available — and the notice goes once', async () => {
    const heard: unknown[] = [];
    const off = await onDibsEvent('ai:on-device-changed', (payload) => heard.push(payload));
    try {
      __setOnDeviceState('available');
    } finally {
      off();
    }
    expect(heard).toEqual([expect.objectContaining({ state: 'available', askOn: true, appleChosen: true, notice: null })]);
    const settings = await mockInvoke<Record<string, unknown>>('get_settings', {});
    expect(settings).toMatchObject({ 'ai.enabled': true, 'ai.defaultProvider': 'apple' });

    // Reading the state does not spend the notice; asking for it does, once.
    expect((await mockInvoke<OnDeviceStatus>('ask_on_device_status', { takeNotice: false })).notice).toBeNull();
    const first = await mockInvoke<OnDeviceStatus>('ask_on_device_status', { takeNotice: true });
    expect(first.notice).toBe(
      "Ask is on now, answered on this Mac by Apple's on-device model. Nothing you ask leaves this Mac. Settings › Ask turns it off.",
    );
    expect(first.title).toBe('Ask is on, answered on this Mac');
    expect((await mockInvoke<OnDeviceStatus>('ask_on_device_status', { takeNotice: true })).notice).toBeNull();
  });

  it('leaves a user who chose another provider as they are, and never touches the model', async () => {
    // Rust turns Ask on by itself only where Apple will answer — no provider ever chosen, or Apple
    // — and leaves `ai.defaultModel` alone. A hosted provider switched on under "nothing leaves
    // this Mac" was the review's finding; a double that did it would make that look right.
    await mockInvoke('set_setting', { key: 'ai.defaultProvider', value: 'openai' });
    await mockInvoke('set_setting', { key: 'ai.defaultModel', value: 'gpt-5' });
    __setOnDeviceState('available');
    const settings = await mockInvoke<Record<string, unknown>>('get_settings', {});
    expect(settings).toMatchObject({ 'ai.enabled': false, 'ai.defaultProvider': 'openai', 'ai.defaultModel': 'gpt-5' });
    expect((await mockInvoke<OnDeviceStatus>('ask_on_device_status', { takeNotice: true })).notice).toBeNull();
  });

  it('gives Apple, once it is ready, to a user who turned Ask on early with no provider chosen', async () => {
    // Otherwise the first key they added would have moved their questions off the Mac.
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    __setOnDeviceState('available');
    const settings = await mockInvoke<Record<string, unknown>>('get_settings', {});
    expect(settings).toMatchObject({ 'ai.enabled': true, 'ai.defaultProvider': 'apple' });
    expect((await mockInvoke<OnDeviceStatus>('ask_on_device_status', { takeNotice: true })).notice).not.toBeNull();
  });

  it('never turns Ask back on over a user who switched it off', async () => {
    await mockInvoke('set_setting', { key: 'ai.enabled', value: false });
    __setOnDeviceState('available');
    const settings = await mockInvoke<Record<string, unknown>>('get_settings', {});
    expect(settings['ai.enabled']).toBe(false);
    expect((await mockInvoke<OnDeviceStatus>('ask_on_device_status', { takeNotice: true })).notice).toBeNull();
  });

  it('lists Apple as a provider that answers only while the model can', async () => {
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    type Row = { id: string; configured: boolean; local: boolean; requiresKey: boolean; endpointObjection: string | null; models: unknown[] };
    const before = (await mockInvoke<Row[]>('list_ai_providers', {})).find((p) => p.id === 'apple')!;
    expect(before).toMatchObject({ configured: false, local: true, requiresKey: false, models: [] });
    expect(before.endpointObjection).toBe('Apple Intelligence is off.');

    __setOnDeviceState('available');
    const after = (await mockInvoke<Row[]>('list_ai_providers', {})).find((p) => p.id === 'apple')!;
    expect(after).toMatchObject({ configured: true, endpointObjection: null });
    expect(after.models).toHaveLength(1);
  });
});

describe('ask_selection', () => {
  it('offers nothing with Ask off, and what was selected with it on', async () => {
    __setAskSelection({ text: 'a paragraph', appName: 'Safari' });
    expect(await mockInvoke('ask_selection', { fresh: true })).toBeNull();
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    expect(await mockInvoke('ask_selection', { fresh: true })).toEqual({
      text: 'a paragraph',
      chars: 11,
      truncated: false,
      appName: 'Safari',
      bundleId: null,
    });
  });

  it('holds Rust’s 32 KiB cap, so the double cannot offer what the gate refuses', async () => {
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    __setAskSelection({ text: 'x'.repeat(40_000) });
    const answered = await mockInvoke<{ chars: number; truncated: boolean }>('ask_selection', {});
    expect(answered).toMatchObject({ chars: 32 * 1024, truncated: true });
  });
});

describe('ask_verb', () => {
  it('refuses a hidden clip in Rust’s words, before anything streams', async () => {
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    const { hidden } = await clips();
    await expect(
      mockInvoke('ask_verb', { conversationId: 'c', turnId: 't', verb: 'rewrite', source: { kind: 'clip', id: hidden } }),
    ).rejects.toThrow('Hidden clips are never sent to an AI provider.');
  });

  it('refuses a verb that names no model when ai.defaultModel is empty, as Rust’s resolve does', async () => {
    // The field always sends the model its saved choice resolved to; a double that picked the
    // provider's first model here would accept a call the binary refuses.
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    const { plain } = await clips();
    await expect(
      mockInvoke('ask_verb', { conversationId: 'c', turnId: 't', verb: 'rewrite', source: { kind: 'clip', id: plain } }),
    ).rejects.toThrow(/no model chosen/);
  });

  it('refuses a rewrite with Ask off, and lets a translation go on this Mac', async () => {
    const { plain } = await clips();
    await expect(
      mockInvoke('ask_verb', { conversationId: 'c', turnId: 't', verb: 'summarise', source: { kind: 'clip', id: plain } }),
    ).rejects.toThrow(/ai\.enabled/);
    const result = await mockInvoke<AskVerbResult>('ask_verb', {
      conversationId: 'c2',
      turnId: 't2',
      verb: 'translate',
      source: { kind: 'text', text: 'hello' },
    });
    expect(result).toMatchObject({ started: true, onDevice: true, title: 'Translation into French' });
  });

  it('streams under the turn it was given, and that finished turn is one paste_text accepts', async () => {
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    const { plain } = await clips();
    const done = new Promise<void>((resolve) => {
      void onDibsEvent('ai:done', (payload) => {
        if (payload.turnId === 'turn-v') resolve();
      });
    });
    const result = await mockInvoke<AskVerbResult>('ask_verb', {
      conversationId: 'conv-v',
      turnId: 'turn-v',
      verb: 'summarise',
      source: { kind: 'clip', id: plain },
      provider: 'anthropic',
      model: 'claude-opus-5',
    });
    expect(result).toMatchObject({ started: true, title: 'Summary', via: 'Opus 5 · Anthropic', onDevice: false });
    await done;
    await expect(mockInvoke('paste_text', { text: 'The gist', turnId: 'turn-v' })).resolves.toBeUndefined();
    expect(mockCalls('ask_send')).toEqual([]);
  });
});
