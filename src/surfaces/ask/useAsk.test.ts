/**
 * The stall watchdog: a streaming turn that hears nothing at all for `STALLED_AFTER_MS` ends,
 * says why, and is stopped at Rust.
 *
 * Rust ends a provider that goes quiet for 60 s itself (`READ_TIMEOUT`, `ai/transport.rs`), so
 * this only ever catches a lost end — and without it such a turn said "Thinking…" for good and
 * refused every follow-up.
 */
import { act, renderHook } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { emitMock } from '../../ipc/events';
import { askCancel, askSend, askVerb } from './askIpc';
import { STALLED_AFTER_MS, STALLED_MESSAGE, composeMessages, useAsk } from './useAsk';
import { HIDDEN_ANSWER, HIDDEN_QUESTION } from './redact';
import type { Clip } from '@dibs/api';
import type { AskVerbResult } from './types';
import { VERB_SUMMARY } from './testing';

vi.mock('./askIpc', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./askIpc')>()),
  askSend: vi.fn(async () => {}),
  askCancel: vi.fn(async () => true),
  // The fixture `wireShapes.test.ts` holds to Rust's shape.
  askVerb: vi.fn(async (): Promise<AskVerbResult> => (await import('./testing')).VERB_SUMMARY),
}));

beforeEach(() => {
  vi.useFakeTimers();
  vi.mocked(askSend).mockClear();
  vi.mocked(askCancel).mockClear();
  vi.mocked(askVerb).mockClear();
});

afterEach(() => {
  vi.useRealTimers();
});

async function streaming() {
  const hook = renderHook(() => useAsk());
  // Let the `ai:*` subscriptions land before anything is emitted at them.
  await act(async () => {});
  await act(async () => {
    await hook.result.current.send('a question', { provider: 'anthropic', model: 'm', context: null });
  });
  const sent = vi.mocked(askSend).mock.calls.at(-1)![0];
  return { hook, conversationId: sent.conversationId, turnId: sent.turnId };
}

it('gives up on a turn that hears nothing for three minutes, says so, and stops it at Rust', async () => {
  const { hook } = await streaming();
  expect(hook.result.current.phase).toBe('streaming');

  act(() => vi.advanceTimersByTime(STALLED_AFTER_MS - 1));
  expect(hook.result.current.phase).toBe('streaming');

  act(() => vi.advanceTimersByTime(1));
  expect(hook.result.current.phase).toBe('idle');
  expect(hook.result.current.turns.at(-1)?.error?.message).toBe(STALLED_MESSAGE);
  expect(askCancel).toHaveBeenCalledTimes(1);
});

it('restarts the clock on every word, so a long answer is never cut short', async () => {
  const { hook, conversationId, turnId } = await streaming();

  act(() => vi.advanceTimersByTime(STALLED_AFTER_MS - 1_000));
  act(() => emitMock('ai:delta', { conversationId, turnId, delta: 'still talking' }));
  act(() => vi.advanceTimersByTime(STALLED_AFTER_MS - 1_000));

  expect(hook.result.current.phase).toBe('streaming');
  expect(askCancel).not.toHaveBeenCalled();
});

it('keeps a turn open while Rust says the model is still thinking, and draws nothing for it', async () => {
  // A reasoning model streams its thinking as frames the panel does not draw; Rust says the turn
  // is alive with an `ai:delta` of no text, at most once a second. Only text re-armed the clock,
  // so a model that thought for three minutes had its answer cancelled under it.
  const { hook, conversationId, turnId } = await streaming();
  const before = hook.result.current.turns;

  for (let i = 0; i < 3; i += 1) {
    act(() => vi.advanceTimersByTime(STALLED_AFTER_MS - 1_000));
    act(() => emitMock('ai:delta', { conversationId, turnId, delta: '' }));
  }
  act(() => vi.advanceTimersByTime(STALLED_AFTER_MS - 1_000));

  expect(hook.result.current.phase).toBe('streaming');
  expect(askCancel).not.toHaveBeenCalled();
  expect(hook.result.current.turns, 'a heartbeat rebuilt the thread').toBe(before);

  act(() => emitMock('ai:delta', { conversationId, turnId, delta: 'the answer' }));
  expect(hook.result.current.turns.at(-1)?.content).toBe('the answer');
});

