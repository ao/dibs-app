/**
 * A sticky, at the mouse and the keyboard: folding, its switches, its colour, the order its saves
 * land in, a deleted note taking its sticky with it, and the checklist's IME and ⌘Z rules.
 *
 * Against a fake of `ipc/client` of its own rather than the hub's (`clipboard/testing.ts`),
 * because the claims that matter most here are about **order** — a save held open while the next
 * is asked for, a close that must wait for a save — and that needs every answer on the test's word.
 */
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { Note } from '@dibs/api';

const ipc = vi.hoisted(() => {
  type Handler = (args: Record<string, unknown>) => unknown;
  return {
    handlers: new Map<string, Handler>(),
    calls: [] as { cmd: string; args: Record<string, unknown> }[],
    listeners: new Map<string, Set<(payload: unknown) => void>>(),
  };
});

vi.mock('../../ipc/client', () => ({
  isTauri: false,
  invoke: (cmd: string, args: Record<string, unknown> = {}) => {
    ipc.calls.push({ cmd, args });
    const handler = ipc.handlers.get(cmd);
    if (handler === undefined) return Promise.reject(new Error(`unhandled ${cmd}`));
    try {
      return Promise.resolve(handler(args));
    } catch (err) {
      return Promise.reject(err);
    }
  },
  onEvent: (name: string, handler: (payload: unknown) => void) => {
    const set = ipc.listeners.get(name) ?? new Set();
    set.add(handler);
    ipc.listeners.set(name, set);
    return Promise.resolve(() => set.delete(handler));
  },
  emitMock: () => {},
}));

import { StickySurface } from './StickySurface';
import {
  clickHandlersOn,
  dragsByPath,
  installDragScript,
  START_DRAGGING,
  TOGGLE_MAXIMIZE,
} from '../clipboard/tauriDrag.testing';
import { installDragRegionGuards } from '../../ui/dragRegion';

const ID = '0192f3a0-0000-7000-8000-00000000000a';

function aNote(over: Partial<Note> = {}): Note {
  return {
    id: ID,
    title: 'Groceries',
    body: '',
    createdAt: '2026-10-30T10:00:00.000Z',
    updatedAt: '2026-10-30T10:00:00.000Z',
    pinned: false,
    pinAlias: null,
    ...over,
  };
}

function layout(over: Record<string, unknown> = {}) {
  return {
    frame: { x: 100, y: 100, width: 260, height: 220 },
    collapsed: false,
    onTop: true,
    allSpaces: true,
    colour: 'yellow',
    translucent: false,
    ...over,
  };
}

/** `update_note`'s answer for a save that was written (`store::notes::Saved`). */
function written(note: Note) {
  return { outcome: 'written', note };
}

/** The usual backend: the note, its layout, and changes that answer what they were asked. */
function backend(note: Note | null = aNote(), start: Record<string, unknown> = {}) {
  let current = layout(start);
  ipc.handlers.set('sticky_view', () => ({ layout: current, note }));
  ipc.handlers.set('sticky_change', (args) => {
    current = { ...current, ...(args.change as object) };
    return { layout: current, warning: null };
  });
  ipc.handlers.set('sticky_close', () => null);
  ipc.handlers.set('update_note', (args) => written(aNote({ title: String(args.title), body: String(args.body) })));
  ipc.handlers.set('delete_note', () => true);
  ipc.handlers.set('copy_text', () => null);
  ipc.handlers.set('quit_app', () => null);
  ipc.handlers.set('set_note_pinned', () => aNote({ pinned: true }));
}

function callsTo(cmd: string) {
  return ipc.calls.filter((call) => call.cmd === cmd);
}

function emit(name: string, payload: unknown) {
  ipc.listeners.get(name)?.forEach((handler) => handler(payload));
}

function root(): HTMLElement {
  return document.querySelector('.stk-root') as HTMLElement;
}

async function mount(note: Note | null = aNote(), start: Record<string, unknown> = {}) {
  backend(note, start);
  const user = userEvent.setup();
  render(<StickySurface noteId={ID} />);
  if (note !== null) await screen.findByRole('button', { name: 'Close sticky' });
  return user;
}

/** A promise the test resolves. */
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((r) => {
    resolve = r;
  });
  return { promise, resolve };
}

beforeEach(() => {
  ipc.handlers.clear();
  ipc.calls.length = 0;
  ipc.listeners.clear();
});

