/**
 * Fix round 3, ruling 6: `npm run dev:web`'s Ask backend refuses what Rust's `ask_send` refuses —
 * a question that hands over a hidden clip, or one Ask never reads — so the harness cannot send
 * what the app will not (AGENTS.md §1.5).
 *
 * And `npm run dev:web`'s Ask backend, where ⌘Y reads its threads (`ASK_DEV_COMMANDS`), holds them
 * apart from the shared mock that hides a clip. A hide there left every dev thread that used the
 * clip untouched and its toast silent about Ask (REREVIEW N5) — the harness split STATUS.md entry
 * 16 records as how the original bug hid.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Clip } from '@dibs/api';
import { devInvoke } from './devBackend';
import { CLIP_LINK } from './links';
import { HIDDEN_ANSWER, __resetMock, __setClipMeta, __setClipSource, mockInvoke, resendable } from '../../ipc/mock';

beforeEach(() => {
  __resetMock();
});

const handing = (id: string) => `what is this?\n\nContext from Notes (${CLIP_LINK}${id}):\n"""\nits text\n"""`;

it("dev:web's ask_send refuses a handed clip Rust would refuse", async () => {
  const clips = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 50 });
  const texts = clips.filter((clip) => clip.kind === 'text' && (clip.meta as Record<string, unknown>).secret !== true);
  const [manager, marked, hidden, ordinary] = [texts[0]!, texts[1]!, texts[2]!, texts[3]!];
  __setClipSource(manager.id, { bundleId: 'com.apple.Passwords', appName: 'Passwords' });
  __setClipMeta(marked.id, { ...(marked.meta as Record<string, unknown>), markedConcealed: true });
  __setClipMeta(hidden.id, { ...(hidden.meta as Record<string, unknown>), secret: true });
  const send = (id: string) => devInvoke('ask_send', { conversationId: `c-${id}`, messages: [{ role: 'user', content: handing(id) }] });

  for (const clip of [manager, marked]) {
    await expect(send(clip.id)).rejects.toThrow('never sent to an AI provider');
  }
  await expect(send(hidden.id)).rejects.toThrow('Hidden clips are never sent to an AI provider.');
  // The control: an ordinary clip is not refused for what it is (the harness may still want a key).
  await send(ordinary.id).then(
    () => undefined,
    (e: unknown) => expect(String(e)).not.toMatch(/never sent to an AI provider/),
  );
});

afterEach(() => {
  vi.useRealTimers();
  __resetMock();
});

/** A question @-attaching clip `id` under a label long enough to reach a title cut at sixty. */
function attaching(id: string): string {
  const secret = 'AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI';
  return `what is this?\n\nAttached clip “${secret}” (${CLIP_LINK}${id}):\n"""\n${secret}\n"""`;
}

async function firstClip(): Promise<string> {
  const [clip] = await mockInvoke<{ id: string }[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1 });
  return clip!.id;
}