it('is disarmed by the end of the turn', async () => {
  const { hook, conversationId, turnId } = await streaming();
  act(() => emitMock('ai:done', { conversationId, turnId }));

  act(() => vi.advanceTimersByTime(STALLED_AFTER_MS * 2));

  expect(hook.result.current.turns.at(-1)?.error).toBeUndefined();
  expect(askCancel).not.toHaveBeenCalled();
});

it('settles a live question when the provider gate reports after the user stops it', async () => {
  const hook = renderHook(() => useAsk());
  await act(async () => {});
  const reference = {
    vaultId: { root: '/vault', device: '1', inode: '2' },
    path: 'Plan.md',
    label: 'Plan',
    maxChars: 40,
    presentation: 'context' as const,
  };
  await act(async () => {
    await hook.result.current.send('summarise', {
      provider: 'anthropic',
      model: 'm',
      context: null,
      contextVault: reference,
    });
  });
  const sent = vi.mocked(askSend).mock.calls.at(-1)![0];
  act(() => {
    expect(hook.result.current.cancel()).toBe(true);
  });

  act(() => emitMock('ai:vault', {
    conversationId: sent.conversationId,
    turnId: sent.turnId,
    outcomes: [{ reference, reason: 'it is private', truncated: false }],
  }));

  expect(hook.result.current.turns[0]).toMatchObject({
    role: 'user',
    vault: [reference],
    vaultOutcomes: [{ reference, reason: 'it is private', truncated: false }],
  });
});