describe('the header', () => {
  it('shows the note’s title in its colour, and the first line when it has none', async () => {
    await mount(aNote({ title: '', body: 'call the dentist\nbefore Friday' }), { colour: 'pink' });
    expect(screen.getByLabelText('Sticky: call the dentist')).toBeInTheDocument();
    expect(root().dataset.colour).toBe('pink');
  });

  it('folds to the title with the chevron, and unfolds again, keeping the editor mounted', async () => {
    const user = await mount(aNote({ body: 'milk' }));
    await user.click(screen.getByRole('button', { name: 'Fold to the title' }));
    expect(root().dataset.collapsed).toBe('true');
    await waitFor(() => expect(callsTo('sticky_change').at(-1)?.args).toEqual({ noteId: ID, change: { collapsed: true } }));
    // Hidden, not unmounted: the undo history and any pending save survive the fold.
    expect(document.querySelector('.stk-body')).toHaveAttribute('hidden');
    await user.click(screen.getByRole('button', { name: 'Unfold' }));
    expect(root().dataset.collapsed).toBeUndefined();
    await waitFor(() => expect(callsTo('sticky_change').at(-1)?.args).toEqual({ noteId: ID, change: { collapsed: false } }));
  });

  it('folds on a double-click of the header itself, and not of a button in it', async () => {
    await mount();
    const header = screen.getByLabelText('Sticky: Groceries');
    fireEvent.mouseUp(header, { button: 0, detail: 1 });
    expect(root().dataset.collapsed).toBeUndefined();
    fireEvent.mouseUp(header, { button: 0, detail: 2 });
    expect(root().dataset.collapsed).toBe('true');
    fireEvent.mouseUp(screen.getByRole('button', { name: 'Keep on top' }), { button: 0, detail: 2 });
    await waitFor(() => expect(callsTo('sticky_change')).toHaveLength(1));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(callsTo('sticky_change')).toHaveLength(1);
  });

  /**
   * By Tauri's own walk (`clipboard/tauriDrag.testing.ts`, drag.js at 2.11.5): the header and its
   * title move the sticky, and every switch in it stays a button. Since fx-drag the note's own
   * title row is a deep drag region too — around its field and its pin — and the text never is.
   * The fold is the sticky's own `mouseup` handler, not Tauri's double-click, which the window's
   * capability does not allow.
   */
  it('drags from the header and the note’s title row, never from a switch, the title field or the text', async () => {
    await mount();
    const header = screen.getByLabelText('Sticky: Groceries');
    expect(dragsByPath(header)).toBe(true);
    expect(dragsByPath(header.querySelector('.stk-title')!)).toBe(true);
    for (const name of ['Keep on top', 'Sticky options', 'Fold to the title', 'Close sticky', 'Pin this note']) {
      expect(dragsByPath(screen.getByRole('button', { name })), name).toBe(false);
    }
    expect(dragsByPath(screen.getByLabelText('Note title'))).toBe(false);
    expect(dragsByPath(screen.getByLabelText('Note'))).toBe(false);
    expect(dragsByPath(document.querySelector('.dibs-hub-notehead')!)).toBe(true);
    // Nothing that waits for a click is pressed through to a window drag, which takes the
    // mouse-up and so the click (`clickHandlersOn`; re-check of fx-drag, #23).
    for (const el of Array.from(document.querySelectorAll('.stk-root *'))) {
      if (clickHandlersOn(el).length === 0) continue;
      for (const part of [el, ...Array.from(el.querySelectorAll('*'))]) {
        expect(dragsByPath(part), `${el.className}: a press on it moves the sticky instead`).toBe(false);
      }
    }
  });

  /**
   * With what every window really has — Tauri's drag script (`installDragScript`) and the page's
   * guards (`ui/dragRegion.ts`), which cancel a second press in a drag region and stop the
   * double-click's mouse-up before the script asks for the zoom: the fold is this mouse-up's, and
   * React has it before the guard does (re-check of fx-drag, #10 and #23).
   */
  it('still folds on a real double-click of the header, and never asks Tauri for the zoom', async () => {
    const script = installDragScript();
    const removeGuards = installDragRegionGuards();
    try {
      const user = await mount();
      await user.dblClick(screen.getByLabelText('Sticky: Groceries'));
      expect(root().dataset.collapsed).toBe('true');
      await waitFor(() => expect(callsTo('sticky_change')).toHaveLength(1));
      expect(script.invoked).toContain(START_DRAGGING);
      expect(script.invoked).not.toContain(TOGGLE_MAXIMIZE);
    } finally {
      script.remove();
      removeGuards();
    }
  });

  /** Checklist §5: the second click of a double-click is not a second fold. */
  it('does not fold twice for one double-click on the chevron', async () => {
    await mount();
    const chevron = screen.getByRole('button', { name: 'Fold to the title' });
    fireEvent.click(chevron, { detail: 1 });
    fireEvent.click(chevron, { detail: 2 });
    expect(root().dataset.collapsed).toBe('true');
    await waitFor(() => expect(callsTo('sticky_change')).toHaveLength(1));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(callsTo('sticky_change')).toHaveLength(1);
  });

  it('starts on top of other windows and on every Space, and the switch says which', async () => {
    const user = await mount();
    const onTop = screen.getByRole('button', { name: 'Keep on top' });
    expect(onTop).toHaveAttribute('aria-pressed', 'true');
    await user.click(onTop);
    expect(onTop).toHaveAttribute('aria-pressed', 'false');
    await waitFor(() => expect(callsTo('sticky_change').at(-1)?.args).toEqual({ noteId: ID, change: { onTop: false } }));
  });

  it('puts a switch back and says why when Rust refuses it', async () => {
    const user = await mount();
    ipc.handlers.set('sticky_change', () => {
      throw new Error('the disk is full');
    });
    const onTop = screen.getByRole('button', { name: 'Keep on top' });
    await user.click(onTop);
    expect(await screen.findByRole('alert')).toHaveTextContent('That did not change: the disk is full');
    expect(onTop).toHaveAttribute('aria-pressed', 'true');
  });

  it('changes colour and Spaces from its menu, and goes see-through only while another window has the keyboard', async () => {
    const user = await mount();
    await user.click(screen.getByRole('button', { name: 'Sticky options' }));
    await user.click(screen.getByRole('menuitemradio', { name: 'Green' }));
    expect(root().dataset.colour).toBe('green');
    await user.click(screen.getByRole('checkbox', { name: 'Show on every Space' }));
    await waitFor(() => expect(callsTo('sticky_change').at(-1)?.args).toEqual({ noteId: ID, change: { allSpaces: false } }));
    await user.click(screen.getByRole('checkbox', { name: 'See-through when not in use' }));
    act(() => {
      window.dispatchEvent(new Event('blur'));
    });
    expect(root().dataset.seethrough).toBe('true');
    act(() => {
      window.dispatchEvent(new Event('focus'));
    });
    expect(root().dataset.seethrough).toBeUndefined();
  });

  /** Checklist §1: ⎋ that ends a composition belongs to the input method, not the menu. */
  it('leaves an IME’s ⎋ to the input method, and closes the menu on a real one', async () => {
    const user = await mount();
    await user.click(screen.getByRole('button', { name: 'Sticky options' }));
    const menu = screen.getByRole('menu');
    fireEvent.keyDown(menu, { key: 'Escape', keyCode: 229 });
    expect(screen.getByRole('menu')).toBeInTheDocument();
    fireEvent.keyDown(menu, { key: 'Escape', keyCode: 27 });
    expect(screen.queryByRole('menu')).not.toBeInTheDocument();
  });
});

