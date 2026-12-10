/**
 * A thread handed from one `useAsk` to another — the field's card to the Ask tab (⌘J) — keeps
 * its answer: not stopped at Rust, not a word lost, and from then on heard by the new owner only.
 */
import { act, renderHook, waitFor } from '@testing-library/react';
import { beforeEach, expect, it, vi } from 'vitest';
import { emitMock } from '../../ipc/events';
import { askCancel, askSend } from './askIpc';
import { useAsk } from './useAsk';

vi.mock('./askIpc', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./askIpc')>()),
  askSend: vi.fn(async () => {}),
  askCancel: vi.fn(async () => true),
}));

beforeEach(() => {
  vi.mocked(askSend).mockClear();
  vi.mocked(askCancel).mockClear();
});

async function twoListening() {
  const card = renderHook(() => useAsk());
  const tab = renderHook(() => useAsk());
  await waitFor(() => expect(card.result.current.listening).toBe(true));
  await waitFor(() => expect(tab.result.current.listening).toBe(true));
  return { card, tab };
}

function lastSent() {
  const sent = vi.mocked(askSend).mock.calls.at(-1)![0];
  return { conversationId: sent.conversationId, turnId: sent.turnId };
}

it('says when its subscriptions have landed, and not before', async () => {
  const hook = renderHook(() => useAsk());
  expect(hook.result.current.listening).toBe(false);
  await waitFor(() => expect(hook.result.current.listening).toBe(true));
});

it('hands a streaming turn over without stopping it, and the new owner hears the rest', async () => {
  const { card, tab } = await twoListening();
  await act(async () => {
    await card.result.current.send('a question', { provider: 'anthropic', model: 'm', context: null });
  });
  const { conversationId, turnId } = lastSent();
  act(() => emitMock('ai:delta', { conversationId, turnId, delta: 'Par' }));

  act(() => tab.result.current.adopt(card.result.current.release()));

  expect(askCancel).not.toHaveBeenCalled();
  expect(card.result.current.turns).toEqual([]);
  expect(card.result.current.phase).toBe('idle');
  expect(tab.result.current.phase).toBe('streaming');
  expect(tab.result.current.conversationId).toBe(conversationId);
  expect(tab.result.current.turns.map((turn) => turn.content)).toEqual(['a question', 'Par']);

  act(() => emitMock('ai:delta', { conversationId, turnId, delta: 'is.' }));
  act(() => emitMock('ai:done', { conversationId, turnId }));

  expect(tab.result.current.turns.at(-1)?.content).toBe('Paris.');
  expect(tab.result.current.phase).toBe('idle');
  // The card let go: none of it reached the thread it no longer has.
  expect(card.result.current.turns).toEqual([]);

  // A follow-up is the same conversation, with the whole thread.
  await act(async () => {
    await tab.result.current.send('and spain?', { provider: 'anthropic', model: 'm', context: null });
  });
  const followUp = vi.mocked(askSend).mock.calls.at(-1)![0];
  expect(followUp.conversationId).toBe(conversationId);
  expect(followUp.messages.map((message) => message.content)).toEqual(['a question', 'Paris.', 'and spain?']);
});

it('hands a finished thread over idle', async () => {
  const { card, tab } = await twoListening();
  await act(async () => {
    await card.result.current.send('q', { provider: 'anthropic', model: 'm', context: null });
  });
  const { conversationId, turnId } = lastSent();
  act(() => {
    emitMock('ai:delta', { conversationId, turnId, delta: 'a' });
    emitMock('ai:done', { conversationId, turnId });
  });

  act(() => tab.result.current.adopt(card.result.current.release()));

  expect(tab.result.current.phase).toBe('idle');
  expect(tab.result.current.turns.map((turn) => turn.content)).toEqual(['q', 'a']);
});

it('stops the thread it is replacing, as a resume does', async () => {
  const { card, tab } = await twoListening();
  await act(async () => {
    await tab.result.current.send('old', { provider: 'anthropic', model: 'm', context: null });
  });
  const old = lastSent().conversationId;
  await act(async () => {
    await card.result.current.send('new', { provider: 'anthropic', model: 'm', context: null });
  });

  act(() => tab.result.current.adopt(card.result.current.release()));

  expect(askCancel).toHaveBeenCalledTimes(1);
  expect(askCancel).toHaveBeenCalledWith(old);
  expect(tab.result.current.turns[0]?.content).toBe('new');
});