describe('a one-key verb (⌘⇧R / ⌘⇧S / ⌘⇧T)', () => {
  // The same `send`, the same turn, the same events: a verb is an option of it, not a second
  // hook, so the watchdog, cancel and `paste_text`'s turn matching are the ask's own.
  it('goes to ask_verb with the turn’s two ids, never ask_send, and streams into that turn', async () => {
    const hook = renderHook(() => useAsk());
    await act(async () => {});
    const heard: AskVerbResult[] = [];
    await act(async () => {
      await hook.result.current.send('Summary: Deploy runbook', {
        provider: 'apple',
        model: 'apple-on-device',
        context: 'never read for a verb',
        verb: { verb: 'summarise', source: { kind: 'note', id: 'n1' }, onResult: (r) => heard.push(r) },
      });
    });

    expect(askSend).not.toHaveBeenCalled();
    const args = vi.mocked(askVerb).mock.calls.at(-1)![0];
    expect(args).toMatchObject({
      verb: 'summarise',
      source: { kind: 'note', id: 'n1' },
      provider: 'apple',
      model: 'apple-on-device',
      target: null,
    });
    expect(heard).toEqual([VERB_SUMMARY]);
    // Nothing of the context option went anywhere: Rust reads the source itself.
    expect(hook.result.current.turns[0]).toEqual(expect.not.objectContaining({ context: expect.anything() }));

    act(() => emitMock('ai:delta', { conversationId: args.conversationId, turnId: args.turnId, delta: 'The gist.' }));
    act(() => emitMock('ai:done', { conversationId: args.conversationId, turnId: args.turnId }));
    expect(hook.result.current.turns.at(-1)).toMatchObject({ role: 'assistant', content: 'The gist.', wireTurnId: args.turnId });
    expect(hook.result.current.phase).toBe('idle');
  });

  it('sends no choice when it has none, so Rust may translate on this Mac', async () => {
    const hook = renderHook(() => useAsk());
    await act(async () => {});
    await act(async () => {
      await hook.result.current.send('Translation: what you typed', {
        provider: '',
        model: '',
        context: null,
        verb: { verb: 'translate', source: { kind: 'text', text: 'bonjour' } },
      });
    });
    expect(vi.mocked(askVerb).mock.calls.at(-1)![0]).toMatchObject({ provider: null, model: null });
  });

  it('leaves the thread with nothing in it when Rust refuses with a door, and says so to the caller', async () => {
    // `started: false` streams nothing — no `ai:done` will come — so a turn left open would say
    // "Thinking…" until the watchdog gave up on it three minutes later.
    vi.mocked(askVerb).mockResolvedValueOnce({
      started: false,
      message: 'French is not downloaded for translation on this Mac.',
      settingsPane: 'translationLanguages',
    });
    const hook = renderHook(() => useAsk());
    await act(async () => {});
    const heard: AskVerbResult[] = [];
    await act(async () => {
      await hook.result.current.send('Translation: a clip', {
        provider: '',
        model: '',
        context: null,
        verb: { verb: 'translate', source: { kind: 'clip', id: 'c1' }, onResult: (r) => heard.push(r) },
      });
    });
    expect(hook.result.current.turns).toEqual([]);
    expect(hook.result.current.phase).toBe('idle');
    expect(heard).toEqual([expect.objectContaining({ started: false, settingsPane: 'translationLanguages' })]);
    act(() => vi.advanceTimersByTime(STALLED_AFTER_MS));
    expect(askCancel).not.toHaveBeenCalled();
  });

  it('puts a rejection on the turn, in Rust’s words, as an ask’s is', async () => {
    vi.mocked(askVerb).mockRejectedValueOnce('Hidden clips are never sent to an AI provider.');
    const hook = renderHook(() => useAsk());
    await act(async () => {});
    let returned: unknown;
    await act(async () => {
      returned = await hook.result.current.send('Rewrite: x', {
        provider: 'anthropic',
        model: 'm',
        context: null,
        verb: { verb: 'rewrite', source: { kind: 'clip', id: 'c1' } },
      });
    });
    expect(returned).toEqual({ status: null, message: 'Hidden clips are never sent to an AI provider.' });
    expect(hook.result.current.turns.at(-1)?.error?.message).toBe('Hidden clips are never sent to an AI provider.');
  });

  /** A verb whose `ask_verb` reply is held until the test resolves it. */
  function heldVerb(): { resolve: (result: AskVerbResult) => void } {
    let resolve: (result: AskVerbResult) => void = () => {};
    vi.mocked(askVerb).mockImplementationOnce(() => new Promise<AskVerbResult>((r) => (resolve = r)));
    return { resolve: (result) => resolve(result) };
  }

  it('stops a verb at Rust when its card was dismissed before ask_verb replied (#7)', async () => {
    // The bug hunt's #7: `ask_cancel` reached Rust before the verb's turn began, found nothing,
    // and the late `started: true` was dropped — so a paid answer streamed to nobody, or Apple's
    // model stayed busy for up to 90 seconds.
    const held = heldVerb();
    const hook = renderHook(() => useAsk());
    await act(async () => {});
    let sending: Promise<unknown> = Promise.resolve();
    act(() => {
      sending = hook.result.current.send('Rewrite: x', {
        provider: 'anthropic',
        model: 'm',
        context: null,
        verb: { verb: 'rewrite', source: { kind: 'clip', id: 'c1' } },
      });
    });
    const conversationId = vi.mocked(askVerb).mock.calls.at(-1)![0].conversationId;
    act(() => hook.result.current.reset());
    const cancelsBefore = vi.mocked(askCancel).mock.calls.length;

    await act(async () => {
      held.resolve(VERB_SUMMARY);
      await sending;
    });

    expect(vi.mocked(askCancel).mock.calls.length).toBe(cancelsBefore + 1);
    expect(vi.mocked(askCancel).mock.calls.at(-1)![0]).toBe(conversationId);
  });

  it('still tells the caller what Rust titled a verb that finished before ask_verb replied (#14)', async () => {
    const held = heldVerb();
    const hook = renderHook(() => useAsk());
    await act(async () => {});
    const heard: AskVerbResult[] = [];
    let sending: Promise<unknown> = Promise.resolve();
    act(() => {
      sending = hook.result.current.send('Summary: x', {
        provider: 'apple',
        model: 'apple-on-device',
        context: null,
        verb: { verb: 'summarise', source: { kind: 'note', id: 'n1' }, onResult: (r) => heard.push(r) },
      });
    });
    const args = vi.mocked(askVerb).mock.calls.at(-1)![0];
    // A short answer from Apple's model can stream and end inside the reply's round trip.
    act(() => emitMock('ai:delta', { conversationId: args.conversationId, turnId: args.turnId, delta: 'The gist.' }));
    act(() => emitMock('ai:done', { conversationId: args.conversationId, turnId: args.turnId }));
    const truncated: AskVerbResult = { ...(VERB_SUMMARY as Extract<AskVerbResult, { started: true }>), truncated: true };

    await act(async () => {
      held.resolve(truncated);
      await sending;
    });

    expect(heard).toEqual([truncated]);
    expect(askCancel).not.toHaveBeenCalled();
    expect(hook.result.current.turns.at(-1)).toMatchObject({ content: 'The gist.' });
  });
});

