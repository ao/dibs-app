/**
 * The field's Ask, as a hook: the claims the window cannot reach on its own.
 */
import { act, renderHook, waitFor } from '@testing-library/react';
import { beforeEach, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { invalidateProviderCatalogue } from '../ask/providerCatalogue';
import type { ThreadHandoff } from '../ask/useAsk';
import { callsTo, defaultFakeSettings, emitMock, fake, resetFake, withAiProvider } from './testing';
import { useFieldAsk, withheldClip, type FieldAskOptions } from './useFieldAsk';
import { knowPasswordManagers } from './format';
import { makeClip } from './testing';

beforeEach(() => {
  resetFake();
  fake.settings = { ...defaultFakeSettings(), 'ai.enabled': true, 'ai.defaultProvider': 'anthropic' };
  withAiProvider();
  invalidateProviderCatalogue();
});

function options(overrides: Partial<FieldAskOptions> = {}): FieldAskOptions {
  return {
    aiEnabled: true,
    settings: fake.settings,
    fieldText: 'what is the capital of france',
    latches: [],
    onAskTab: false,
    notify: vi.fn(),
    pasteAnswer: vi.fn(),
    copyAnswer: vi.fn(),
    openThread: vi.fn(),
    openQuestion: vi.fn(),
    selectAskRow: vi.fn(),
    clearField: vi.fn(),
    ...overrides,
  };
}

const COMMAND_J = { key: 'j', code: 'KeyJ', metaKey: true, bubbles: true, cancelable: true };

it('gives a thread to the Ask tab once per ⌘J, however often the tab asks', async () => {
  // The request outlives its use in the host's state; an Ask tab mounted again later must not
  // take whatever card is up by then.
  const takes: Array<() => ThreadHandoff | null> = [];
  const hook = renderHook((props: FieldAskOptions) => useFieldAsk(props), {
    initialProps: options({ openThread: (take) => takes.push(take) }),
  });
  await act(async () => hook.result.current.askFrom(undefined, false));
  await waitFor(() => expect(hook.result.current.card?.stage).toBe('asked'));
  expect(callsTo('ask_send')).toHaveLength(1);

  // ⌘J, and the host shows the Ask tab in the same pass — as `switchMode('ask')` does.
  act(() => {
    hook.result.current.onKeyDown(new KeyboardEvent('keydown', COMMAND_J));
    hook.rerender(options({ openThread: (take) => takes.push(take), onAskTab: true, fieldText: '' }));
  });
  expect(takes).toHaveLength(1);

  let first: ThreadHandoff | null = null;
  act(() => {
    first = takes[0]!();
  });
  expect(first).not.toBeNull();
  expect(first!.turns.map((turn) => turn.content)).toEqual(['what is the capital of france', '']);
  expect(hook.result.current.card).toBeNull();

  // A new card, back in All…
  hook.rerender(options({ openThread: (take) => takes.push(take), fieldText: 'and spain?' }));
  await act(async () => hook.result.current.askFrom(undefined, false));
  await waitFor(() => expect(hook.result.current.card?.question).toBe('and spain?'));

  // …is not the old request's to take.
  let second: ThreadHandoff | null = null;
  act(() => {
    second = takes[0]!();
  });
  expect(second).toBeNull();
  expect(hook.result.current.card).not.toBeNull();
  // And handing over stopped nothing at Rust.
  expect(callsTo('ask_cancel')).toHaveLength(0);
});

it('stops a handed-over answer the Ask tab never took, once the user is elsewhere', async () => {
  const hook = renderHook((props: FieldAskOptions) => useFieldAsk(props), { initialProps: options() });
  await act(async () => hook.result.current.askFrom(undefined, false));
  await waitFor(() => expect(hook.result.current.card?.stage).toBe('asked'));

  // ⌘J, and the host never reaches the Ask tab (it failed to draw, say).
  act(() => hook.result.current.onKeyDown(new KeyboardEvent('keydown', COMMAND_J)));

  await waitFor(() => expect(hook.result.current.card).toBeNull());
  expect(callsTo('ask_cancel')).toHaveLength(1);
});

it('takes the card and its thread away when Erase everything erases the conversations, and not on a Clear', async () => {
  // The owner's decision (2026-11-05): Rust erases every kept conversation, this card's thread among
  // them, and says so with `conversations:erased`; a Clear keeps them and sends only `history:cleared`.
  const hook = renderHook((props: FieldAskOptions) => useFieldAsk(props), { initialProps: options() });
  await act(async () => hook.result.current.askFrom(undefined, false));
  await waitFor(() => expect(hook.result.current.card?.stage).toBe('asked'));
  const sent = callsTo('ask_send')[0]!.args as { conversationId: string; turnId: string };
  act(() => emitMock('ai:delta', { conversationId: sent.conversationId, turnId: sent.turnId, delta: 'Paris.' }));
  await waitFor(() => expect(hook.result.current.answer.text).toBe('Paris.'));

  act(() => emitMock('history:cleared', null));
  expect(hook.result.current.card).not.toBeNull();
  expect(hook.result.current.answer.text).toBe('Paris.');

  act(() => emitMock('conversations:erased', null));
  await waitFor(() => expect(hook.result.current.card).toBeNull());
  expect(hook.result.current.answer.text).toBe('');
});

// Re-review (AGENTS §1.1): ⌘↵ with a question on a clip Rust will not send left it in the
// question's context, and `ask_send` then refused the whole question. It is left out, saying so,
// as a hidden clip is.
it('leaves a clip whose secrecy is uncertain out of a question, and says why', () => {
  knowPasswordManagers(['com.apple.passwords']);
  const fromPasswords = makeClip({ id: 'pw', source: { bundleId: 'com.apple.Passwords', appName: 'Passwords' } });
  const marked = makeClip({ id: 'mk', meta: { markedConcealed: true } });
  const left = 'This clip came from a password manager or was marked private by its app, or was made from such a clip, so it was left out.';
  expect(withheldClip(fromPasswords)).toBe(left);
  expect(withheldClip(marked)).toBe(left);
  expect(withheldClip(makeClip({ id: 'hd', meta: { secret: true } }))).toBe('Hidden clips are never sent, so this one was left out.');
  expect(withheldClip(makeClip({ id: 'ok' }))).toBeNull();
  knowPasswordManagers([]);
});
