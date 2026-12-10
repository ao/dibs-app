/**
 * The page's half of measurement mode (`measure.ts`), as a specification. What each test defends:
 *
 * - a user's copy of Dibs, never measured, listens to nothing and sends nothing;
 * - each mark is the paint it names — the first list once, a summon's next frame, and a keystroke
 *   only when the list *for its own query* reaches the screen (the debounce coalesces, so a commit
 *   can answer an older query);
 * - no mark carries what was typed.
 *
 * Frames and the task after them are queued here and run by `paint()`, so nothing waits on a clock.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const ipc = vi.hoisted(() => ({
  answer: true,
  calls: [] as { cmd: string; args: Record<string, unknown> }[],
  handlers: new Map<string, Set<(payload: unknown) => void>>(),
}));

vi.mock('../../ipc/client', () => ({
  isTauri: true,
  invoke: async (cmd: string, args: Record<string, unknown> = {}) => {
    ipc.calls.push({ cmd, args });
    if (cmd === 'measure_enabled') return ipc.answer;
    if (cmd === 'measure_mark') return null;
    throw new Error(`unhandled command '${cmd}'`);
  },
  onEvent: async (name: string, handler: (payload: unknown) => void) => {
    const set = ipc.handlers.get(name) ?? new Set();
    set.add(handler);
    ipc.handlers.set(name, set);
    return () => set.delete(handler);
  },
  emitMock: () => {},
}));

import * as measure from './measure';

const frames: FrameRequestCallback[] = [];
const tasks: (() => void)[] = [];

class QueuedChannel {
  port1: { onmessage: ((event: MessageEvent) => void) | null; close: () => void } = {
    onmessage: null,
    close: () => {},
  };
  port2 = {
    postMessage: () => {
      tasks.push(() => this.port1.onmessage?.({} as MessageEvent));
    },
  };
}

/** Run the frames queued so far, then the tasks they posted: one paint. */
function paint(): void {
  for (const frame of frames.splice(0)) frame(performance.now());
  for (const task of tasks.splice(0)) task();
}

async function settle(): Promise<void> {
  for (let i = 0; i < 5; i += 1) await Promise.resolve();
}

function marks(name?: string): { name: string; wallMs: number; fields: Record<string, number> }[] {
  return ipc.calls
    .filter((call) => call.cmd === 'measure_mark')
    .map((call) => call.args as { name: string; wallMs: number; fields: Record<string, number> })
    .filter((mark) => name === undefined || mark.name === name);
}

function field(): HTMLInputElement {
  const input = document.createElement('input');
  input.className = 'dibs-search';
  document.body.appendChild(input);
  return input;
}

/** One typed character, as WebKit delivers it: the keydown, then the `input` it caused. */
function type(input: HTMLInputElement, char: string): KeyboardEvent {
  const down = new KeyboardEvent('keydown', { key: char, bubbles: true });
  input.dispatchEvent(down);
  input.value += char;
  input.dispatchEvent(new InputEvent('input', { inputType: 'insertText', data: char, bubbles: true }));
  return down;
}

/** Launch: the first list commits and paints, and Rust has answered. */
async function launched(): Promise<void> {
  measure.listCommitted('exact\u0000', 200);
  paint();
  await measure.enabled();
  await settle();
}

beforeEach(() => {
  measure.__resetForTests();
  ipc.answer = true;
  ipc.calls.length = 0;
  ipc.handlers.clear();
  frames.length = 0;
  tasks.length = 0;
  document.body.replaceChildren();
  vi.stubGlobal('requestAnimationFrame', (frame: FrameRequestCallback) => frames.push(frame));
  vi.stubGlobal('MessageChannel', QueuedChannel);
});

afterEach(() => {
  measure.__resetForTests();
  vi.unstubAllGlobals();
});