describe('a resumed thread', () => {
  it('a resumed turn shows its question and replays what was sent', async () => {
    // Ask now keeps each question as it was sent — attachment folded in — so a resumed thread
    // drew the whole composed text as the question. It shows the words and the chip, and a
    // follow-up still sends the provider exactly what the earlier answer was based on.
    const { composeUserContent } = await import('./context');
    const stored = composeUserContent('summarise this', 'the selected text', 'Safari');
    const hook = renderHook(() => useAsk());
    await act(async () => {});

    act(() =>
      hook.result.current.resume({
        id: 'conv-kept',
        title: '',
        provider: 'anthropic',
        model: 'm',
        createdAt: '2026-11-04T00:00:00.000Z',
        updatedAt: '2026-11-04T00:00:00.000Z',
        messages: [
          { id: 'm1', role: 'user', content: stored, createdAt: '2026-11-04T00:00:00.000Z' },
          { id: 'm2', role: 'assistant', content: 'It says hello.', createdAt: '2026-11-04T00:00:00.001Z' },
        ],
      }),
    );

    expect(hook.result.current.turns[0]).toMatchObject({
      role: 'user',
      content: 'summarise this',
      sent: stored,
      context: { chars: 17, source: 'Safari', truncated: false },
    });

    await act(async () => {
      await hook.result.current.send('and in French?', { provider: 'anthropic', model: 'm', context: null });
    });
    const args = vi.mocked(askSend).mock.calls.at(-1)![0];
    expect(args.conversationId).toBe('conv-kept');
    expect(args.messages).toEqual([
      { role: 'user', content: stored },
      { role: 'assistant', content: 'It says hello.' },
      { role: 'user', content: 'and in French?' },
    ]);
  });
});

describe('a clip hidden while its thread is open (the 0.5.0 bug hunt)', () => {
  // Rust scrubs the kept archive and never sends the clip again (`resendable`); the thread on screen
  // kept it, so a hidden clip's text stayed in view (bug class 7). It goes by the archive's rule, and
  // an answer streaming from it is stopped.
  const hiding = (id: string) => ({ id, meta: { secret: true } }) as unknown as Clip;

  it('takes the clip out of the thread on screen, by the archive’s rule, and stops an answer made from it', async () => {
    const hook = renderHook(() => useAsk());
    await act(async () => {});
    const options = { provider: 'anthropic', model: 'm' };
    await act(async () => {
      await hook.result.current.send('what is this?', { ...options, context: 'bank PIN 4242', contextSource: 'Mail', contextClipId: 'c-pin' });
    });
    const first = vi.mocked(askSend).mock.calls.at(-1)![0];
    act(() => emitMock('ai:delta', { conversationId: first.conversationId, turnId: first.turnId, delta: 'Your bank PIN, 4242.' }));
    act(() => emitMock('ai:done', { conversationId: first.conversationId, turnId: first.turnId }));
    await act(async () => {
      await hook.result.current.send('and again?', { ...options, context: null });
    });
    const second = vi.mocked(askSend).mock.calls.at(-1)![0];
    act(() => emitMock('ai:delta', { conversationId: second.conversationId, turnId: second.turnId, delta: 'Again: 4242' }));
    expect(hook.result.current.phase).toBe('streaming');

    // The control: a hide of a clip the thread never used changes nothing.
    const held = hook.result.current.turns;
    act(() => emitMock('clip:updated', hiding('c-other')));
    expect(hook.result.current.turns).toBe(held);

    act(() => emitMock('clip:updated', hiding('c-pin')));
    expect(hook.result.current.turns.map((t) => t.content)).toEqual([HIDDEN_QUESTION, HIDDEN_ANSWER, 'and again?', HIDDEN_ANSWER]);
    expect(JSON.stringify(hook.result.current.turns)).not.toContain('4242');
    expect(hook.result.current.phase).toBe('idle');
    expect(askCancel).toHaveBeenCalledTimes(1);
    // The stopped turn's last words land on nothing.
    act(() => emitMock('ai:delta', { conversationId: second.conversationId, turnId: second.turnId, delta: ' 4242' }));
    expect(JSON.stringify(hook.result.current.turns)).not.toContain('4242');
  });

  it('takes a one-key verb’s card too, whose question carries no link', async () => {
    const hook = renderHook(() => useAsk());
    await act(async () => {});
    await act(async () => {
      await hook.result.current.send('Summary: bank PIN', {
        provider: 'anthropic',
        model: 'm',
        context: null,
        verb: { verb: 'summarise', source: { kind: 'clip', id: 'c-pin' } },
      });
    });
    act(() => emitMock('clip:updated', hiding('c-pin')));
    expect(hook.result.current.turns[0]?.content).toBe(HIDDEN_QUESTION);
  });
});