describe('saving', () => {
  /**
   * The race 0.4.0 found: two saves in flight can land in either order, and the older text
   * written last loses the newer while the editor says "Saved". Here the first is held open.
   */
  it('writes one save at a time, in order, with the first save held open', async () => {
    const user = await mount(aNote({ title: '', body: '' }));
    const first = deferred<Note>();
    const answers = [first.promise];
    ipc.handlers.set('update_note', (args) => answers.shift()?.then(written) ?? written(aNote({ body: String(args.body) })));
    const field = screen.getByLabelText('Note');
    await user.type(field, 'a');
    act(() => {
      window.dispatchEvent(new Event('blur'));
    });
    await waitFor(() => expect(callsTo('update_note')).toHaveLength(1));
    await user.type(field, 'b');
    act(() => {
      window.dispatchEvent(new Event('blur'));
    });
    // Asked for, and not sent: the first has not answered.
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(callsTo('update_note')).toHaveLength(1);
    await act(async () => {
      first.resolve(aNote({ body: 'a' }));
      await first.promise;
    });
    await waitFor(() => expect(callsTo('update_note')).toHaveLength(2));
    expect(callsTo('update_note').map((call) => call.args.body)).toEqual(['a', 'ab']);
  });

  it('saves before it closes, and closes only once the save has answered', async () => {
    const user = await mount(aNote({ body: '' }));
    const held = deferred<Note>();
    ipc.handlers.set('update_note', () => held.promise.then(written));
    await user.type(screen.getByLabelText('Note'), 'eggs');
    await user.click(screen.getByRole('button', { name: 'Close sticky' }));
    await waitFor(() => expect(callsTo('update_note').at(-1)!.args).toMatchObject({ body: 'eggs' }));
    expect(callsTo('sticky_close')).toHaveLength(0);
    await act(async () => {
      held.resolve(aNote({ body: 'eggs' }));
      await held.promise;
    });
    await waitFor(() => expect(callsTo('sticky_close')).toHaveLength(1));
    const order = ipc.calls.map((call) => call.cmd).filter((cmd) => cmd === 'update_note' || cmd === 'sticky_close');
    expect(order.at(-1)).toBe('sticky_close');
  });

  it('stays open and says so when the save before a close fails', async () => {
    const user = await mount(aNote({ body: '' }));
    ipc.handlers.set('update_note', () => {
      throw new Error('disk full');
    });
    await user.type(screen.getByLabelText('Note'), 'x');
    await user.click(screen.getByRole('button', { name: 'Close sticky' }));
    await waitFor(() => expect(screen.getAllByRole('alert').at(-1)).toHaveTextContent('The sticky stayed open'));
    expect(callsTo('sticky_close')).toHaveLength(0);
  });

  it('answers ⌘W and a close asked for by the window the same way: save, then close', async () => {
    const user = await mount(aNote({ body: '' }));
    await user.type(screen.getByLabelText('Note'), 'tea');
    fireEvent.keyDown(document, { key: 'w', code: 'KeyW', metaKey: true });
    await waitFor(() => expect(callsTo('sticky_close')).toHaveLength(1));
    expect(callsTo('update_note').at(-1)!.args).toMatchObject({ body: 'tea' });
    // A second ask while it is leaving does not close twice.
    act(() => emit('sticky:close-requested', ID));
    expect(callsTo('sticky_close')).toHaveLength(1);
  });

  /**
   * Checklist §4. On AZERTY the key labelled Z reports `code: 'KeyW'` and the one labelled A
   * reports `'KeyQ'`: matched by position, ⌘Z (undo) un-stuck the sticky and ⌘A (select all) quit
   * Dibs. By the character, and by the position only where the layout has no Latin letters.
   */
  it('reads ⌘W and ⌘Q by the character, so AZERTY’s ⌘Z and ⌘A neither close nor quit', async () => {
    await mount(aNote({ body: '' }));
    fireEvent.keyDown(document, { key: 'z', code: 'KeyW', metaKey: true });
    fireEvent.keyDown(document, { key: 'a', code: 'KeyQ', metaKey: true });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(callsTo('sticky_close')).toHaveLength(0);
    expect(callsTo('quit_app')).toHaveLength(0);
    // AZERTY's own W, and a Russian layout's key in W's place: both close.
    fireEvent.keyDown(document, { key: 'w', code: 'KeyZ', metaKey: true });
    await waitFor(() => expect(callsTo('sticky_close')).toHaveLength(1));
  });

  it('closes on ⌘W from a layout with no Latin letters', async () => {
    await mount(aNote({ body: '' }));
    fireEvent.keyDown(document, { key: 'ц', code: 'KeyW', metaKey: true });
    await waitFor(() => expect(callsTo('sticky_close')).toHaveLength(1));
  });

  it('saves before ⌘Q quits', async () => {
    const user = await mount(aNote({ body: '' }));
    await user.type(screen.getByLabelText('Note'), 'q');
    fireEvent.keyDown(document, { key: 'q', code: 'KeyQ', metaKey: true });
    await waitFor(() => expect(callsTo('quit_app')).toHaveLength(1));
    const order = ipc.calls.map((call) => call.cmd).filter((cmd) => cmd === 'update_note' || cmd === 'quit_app');
    expect(order).toEqual(['update_note', 'quit_app']);
  });
});