describe('the dev backend and a hidden clip', () => {
  it('counts the dev threads that used a clip, and a hide takes the clip out of them', async () => {
    const id = await firstClip();
    await devInvoke('set_ai_key', { provider: 'anthropic', key: 'DIBS-FIXTURE-not-a-real-key' });
    const content = `what is this?\n\nAttached clip “k” (${CLIP_LINK}${id}):\n"""\nTOPSECRETDEV\n"""`;
    await devInvoke('ask_send', { conversationId: 'conv-dev-hide', provider: 'anthropic', model: 'm', messages: [{ role: 'user', content }] });
    // Its answer streams on timers; stopped, so nothing lands after the test.
    await devInvoke('ask_cancel', { conversationId: 'conv-dev-hide' });

    expect(await devInvoke<number>('conversations_citing_clip', { clipId: id })).toBe(1);
    expect(await devInvoke<unknown[]>('list_conversations', { query: 'TOPSECRETDEV', limit: 50 })).toHaveLength(1);

    await mockInvoke('set_clip_secret', { clipId: id, secret: true });

    expect(await devInvoke<unknown[]>('list_conversations', { query: 'TOPSECRETDEV', limit: 50 })).toEqual([]);
    expect(await devInvoke<number>('conversations_citing_clip', { clipId: id })).toBe(0);
  });

  it('leaves no trace of the clip in a dev thread’s title either, which Rust keeps empty', async () => {
    // REREVIEW2 N5/N10: the dev thread was titled with its question's first sixty characters, so a
    // long chip label stayed in ⌘Y's row and its search after the hide. Rust's kept threads have an
    // empty title; the row draws its (redacted) opening instead.
    const id = await firstClip();
    await devInvoke('set_ai_key', { provider: 'anthropic', key: 'DIBS-FIXTURE-not-a-real-key' });
    await devInvoke('ask_send', { conversationId: 'conv-dev-title', provider: 'anthropic', model: 'm', messages: [{ role: 'user', content: attaching(id) }] });
    await devInvoke('ask_cancel', { conversationId: 'conv-dev-title' });
    expect(await devInvoke<unknown[]>('list_conversations', { query: 'wJalr', limit: 50 })).toHaveLength(1);

    await mockInvoke('set_clip_secret', { clipId: id, secret: true });

    expect(await devInvoke<unknown[]>('list_conversations', { query: 'wJalr', limit: 50 })).toEqual([]);
  });

  it('keeps an answer that streams across the hide of a clip it was sent without it, as keep_turn does', async () => {
    vi.useFakeTimers();
    const settle = async <T,>(pending: Promise<T>): Promise<T> => {
      await vi.advanceTimersByTimeAsync(50);
      return pending;
    };
    const id = await settle(firstClip());
    await settle(devInvoke('set_ai_key', { provider: 'anthropic', key: 'DIBS-FIXTURE-not-a-real-key' }));
    await settle(
      devInvoke('ask_send', { conversationId: 'conv-dev-stream', provider: 'anthropic', model: 'm', messages: [{ role: 'user', content: attaching(id) }] }),
    );

    await settle(mockInvoke('set_clip_secret', { clipId: id, secret: true }));
    await vi.runAllTimersAsync();

    const loaded = await settle(devInvoke<{ messages: { role: string; content: string }[] }>('get_conversation', { id: 'conv-dev-stream' }));
    expect(loaded.messages.map((m) => m.role)).toEqual(['user', 'assistant']);
    for (const message of loaded.messages) expect(message.content).toMatch(/no longer keeps its text/);
  });
});

describe('a follow-up from an open panel after a hide (the 0.5.0 bug hunt’s release blocker)', () => {
  // The panel resends its thread from memory, and a hide scrubs only the kept archive: both doubles
  // send what Rust's `resendable` sends — the archive's sentences in place of what the hide took out.
  const held = (id: string) => [
    { role: 'user' as const, content: attaching(id) },
    { role: 'assistant' as const, content: `It is an AWS key: [this clip](${CLIP_LINK}${id}).` },
    { role: 'user' as const, content: 'write it as an export line' },
    { role: 'assistant' as const, content: 'export AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI' },
    { role: 'user' as const, content: 'and once more?' },
  ];

  it('resends the thread as the archive now holds it, and nothing else changes', async () => {
    const id = await firstClip();
    // The control: nothing hidden, so the thread goes as the panel holds it.
    expect(resendable(held(id))).toEqual(held(id));

    await mockInvoke('set_clip_secret', { clipId: id, secret: true });

    const sent = resendable(held(id)).map((m) => m.content);
    expect(sent).toEqual([expect.stringMatching(/^This question used a clip you have since hidden/), HIDDEN_ANSWER, 'write it as an export line', HIDDEN_ANSWER, 'and once more?']);
    expect(sent.join('\n')).not.toMatch(/wJalr/);
    expect(sent.join('\n')).not.toContain(CLIP_LINK);
  });

  it('refuses a question whose own @-chip was hidden after it was attached, in both doubles', async () => {
    const id = await firstClip();
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    await mockInvoke('set_clip_secret', { clipId: id, secret: true });
    const asking = { conversationId: 'conv-chip-hidden', provider: 'anthropic', model: 'm', messages: [{ role: 'user', content: attaching(id) }] };
    await expect(devInvoke('ask_send', asking)).rejects.toThrow('Hidden clips are never sent to an AI provider.');
    await expect(mockInvoke('ask_send', asking)).rejects.toThrow('Hidden clips are never sent to an AI provider.');
  });

  it('keeps the answer to such a follow-up, which was never sent the clip (REREVIEW2 N9)', async () => {
    vi.useFakeTimers();
    const settle = async <T,>(pending: Promise<T>): Promise<T> => {
      await vi.advanceTimersByTimeAsync(50);
      return pending;
    };
    const id = await settle(firstClip());
    await settle(devInvoke('set_ai_key', { provider: 'anthropic', key: 'DIBS-FIXTURE-not-a-real-key' }));
    await settle(mockInvoke('set_clip_secret', { clipId: id, secret: true }));

    await settle(devInvoke('ask_send', { conversationId: 'conv-dev-open', provider: 'anthropic', model: 'm', messages: held(id) }));
    await vi.runAllTimersAsync();

    const loaded = await settle(devInvoke<{ messages: { role: string; content: string }[] }>('get_conversation', { id: 'conv-dev-open' }));
    expect(loaded.messages.map((m) => m.content)).toEqual(['and once more?', expect.not.stringMatching(/no longer keeps its text/)]);
  });
});