describe('Erase everything (the owner’s decision, 2026-11-05)', () => {
  // Rust erases every kept conversation and stops every turn (`erase_history`), and says so with
  // `conversations:erased`. The thread in memory went on being drawn and was resent whole with the
  // next follow-up, under an id whose row the erase had taken — kept again as half a thread.
  it('drops the thread on the erase’s signal, and not on a Clear’s', async () => {
    const { hook, conversationId, turnId } = await streaming();
    act(() => emitMock('ai:delta', { conversationId, turnId, delta: 'the bank PIN is 4242' }));
    const held = hook.result.current.turns;

    // A Clear keeps the conversations, and sends only this.
    act(() => emitMock('history:cleared', null));
    expect(hook.result.current.turns).toBe(held);
    expect(hook.result.current.conversationId).toBe(conversationId);
    expect(hook.result.current.phase).toBe('streaming');

    act(() => emitMock('conversations:erased', null));
    expect(hook.result.current.turns).toEqual([]);
    expect(hook.result.current.conversationId).toBeNull();
    expect(hook.result.current.phase).toBe('idle');
    // The stopped turn's last words land on nothing, and the watchdog no longer stands over it.
    act(() => emitMock('ai:delta', { conversationId, turnId, delta: ' and again 4242' }));
    expect(JSON.stringify(hook.result.current.turns)).not.toContain('4242');
    act(() => vi.advanceTimersByTime(STALLED_AFTER_MS));
    expect(askCancel).not.toHaveBeenCalled();

    // The next question is a new conversation, sent alone.
    await act(async () => {
      await hook.result.current.send('a new one', { provider: 'anthropic', model: 'm', context: null });
    });
    const next = vi.mocked(askSend).mock.calls.at(-1)![0];
    expect(next.conversationId).not.toBe(conversationId);
    expect(next.messages).toEqual([{ role: 'user', content: 'a new one' }]);
  });
});

it('sends a vault note only with the question that attached it', () => {
  // Decision 12.2: a follow-up carries the earlier answer, not a fresh reread of the earlier note.
  const old = {
    vaultId: { root: '/vault', device: '1', inode: '2' },
    path: 'Old.md',
    label: 'Old',
    maxChars: 100,
    presentation: 'attachment' as const,
  };
  const messages = composeMessages(
    [
      { id: 'u1', role: 'user', content: 'first question', vault: [old] },
      { id: 'a1', role: 'assistant', content: 'first answer' },
    ],
    'follow up',
    [old],
    [6],
  );

  expect(messages[0]).toEqual({ role: 'user', content: 'first question' });
  expect(messages[2]).toEqual({
    role: 'user',
    content: 'follow up',
    vault: [old],
    vaultOffsets: [6],
  });
});