describe('a deleted note', () => {
  it('closes its sticky when it is already gone as the sticky opens', async () => {
    await mount(null);
    await waitFor(() => expect(callsTo('sticky_close')).toHaveLength(1));
  });

  /**
   * fx-st closed the sticky here, and the typing being saved went with it. The re-check of st040
   * (#2): what was being saved is only in the sticky now, so it stays and offers to keep it.
   */
  it('keeps the typing a save found no note for, and offers to keep it as a new note', async () => {
    const user = await mount(aNote({ body: '' }));
    ipc.handlers.set('update_note', () => ({ outcome: 'gone' }));
    ipc.handlers.set('sticky_hold', () => null);
    ipc.handlers.set('sticky_keep_as_new', () => 'new-note');
    await user.type(screen.getByLabelText('Note'), 'z');
    act(() => {
      window.dispatchEvent(new Event('blur'));
    });
    expect(await screen.findByText(/“Groceries” was deleted\. What you typed here is only in this sticky now\./)).toBeInTheDocument();
    expect(callsTo('sticky_close')).toHaveLength(0);
    await user.click(screen.getByRole('button', { name: 'Keep as a new note' }));
    await waitFor(() => expect(callsTo('sticky_keep_as_new')).toHaveLength(1));
    expect(callsTo('sticky_keep_as_new')[0]!.args).toMatchObject({ noteId: ID, title: 'Groceries', body: 'z' });
  });

  it('asks before ⌘⌫ deletes the note, keeps it on “Keep it”, and deletes once on a double-click', async () => {
    const user = await mount(aNote({ body: '' }));
    const field = screen.getByLabelText('Note');
    field.focus();
    fireEvent.keyDown(field, { key: 'Backspace', code: 'Backspace', metaKey: true });
    const dialog = screen.getByRole('alertdialog', { name: 'Delete this note?' });
    // The safe answer has the keyboard.
    expect(screen.getByRole('button', { name: 'Keep it' })).toHaveFocus();
    // An IME's ⎋ is the input method's.
    fireEvent.keyDown(dialog, { key: 'Escape', keyCode: 229 });
    expect(screen.getByRole('alertdialog')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Keep it' }));
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    expect(callsTo('delete_note')).toHaveLength(0);

    fireEvent.keyDown(field, { key: 'Backspace', code: 'Backspace', metaKey: true });
    const remove = screen.getByRole('button', { name: 'Delete' });
    fireEvent.click(remove);
    fireEvent.click(remove);
    // Sent in turn behind any save (`notesIpc.ts`), so a moment later — and still once.
    await waitFor(() => expect(callsTo('delete_note')).toHaveLength(1));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(callsTo('delete_note')).toEqual([{ cmd: 'delete_note', args: { id: ID } }]);
  });

  it('says, naming the note, when the delete it confirmed failed — and the sticky stays', async () => {
    const user = await mount(aNote({ body: '' }));
    ipc.handlers.set('delete_note', () => {
      throw new Error('the disk is full');
    });
    const field = screen.getByLabelText('Note');
    await user.type(field, 'eggs');
    fireEvent.keyDown(field, { key: 'Backspace', code: 'Backspace', metaKey: true });
    fireEvent.click(screen.getByRole('button', { name: 'Delete' }));
    expect(await screen.findByText('Could not delete “Groceries”: the disk is full')).toBeInTheDocument();
    // What was typed was written before it asked, so nothing is lost.
    expect(callsTo('update_note').at(-1)?.args).toMatchObject({ body: 'eggs' });
    expect((screen.getByLabelText('Note') as HTMLTextAreaElement).value).toBe('eggs');
  });

  /**
   * 0.4.0's editor drops what was typed since its last save on ⌘⌫, because the hub deletes at
   * once and a save after the delete would be refused. A sticky asks first, so that typing must
   * be written before it asks: “Keep it” must not cost the last words (st040 port).
   */
  it('keeps what was typed just before ⌘⌫ when the answer is “Keep it”', async () => {
    const user = await mount(aNote({ body: '' }));
    const field = screen.getByLabelText('Note');
    await user.type(field, 'eggs');
    fireEvent.keyDown(field, { key: 'Backspace', code: 'Backspace', metaKey: true });
    await user.click(screen.getByRole('button', { name: 'Keep it' }));
    act(() => {
      window.dispatchEvent(new Event('blur'));
    });
    await waitFor(() => expect(callsTo('update_note').at(-1)?.args).toMatchObject({ body: 'eggs' }));
    expect(callsTo('delete_note')).toHaveLength(0);
  });

  it('writes what was typed before the delete it confirms, never after', async () => {
    const user = await mount(aNote({ body: '' }));
    const field = screen.getByLabelText('Note');
    await user.type(field, 'eggs');
    fireEvent.keyDown(field, { key: 'Backspace', code: 'Backspace', metaKey: true });
    fireEvent.click(screen.getByRole('button', { name: 'Delete' }));
    await waitFor(() => expect(callsTo('delete_note')).toHaveLength(1));
    const order = ipc.calls.map((call) => call.cmd).filter((cmd) => cmd === 'update_note' || cmd === 'delete_note');
    expect(order).toEqual(['update_note', 'delete_note']);
  });
});

describe('the keyboard', () => {
  /** Checklist §3: ⌘Z with nothing of the sticky's to undo is not taken from the system. */
  it('lets ⌘Z fall through outside the editor, and the editor keeps its own', async () => {
    await mount(aNote({ body: '' }));
    const header = screen.getByLabelText('Sticky: Groceries');
    const outside = fireEvent.keyDown(header, { key: 'z', code: 'KeyZ', metaKey: true });
    expect(outside).toBe(true);
    const inside = fireEvent.keyDown(screen.getByLabelText('Note'), { key: 'z', code: 'KeyZ', metaKey: true });
    expect(inside).toBe(false);
  });

  it('⎋ in the editor puts the keyboard down and leaves the sticky open', async () => {
    const user = await mount(aNote({ body: '' }));
    await user.click(screen.getByLabelText('Note'));
    await user.keyboard('{Escape}');
    expect(callsTo('sticky_close')).toHaveLength(0);
    expect(screen.getByLabelText('Sticky: Groceries')).toHaveFocus();
  });

  it('opens a note with text on its read view, where a task is one click', async () => {
    const user = await mount(aNote({ body: '- [ ] milk\n- [ ] eggs' }));
    const milk = screen.getByRole('checkbox', { name: 'milk' });
    await user.click(milk);
    act(() => {
      window.dispatchEvent(new Event('blur'));
    });
    await waitFor(() => expect(callsTo('update_note').at(-1)!.args).toMatchObject({ body: '- [x] milk\n- [ ] eggs' }));
  });
});

describe('a note changed somewhere else', () => {
  /** Ask's "append to a note" writes the note directly; the sticky must not type over it. */
  it('is shown when the sticky comes back to the front, if nothing was touched here', async () => {
    await mount(aNote({ body: '' }));
    ipc.handlers.set('get_note', () => aNote({ body: 'bread', updatedAt: '2026-10-30T11:00:00.000Z' }));
    act(() => {
      window.dispatchEvent(new Event('focus'));
    });
    await waitFor(() => expect((screen.getByLabelText('Note') as HTMLTextAreaElement).value).toBe('bread'));
  });

  it('does not replace what was typed as the window came back', async () => {
    await mount(aNote({ body: '' }));
    const fresh = deferred<Note>();
    ipc.handlers.set('get_note', () => fresh.promise);
    act(() => {
      window.dispatchEvent(new Event('focus'));
    });
    const field = screen.getByLabelText('Note') as HTMLTextAreaElement;
    fireEvent.keyDown(field, { key: 'm', code: 'KeyM' });
    fireEvent.change(field, { target: { value: 'm' } });
    await act(async () => {
      fresh.resolve(aNote({ body: 'bread', updatedAt: '2026-10-30T11:00:00.000Z' }));
      await fresh.promise;
    });
    expect((screen.getByLabelText('Note') as HTMLTextAreaElement).value).toBe('m');
  });

  /**
   * A click is how a sticky is usually brought forward, and the window's `focus` arrives before
   * that click's `pointerdown` reaches the page. The click changes no text, so it must not cancel
   * the reread: if it did, the editor kept the old text and the next keystroke saved it over what
   * Ask had appended (re-check, 2026-10-30).
   */
  it('is shown when a click brought the sticky forward, and the next save keeps it', async () => {
    const user = await mount(aNote({ body: '' }));
    const fresh = deferred<Note>();
    ipc.handlers.set('get_note', () => fresh.promise);
    act(() => {
      window.dispatchEvent(new Event('focus'));
    });
    // The focusing click, before the reread has answered.
    fireEvent.pointerDown(screen.getByLabelText('Note'));
    fireEvent.mouseDown(screen.getByLabelText('Note'));
    await act(async () => {
      fresh.resolve(aNote({ body: 'bread', updatedAt: '2026-10-30T11:00:00.000Z' }));
      await fresh.promise;
    });
    await waitFor(() => expect((screen.getByLabelText('Note') as HTMLTextAreaElement).value).toBe('bread'));
    await user.type(screen.getByLabelText('Note'), ' and milk');
    act(() => {
      window.dispatchEvent(new Event('blur'));
    });
    await waitFor(() => expect(callsTo('update_note').at(-1)?.args).toMatchObject({ body: 'bread and milk' }));
  });
});

describe('a note another Mac changed', () => {
  const OTHER = '2026-10-30T11:00:00.000Z';

  /** The re-check's open item 2: sync rewrote this sticky's note, and the sticky must show it. */
  it('is shown at once when sync says so, with nothing typed here', async () => {
    await mount(aNote({ body: '' }));
    ipc.handlers.set('get_note', () => aNote({ body: 'bread', updatedAt: OTHER }));
    act(() => emit('sticky:note-changed', ID));
    await waitFor(() => expect((screen.getByLabelText('Note') as HTMLTextAreaElement).value).toBe('bread'));
  });

  it('is not this sticky’s business when it is another note', async () => {
    await mount(aNote({ body: '' }));
    ipc.handlers.set('get_note', () => aNote({ body: 'bread', updatedAt: OTHER }));
    act(() => emit('sticky:note-changed', 'some-other-note'));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(callsTo('get_note')).toHaveLength(0);
  });

  /** Typing here that the other Mac's edit overtook is refused and said — never replaced, never written over theirs. */
  it('with typing still to save, says the save lost the race and keeps the typing', async () => {
    const user = await mount(aNote({ body: '' }));
    ipc.handlers.set('update_note', () => ({ outcome: 'changed', note: aNote({ body: 'bread', updatedAt: OTHER }) }));
    ipc.handlers.set('get_note', () => aNote({ body: 'bread', updatedAt: OTHER }));
    const field = screen.getByLabelText('Note') as HTMLTextAreaElement;
    await user.type(field, 'milk');
    act(() => emit('sticky:note-changed', ID));
    expect(await screen.findByText(/“Groceries” was changed somewhere else after you started typing here/)).toBeInTheDocument();
    expect(field.value).toBe('milk');
    expect(callsTo('get_note')).toHaveLength(0);
  });

  it('shows a pin moved on another Mac without reopening the editor', async () => {
    await mount(aNote({ body: '' }));
    ipc.handlers.set('get_note', () => aNote({ body: '', pinned: true }));
    act(() => emit('sticky:note-changed', ID));
    expect(await screen.findByRole('button', { name: 'Unpin this note' })).toBeInTheDocument();
  });
});

// ── The re-check of st040 (PROBE-1, PROBE-2): a refused save and the window coming to the front ──
describe('a refused save when the sticky comes back to the front', () => {
  const OTHER = '2026-10-30T11:00:00.000Z';

  async function refused() {
    const user = await mount(aNote({ body: '' }));
    ipc.handlers.set('update_note', () => ({ outcome: 'changed', note: aNote({ body: 'bread', updatedAt: OTHER }) }));
    ipc.handlers.set('get_note', () => aNote({ body: 'bread', updatedAt: OTHER }));
    await user.type(screen.getByLabelText('Note'), 'milk');
    act(() => {
      window.dispatchEvent(new Event('blur'));
    });
    await screen.findByRole('button', { name: 'Keep mine' });
    return user;
  }

  async function turns() {
    for (let i = 0; i < 5; i += 1) {
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
    }
  }

  /** The click that brings the sticky forward to choose must not reread the note over the choice. */
  it('keeps the refused typing and its bar when the sticky is focused again (PROBE-1)', async () => {
    await refused();
    act(() => {
      window.dispatchEvent(new Event('focus'));
    });
    await turns();
    expect((screen.getByLabelText('Note') as HTMLTextAreaElement).value).toBe('milk');
    expect(screen.getByRole('button', { name: 'Keep mine' })).toBeInTheDocument();
  });

  it('keeps ⌘Z to the typing after “Use the other” when the sticky is focused again (PROBE-2)', async () => {
    const user = await refused();
    await user.click(screen.getByRole('button', { name: 'Use the other' }));
    await waitFor(() => expect((screen.getByLabelText('Note') as HTMLTextAreaElement).value).toBe('bread'));
    act(() => {
      window.dispatchEvent(new Event('blur'));
    });
    act(() => {
      window.dispatchEvent(new Event('focus'));
    });
    await turns();
    fireEvent.keyDown(screen.getByLabelText('Note'), { key: 'z', code: 'KeyZ', metaKey: true });
    await waitFor(() => expect((screen.getByLabelText('Note') as HTMLTextAreaElement).value).toBe('milk'));
  });

  it('does not reopen over a save still on its way, when sync says the note changed and the save is refused', async () => {
    // The sync path writes what is pending first; a save already sent is not pending. Its read of
    // the note waits in the notes queue behind that save — which the other Mac's change refuses —
    // and must not then reopen the editor over the refused typing and its bar.
    const user = await mount(aNote({ body: '' }));
    const held = deferred<unknown>();
    ipc.handlers.set('update_note', () => held.promise);
    ipc.handlers.set('get_note', () => aNote({ body: 'bread', updatedAt: OTHER }));
    await user.type(screen.getByLabelText('Note'), 'milk');
    act(() => {
      window.dispatchEvent(new Event('blur'));
    });
    await waitFor(() => expect(callsTo('update_note')).toHaveLength(1));
    act(() => emit('sticky:note-changed', ID));
    await turns();
    await act(async () => {
      held.resolve({ outcome: 'changed', note: aNote({ body: 'bread', updatedAt: OTHER }) });
      await held.promise;
    });
    await turns();
    expect(callsTo('get_note').length).toBeGreaterThan(0);
    expect(await screen.findByRole('button', { name: 'Keep mine' })).toBeInTheDocument();
    expect((screen.getByLabelText('Note') as HTMLTextAreaElement).value).toBe('milk');
  });

  it('does not reopen over typing that has not been saved yet, when the sticky is focused again', async () => {
    const user = await mount(aNote({ body: '' }));
    const held = deferred<unknown>();
    ipc.handlers.set('update_note', () => held.promise);
    ipc.handlers.set('get_note', () => aNote({ body: 'bread', updatedAt: OTHER }));
    await user.type(screen.getByLabelText('Note'), 'milk');
    act(() => {
      window.dispatchEvent(new Event('focus'));
    });
    await turns();
    expect((screen.getByLabelText('Note') as HTMLTextAreaElement).value).toBe('milk');
    // Answered, so the notes queue this file shares goes on.
    await act(async () => {
      held.resolve({ outcome: 'written', note: aNote({ body: 'milk', updatedAt: OTHER }) });
      await held.promise;
    });
  });
});

// ── The re-check of st040 (#2, #3, #7): the page is asked before its window goes ──
describe('asked before the window goes', () => {
  const OTHER = '2026-10-30T11:00:00.000Z';

  async function turns() {
    for (let i = 0; i < 5; i += 1) {
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
    }
  }

  it('closes when its note went on another Mac and it holds nothing', async () => {
    await mount(aNote({ body: '' }));
    act(() => emit('sticky:note-gone', { noteId: ID, reason: 'elsewhere' }));
    await waitFor(() => expect(callsTo('sticky_close')).toHaveLength(1));
  });

  it('stays, says so and offers both ways out when its note went on another Mac while it held typing', async () => {
    const user = await mount(aNote({ body: '' }));
    ipc.handlers.set('update_note', () => ({ outcome: 'changed', note: aNote({ body: 'bread', updatedAt: OTHER }) }));
    ipc.handlers.set('sticky_hold', () => null);
    await user.type(screen.getByLabelText('Note'), 'milk');
    act(() => {
      window.dispatchEvent(new Event('blur'));
    });
    await screen.findByRole('button', { name: 'Keep mine' });
    act(() => emit('sticky:note-gone', { noteId: ID, reason: 'elsewhere' }));
    expect(await screen.findByText('“Groceries” was deleted on another Mac. What you typed here is only in this sticky now.')).toBeInTheDocument();
    expect(callsTo('sticky_close')).toHaveLength(0);
    expect(callsTo('sticky_hold')).toEqual([{ cmd: 'sticky_hold', args: { noteId: ID } }]);
    await user.click(screen.getByRole('button', { name: 'Close' }));
    await waitFor(() => expect(callsTo('sticky_close')).toHaveLength(1));
  });

  it('says so, with the way to keep the words, when it cannot ask to be kept open', async () => {
    const user = await mount(aNote({ body: '' }));
    ipc.handlers.set('update_note', () => ({ outcome: 'changed', note: aNote({ body: 'bread', updatedAt: OTHER }) }));
    ipc.handlers.set('sticky_hold', () => {
      throw new Error('the stickies are not available');
    });
    await user.type(screen.getByLabelText('Note'), 'milk');
    act(() => {
      window.dispatchEvent(new Event('blur'));
    });
    await screen.findByRole('button', { name: 'Keep mine' });
    act(() => emit('sticky:note-gone', { noteId: ID, reason: 'elsewhere' }));
    await waitFor(() =>
      expect(screen.getAllByRole('alert').some((el) => el.textContent?.includes('may close by itself in a few seconds'))).toBe(true),
    );
    expect(screen.getByRole('button', { name: 'Keep as a new note' })).toBeInTheDocument();
  });

  it('answers a quit after writing what it holds', async () => {
    const user = await mount(aNote({ body: '' }));
    ipc.handlers.set('sticky_quit_answer', () => null);
    await user.type(screen.getByLabelText('Note'), 'tea');
    act(() => emit('sticky:quit-requested', { request: 7 }));
    await waitFor(() => expect(callsTo('sticky_quit_answer')).toHaveLength(1));
    expect(callsTo('sticky_quit_answer')[0]!.args).toEqual({ noteId: ID, request: 7, unsaved: null });
    const order = ipc.calls.map((call) => call.cmd).filter((cmd) => cmd === 'update_note' || cmd === 'sticky_quit_answer');
    expect(order).toEqual(['update_note', 'sticky_quit_answer']);
  });

  it('refuses a quit, saying why on the sticky, while it holds a refused save', async () => {
    const user = await mount(aNote({ body: '' }));
    ipc.handlers.set('update_note', () => ({ outcome: 'changed', note: aNote({ body: 'bread', updatedAt: OTHER }) }));
    ipc.handlers.set('sticky_quit_answer', () => null);
    await user.type(screen.getByLabelText('Note'), 'milk');
    act(() => {
      window.dispatchEvent(new Event('blur'));
    });
    await screen.findByRole('button', { name: 'Keep mine' });
    act(() => emit('sticky:quit-requested', { request: 8 }));
    await waitFor(() => expect(callsTo('sticky_quit_answer')).toHaveLength(1));
    expect(callsTo('sticky_quit_answer')[0]!.args.unsaved).toContain('“Groceries” was changed somewhere else');
    expect(screen.getAllByRole('alert').some((el) => el.textContent?.startsWith('Dibs did not quit — '))).toBe(true);
  });

  it('answers the hub’s Undo after writing what it holds, and refuses it when that fails', async () => {
    const user = await mount(aNote({ body: '' }));
    ipc.handlers.set('sticky_undo_answer', () => true);
    act(() => emit('sticky:undo-requested', { noteId: ID, request: 3 }));
    await waitFor(() => expect(callsTo('sticky_undo_answer')).toEqual([{ cmd: 'sticky_undo_answer', args: { request: 3, refusal: null } }]));
    ipc.handlers.set('update_note', () => {
      throw new Error('disk full');
    });
    await user.type(screen.getByLabelText('Note'), 'x');
    act(() => emit('sticky:undo-requested', { noteId: ID, request: 4 }));
    await waitFor(() => expect(callsTo('sticky_undo_answer')).toHaveLength(2));
    expect(callsTo('sticky_undo_answer')[1]!.args).toEqual({ request: 4, refusal: '“Groceries” was not taken back — Could not save this note: disk full.' });
    await turns();
  });
});

// ── The re-check of st040 (#9): a clip pasted from the hub goes into the sticky ──
describe('a clip pasted into the sticky', () => {
  it('goes in where the caret is, as an edit the editor saves and can undo', async () => {
    const user = await mount(aNote({ body: '' }));
    const field = screen.getByLabelText('Note') as HTMLTextAreaElement;
    await user.type(field, 'call  today');
    field.setSelectionRange(5, 5);
    act(() => emit('sticky:insert', { noteId: ID, text: 'the bank' }));
    await waitFor(() => expect((screen.getByLabelText('Note') as HTMLTextAreaElement).value).toBe('call the bank today'));
    act(() => {
      window.dispatchEvent(new Event('blur'));
    });
    await waitFor(() => expect(callsTo('update_note').at(-1)?.args).toMatchObject({ body: 'call the bank today' }));
    fireEvent.keyDown(screen.getByLabelText('Note'), { key: 'z', code: 'KeyZ', metaKey: true });
    await waitFor(() => expect((screen.getByLabelText('Note') as HTMLTextAreaElement).value).toBe('call  today'));
  });

  it('is another sticky’s business when it names another note', async () => {
    await mount(aNote({ body: '' }));
    act(() => emit('sticky:insert', { noteId: 'some-other-note', text: 'the bank' }));
    expect((screen.getByLabelText('Note') as HTMLTextAreaElement).value).toBe('');
  });
});

describe('a save that lost a race', () => {
  const OTHER = '2026-10-30T11:00:00.000Z';

  /** What Rust answers a save from an older copy: nothing written, and the note as it is now. */
  function theyWroteFirst() {
    ipc.handlers.set('update_note', () => ({ outcome: 'changed', note: aNote({ body: 'bread', updatedAt: OTHER }) }));
  }

  function blur() {
    act(() => {
      window.dispatchEvent(new Event('blur'));
    });
  }

  it('names the copy it started from, and each save the copy the last one stored', async () => {
    const user = await mount(aNote({ body: '' }));
    ipc.handlers.set('update_note', (args) => written(aNote({ body: String(args.body), updatedAt: `2026-10-30T10:00:0${callsTo('update_note').length}.000Z` })));
    await user.type(screen.getByLabelText('Note'), 'a');
    blur();
    await waitFor(() => expect(callsTo('update_note')).toHaveLength(1));
    await user.type(screen.getByLabelText('Note'), 'b');
    blur();
    await waitFor(() => expect(callsTo('update_note')).toHaveLength(2));
    expect(callsTo('update_note').map((call) => call.args.base)).toEqual(['2026-10-30T10:00:00.000Z', '2026-10-30T10:00:01.000Z']);
  });

  /**
   * The re-check's lost edit: a sticky and another writer of the same note, each saving the whole
   * note, and the later save silently undid the other's words. Refused now, said on the sticky,
   * naming the note, with the typing kept on screen and not sent again from the same copy.
   */
  it('says so on the sticky, keeps the typing, and does not send it again from the same copy', async () => {
    const user = await mount(aNote({ body: '' }));
    theyWroteFirst();
    const field = screen.getByLabelText('Note') as HTMLTextAreaElement;
    await user.type(field, 'milk');
    blur();
    const bar = await screen.findByText(/“Groceries” was changed somewhere else after you started typing here/);
    expect(bar.closest('[role="alert"]')).not.toBeNull();
    expect(field.value).toBe('milk');
    const sent = callsTo('update_note').length;
    await user.type(field, ' and eggs');
    blur();
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(callsTo('update_note')).toHaveLength(sent);
    // Closing does not throw the typing away either: the sticky stays, and says why.
    await user.click(screen.getByRole('button', { name: 'Close sticky' }));
    await waitFor(() => expect(screen.getAllByRole('alert').some((el) => el.textContent?.includes('The sticky stayed open'))).toBe(true));
    expect(callsTo('sticky_close')).toHaveLength(0);
  });

  it('“Keep mine” writes the typing over the other change, from the copy now stored', async () => {
    const user = await mount(aNote({ body: '' }));
    theyWroteFirst();
    await user.type(screen.getByLabelText('Note'), 'milk');
    blur();
    await screen.findByRole('button', { name: 'Keep mine' });
    ipc.handlers.set('update_note', (args) => written(aNote({ body: String(args.body), updatedAt: '2026-10-30T12:00:00.000Z' })));
    const keep = screen.getByRole('button', { name: 'Keep mine' });
    fireEvent.click(keep);
    fireEvent.click(keep);
    await waitFor(() => expect(callsTo('update_note').at(-1)?.args).toMatchObject({ body: 'milk', base: OTHER }));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    // One save for a double-click, and the bar is gone.
    expect(callsTo('update_note').filter((call) => call.args.base === OTHER)).toHaveLength(1);
    expect(screen.queryByRole('button', { name: 'Keep mine' })).not.toBeInTheDocument();
  });

  it('“Use the other” shows it without saving, and ⌘Z brings the typing back', async () => {
    const user = await mount(aNote({ body: '' }));
    theyWroteFirst();
    const field = screen.getByLabelText('Note') as HTMLTextAreaElement;
    await user.type(field, 'milk');
    blur();
    await screen.findByRole('button', { name: 'Use the other' });
    const sent = callsTo('update_note').length;
    await user.click(screen.getByRole('button', { name: 'Use the other' }));
    await waitFor(() => expect((screen.getByLabelText('Note') as HTMLTextAreaElement).value).toBe('bread'));
    blur();
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(callsTo('update_note')).toHaveLength(sent);
    const shown = screen.getByLabelText('Note') as HTMLTextAreaElement;
    fireEvent.keyDown(shown, { key: 'z', code: 'KeyZ', metaKey: true });
    await waitFor(() => expect((screen.getByLabelText('Note') as HTMLTextAreaElement).value).toBe('milk'));
  });
});

describe('copying out of a sticky', () => {
  it('copies the selection as Dibs’s own write, so it is not recorded as a clip', async () => {
    await mount(aNote({ body: '' }));
    const field = screen.getByLabelText('Note') as HTMLTextAreaElement;
    fireEvent.change(field, { target: { value: 'call the bank' } });
    field.focus();
    field.setSelectionRange(5, 8);
    const proceeded = fireEvent.copy(field);
    expect(proceeded).toBe(false);
    expect(callsTo('copy_text')).toEqual([{ cmd: 'copy_text', args: { text: 'the' } }]);
  });

  it('cuts through the editor, so the text goes and the save follows', async () => {
    await mount(aNote({ body: '' }));
    const field = screen.getByLabelText('Note') as HTMLTextAreaElement;
    fireEvent.change(field, { target: { value: 'call the bank' } });
    field.focus();
    field.setSelectionRange(4, 8);
    fireEvent.cut(field);
    expect(callsTo('copy_text').at(-1)!.args).toEqual({ text: ' the' });
    expect(field.value).toBe('call bank');
    act(() => {
      window.dispatchEvent(new Event('blur'));
    });
    await waitFor(() => expect(callsTo('update_note').at(-1)!.args).toMatchObject({ body: 'call bank' }));
  });

  it('leaves an empty selection to the system', async () => {
    await mount(aNote({ body: 'x' }));
    const proceeded = fireEvent.copy(screen.getByLabelText('Sticky: Groceries'));
    expect(proceeded).toBe(true);
    expect(callsTo('copy_text')).toHaveLength(0);
  });
});