describe('measurement mode in the page', () => {
  // Every user's launch: Rust says no, and from then on the page does nothing at all — no key is
  // listened to, no event subscribed, no mark sent.
  it('with measurement off nothing is listened to or sent', async () => {
    ipc.answer = false;
    const added = vi.spyOn(document, 'addEventListener');
    await launched();
    const input = field();
    type(input, 'p');
    measure.listCommitted('exact\u0000p', 10);
    paint();
    await settle();
    expect(marks()).toEqual([]);
    expect(added.mock.calls.filter(([name]) => name === 'keydown' || name === 'input')).toEqual([]);
    expect(ipc.handlers.get('surface:shown')?.size ?? 0).toBe(0);
    expect(ipc.calls.filter((call) => call.cmd === 'measure_enabled')).toHaveLength(1);
  });

  // "Launch to list painted": the first commit's paint, even though Rust's answer lands after it,
  // and never again for the pages that follow.
  it('the first list commit is marked once with its row count', async () => {
    await launched();
    measure.listCommitted('exact\u0000', 400);
    paint();
    await settle();
    const listed = marks('listPainted');
    expect(listed).toHaveLength(1);
    expect(listed[0]?.fields.rows).toBe(200);
    expect(Number.isFinite(listed[0]?.fields.pageMs)).toBe(true);
    expect(Number.isFinite(listed[0]?.wallMs)).toBe(true);
  });

  it('a keystroke is marked when the list for its query paints', async () => {
    await launched();
    const input = field();
    const down = type(input, 'p');
    measure.listCommitted('exact\u0000p', 37);
    expect(marks('keystrokePainted')).toHaveLength(0);
    paint();
    await settle();
    const typed = marks('keystrokePainted');
    expect(typed).toHaveLength(1);
    expect(typed[0]?.fields).toEqual({
      typedAt: down.timeStamp,
      paintedAt: expect.any(Number),
      queryLength: 1,
      rows: 37,
    });
  });

  // Typed "pan" quickly: the list for "pa" lands while the field already says "pan". That paint
  // never showed the third keystroke's result, so it closes nothing; the list for "pan" closes the
  // third, and the first two — coalesced by the debounce — are never paired with anything.
  it('a commit for an older query closes no keystroke', async () => {
    await launched();
    const input = field();
    type(input, 'p');
    type(input, 'a');
    type(input, 'n');
    measure.listCommitted('exact\u0000pa', 50);
    paint();
    await settle();
    expect(marks('keystrokePainted')).toHaveLength(0);
    measure.listCommitted('exact\u0000pan', 20);
    paint();
    await settle();
    const typed = marks('keystrokePainted');
    expect(typed).toHaveLength(1);
    expect(typed[0]?.fields.queryLength).toBe(3);
    measure.listCommitted('exact\u0000pan', 20);
    paint();
    await settle();
    expect(marks('keystrokePainted')).toHaveLength(1);
  });

  // Deleting moves the field's length but is not the keystroke the number describes.
  it('a deletion is not counted as a keystroke', async () => {
    await launched();
    const input = field();
    type(input, 'p');
    type(input, 'a');
    measure.listCommitted('exact\u0000pa', 5);
    paint();
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Backspace', bubbles: true }));
    input.value = 'p';
    input.dispatchEvent(new InputEvent('input', { inputType: 'deleteContentBackward', bubbles: true }));
    measure.listCommitted('exact\u0000p', 9);
    paint();
    await settle();
    expect(marks('keystrokePainted').map((mark) => mark.fields.queryLength)).toEqual([2]);
  });

  // §1.4 and bug class 7: the query's length is the one fact about it a mark may hold.
  it('no mark carries the text typed', async () => {
    await launched();
    const input = field();
    let typed = '';
    for (const char of 'zebra') {
      type(input, char);
      typed += char;
      measure.listCommitted(`exact\u0000${typed}`, 3);
      paint();
    }
    for (const handler of ipc.handlers.get('surface:shown') ?? []) handler({ surface: 'clipboard' });
    paint();
    await settle();
    const sent = marks();
    expect(sent.length).toBeGreaterThan(5);
    const allowed = ['typedAt', 'paintedAt', 'queryLength', 'rows', 'pageMs'];
    for (const mark of sent) {
      expect(['listPainted', 'shownPainted', 'keystrokePainted']).toContain(mark.name);
      expect(Object.keys(mark).sort()).toEqual(['fields', 'name', 'wallMs']);
      for (const [key, value] of Object.entries(mark.fields)) {
        expect(allowed).toContain(key);
        expect(typeof value).toBe('number');
      }
    }
    const wire = JSON.stringify(ipc.calls);
    for (const piece of ['zebra', 'zeb', 'ebr', 'bra']) expect(wire).not.toContain(piece);
  });

  // "Summon to paint": the frame after the clipboard panel was shown — and only that panel's.
  it('a summon is marked at the next paint', async () => {
    await launched();
    await settle();
    const shown = [...(ipc.handlers.get('surface:shown') ?? [])];
    expect(shown).toHaveLength(1);
    shown[0]?.({ surface: 'ask' });
    paint();
    shown[0]?.({ surface: 'clipboard' });
    await settle();
    expect(marks('shownPainted')).toHaveLength(0);
    paint();
    await settle();
    const summoned = marks('shownPainted');
    expect(summoned).toHaveLength(1);
    expect(Object.keys(summoned[0]?.fields ?? {})).toEqual(['pageMs']);
  });
});