describe('Keep conversation history off (the bug hunt, F6-4)', () => {
  // Rust keeps nothing new while the switch is off (`ai::keep_history`, in `ask_send` and `ask_verb`);
  // both doubles kept every turn, so a test of the off state passed by construction.
  it('keeps no turn in either double while the switch is off, and keeps one once it is on again', async () => {
    const asking = (conversationId: string) => ({ conversationId, provider: 'anthropic', model: 'm', messages: [{ role: 'user', content: 'what is 2+2?' }] });
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    await mockInvoke('set_ai_key', { provider: 'anthropic', key: 'DIBS-FIXTURE-not-a-real-key' });
    await devInvoke('set_ai_key', { provider: 'anthropic', key: 'DIBS-FIXTURE-not-a-real-key' });
    await mockInvoke('set_setting', { key: 'ai.keepConversationHistory', value: false });

    await mockInvoke('ask_send', asking('conv-mock-unkept'));
    await mockInvoke('ask_cancel', { conversationId: 'conv-mock-unkept' });
    expect(await mockInvoke('get_conversation', { id: 'conv-mock-unkept' })).toBeNull();
    await devInvoke('ask_send', asking('conv-dev-unkept'));
    await devInvoke('ask_cancel', { conversationId: 'conv-dev-unkept' });
    expect(await devInvoke('get_conversation', { id: 'conv-dev-unkept' })).toBeNull();
    const listed = await devInvoke<{ id: string }[]>('list_conversations', { query: '', limit: 500 });
    expect(listed.map((c) => c.id)).not.toContain('conv-dev-unkept');

    // The control: on again, the next turn is kept.
    await mockInvoke('set_setting', { key: 'ai.keepConversationHistory', value: true });
    await mockInvoke('ask_send', asking('conv-mock-kept'));
    await mockInvoke('ask_cancel', { conversationId: 'conv-mock-kept' });
    expect(await mockInvoke('get_conversation', { id: 'conv-mock-kept' })).not.toBeNull();
    await devInvoke('ask_send', asking('conv-dev-kept'));
    await devInvoke('ask_cancel', { conversationId: 'conv-dev-kept' });
    expect(await devInvoke('get_conversation', { id: 'conv-dev-kept' })).not.toBeNull();
  });
});

// Last in the file: the dev backend lays its fixture archive out once, and an erase empties it for
// good, as it does in `npm run dev:web`.
describe('Erase everything (the owner’s decision, 2026-11-05)', () => {
  it('erases the dev backend’s threads with the shared mock’s, and stops the one streaming', async () => {
    // ⌘Y in `npm run dev:web` reads this backend's threads, apart from the mock's that its erase empties.
    await devInvoke('set_ai_key', { provider: 'anthropic', key: 'DIBS-FIXTURE-not-a-real-key' });
    await devInvoke('ask_send', { conversationId: 'conv-dev-erased', provider: 'anthropic', model: 'm', messages: [{ role: 'user', content: 'a long answer !slow' }] });
    expect((await devInvoke<unknown[]>('list_conversations', { query: '', limit: 500 })).length).toBeGreaterThan(1);
    const ended: string[] = [];
    const { onDibsEvent } = await import('../../ipc/events');
    const off = await onDibsEvent('ai:done', (payload) => ended.push(payload.conversationId));

    await mockInvoke('erase_history', {});

    off();
    expect(ended).toContain('conv-dev-erased');
    expect(await devInvoke<unknown[]>('list_conversations', { query: '', limit: 500 })).toEqual([]);
    expect(await devInvoke('get_conversation', { id: 'conv-dev-erased' })).toBeNull();
  });
});
