/**
 * ⌘Y's delete: the user's own delete chord (`hotkey.delete`, ⌥⌫ as shipped) on a row, with the
 * search field empty, asks in the footer, and ↵ deletes — for good, which the footer says
 * (AGENTS.md §1.2). Not a second ⌥⌫: that is the field's own word-delete, and two of them in a
 * row is an edit, not a yes (REVIEW I2). Each test names a way a delete could happen that the user
 * did not mean.
 */
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { HistoryPanel } from './HistoryPanel';
import { DESTRUCTIVE_CONFIRMATION_MIN_AGE_MS } from '../../ui/DestructiveConfirmation';
import { listConversations } from './askIpc';
import { RECENTS } from './testing';
import type { ConversationSummary } from './types';

vi.mock('./askIpc', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./askIpc')>()),
  listConversations: vi.fn(async () => []),
}));

const OPTION_DELETE = 'Alt+Backspace';
/** The footer as it reads: its sentence is split across `<kbd>`s. */
const footer = (): string => document.querySelector('.ask-overlay-footer')?.textContent ?? '';
const ARMED = /Press ↵ to delete “Why is my NSPanel stealing focus\?” and its 2 messages\. This cannot be undone\./;

function renderPanel(
  overrides: Partial<{ deleteAccel: string | null; onDelete: (row: ConversationSummary) => Promise<boolean> }> = {},
) {
  const onDelete = vi.fn(overrides.onDelete ?? (async () => true));
  const onResume = vi.fn();
  render(
    <HistoryPanel
      initial={RECENTS}
      onResume={onResume}
      deleteAccel={'deleteAccel' in overrides ? (overrides.deleteAccel ?? null) : OPTION_DELETE}
      onDelete={onDelete}
    />,
  );
  const field = screen.getByLabelText('Search conversations…');
  /** ⌥⌫, or the chord `init` makes. `true` when the field may have it (not cancelled). */
  const press = (init: Partial<KeyboardEventInit> & { keyCode?: number } = {}) =>
    fireEvent.keyDown(field, { key: 'Backspace', code: 'Backspace', altKey: true, ...init });
  const enter = (init: Partial<KeyboardEventInit> & { keyCode?: number } = {}) =>
    fireEvent.keyDown(field, { key: 'Enter', code: 'Enter', ...init });
  const decidedEnter = () => {
    const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter', code: 'Enter' });
    Object.defineProperty(event, 'timeStamp', {
      value: performance.now() + DESTRUCTIVE_CONFIRMATION_MIN_AGE_MS,
    });
    return fireEvent(field, event);
  };
  return { field, press, enter, decidedEnter, onDelete, onResume };
}

describe('⌘Y’s delete', () => {
  it('the delete chord asks, and ↵ deletes', async () => {
    const { field, press, decidedEnter, onDelete, onResume } = renderPanel();
    expect(footer()).toMatch(/⌥⌫ delete/);

    press();
    expect(onDelete).not.toHaveBeenCalled();
    expect(footer()).toMatch(ARMED);

    // The ⌥ held for another press, and the press itself, are not a yes.
    fireEvent.keyDown(field, { key: 'Alt', code: 'AltLeft', altKey: true });
    press();
    expect(onDelete).not.toHaveBeenCalled();
    expect(footer()).toMatch(ARMED);

    decidedEnter();
    expect(onDelete).toHaveBeenCalledTimes(1);
    expect(onDelete.mock.calls[0]![0].id).toBe('conv-archive');
    // The ↵ was the delete's, not the list's: nothing was resumed.
    expect(onResume).not.toHaveBeenCalled();
    await waitFor(() => expect(footer()).toMatch(/^1 conversation\b/));
  });

  it('two ⌥⌫ with a query typed edit the query and delete nothing', () => {
    // The review's case: deleting two words of a search is the field's, and must stay so.
    const { field, press, onDelete } = renderPanel();
    fireEvent.change(field, { target: { value: 'nspanel focus' } });
    expect(footer()).not.toMatch(/delete/);

    expect(press()).toBe(true);
    expect(press()).toBe(true);
    expect(onDelete).not.toHaveBeenCalled();
    expect(footer()).not.toMatch(/again|to delete/);
  });

  it('a ⌥⌫ that just emptied the field is followed by one that asks nothing', () => {
    // REREVIEW N2: type "nspanel", ⌥⌫ deletes the word, a second ⌥⌫ from habit armed the top row,
    // and the ↵ meant to open it deleted it. The chord asks only if the field was already empty at
    // the key before it — and the ⌥ pressed again for it is not a key that counts.
    const { field, press, enter, onDelete, onResume } = renderPanel();
    fireEvent.change(field, { target: { value: 'nspanel' } });
    expect(press()).toBe(true);
    // The field's own word-delete, which jsdom does not perform.
    fireEvent.change(field, { target: { value: '' } });
    fireEvent.keyDown(field, { key: 'Alt', code: 'AltLeft', altKey: true });

    expect(press()).toBe(true);
    expect(footer()).not.toMatch(/to delete/);
    enter();
    expect(onDelete).not.toHaveBeenCalled();
    expect(onResume).toHaveBeenCalledWith('conv-archive');
  });

  it('the delete hint shows only where the next ⌥⌫ would ask', () => {
    // REREVIEW2 N11: right after a ⌥⌫ emptied the field the footer offered "⌥⌫ delete", and the
    // press it invited did nothing (AGENTS.md §1.1: a hint naming a chord that cannot act).
    const { field, press } = renderPanel();
    expect(footer()).toMatch(/⌥⌫ delete/);
    fireEvent.change(field, { target: { value: 'nspanel' } });
    press();
    fireEvent.change(field, { target: { value: '' } });
    expect(footer()).not.toMatch(/⌥⌫ delete/);

    press();
    expect(footer()).toMatch(/⌥⌫ delete/);
    press();
    expect(footer()).toMatch(ARMED);
  });

  it('the next ⌥⌫ on an empty field asks as before', () => {
    const { field, press } = renderPanel();
    fireEvent.change(field, { target: { value: 'n' } });
    press();
    fireEvent.change(field, { target: { value: '' } });
    press();
    press();
    expect(footer()).toMatch(ARMED);
  });

  it('moving the selection takes the question back', () => {
    const { field, press, enter, onDelete, onResume } = renderPanel();
    press();
    fireEvent.keyDown(field, { key: 'ArrowDown', code: 'ArrowDown' });
    expect(footer()).not.toMatch(ARMED);

    fireEvent.keyDown(field, { key: 'ArrowUp', code: 'ArrowUp' });
    enter();
    expect(onDelete).not.toHaveBeenCalled();
    expect(onResume).toHaveBeenCalledWith('conv-archive');
  });

  it('typing takes the question back', () => {
    const { field, press, enter, onDelete } = renderPanel();
    press();
    fireEvent.change(field, { target: { value: 'n' } });
    fireEvent.change(field, { target: { value: '' } });
    expect(footer()).not.toMatch(ARMED);
    enter();
    expect(onDelete).not.toHaveBeenCalled();
  });

  it('⎋ takes the question back and leaves the list open', () => {
    // Cancelled, so the panel's own ⎋ (close the sheet) does not also run.
    const { field, press, enter, onDelete } = renderPanel();
    press();
    expect(fireEvent.keyDown(field, { key: 'Escape', code: 'Escape' })).toBe(false);
    expect(footer()).not.toMatch(ARMED);
    enter();
    expect(onDelete).not.toHaveBeenCalled();
  });

  it('a held delete chord asks and deletes nothing', () => {
    const { press, onDelete } = renderPanel();
    press();
    press({ repeat: true });
    press({ repeat: true });
    expect(onDelete).not.toHaveBeenCalled();
    expect(footer()).toMatch(ARMED);
  });

  it('↵ pressed again while the delete is in flight deletes nothing more', async () => {
    let finish: (gone: boolean) => void = () => {};
    const { press, enter, decidedEnter, onDelete, onResume } = renderPanel({
      onDelete: () => new Promise<boolean>((resolve) => (finish = resolve)),
    });
    press();
    await act(async () => {});
    decidedEnter();
    enter();
    enter({ repeat: true });
    expect(onDelete).toHaveBeenCalledTimes(1);
    expect(onResume).not.toHaveBeenCalled();
    await act(async () => finish(true));
    await waitFor(() => expect(footer()).toMatch(/^1 conversation\b/));
  });

  it('with no delete chord there is no hint and no delete', () => {
    const { press, onDelete } = renderPanel({ deleteAccel: null });
    expect(footer()).not.toMatch(/delete/);
    press();
    press();
    expect(onDelete).not.toHaveBeenCalled();
  });

  it('a delete chord with no ⌘, ⌃ or ⌥ is left to the search field', () => {
    // ⌫ alone is how a search is corrected; ⌘Y taking it would make the field uneditable.
    const { press, onDelete } = renderPanel({ deleteAccel: 'Backspace' });
    expect(footer()).not.toMatch(/delete/);
    expect(press({ altKey: false })).toBe(true);
    expect(onDelete).not.toHaveBeenCalled();
  });

  it('a delete chord or a ↵ the input method took is the input method’s', () => {
    // ⌃ is the one modifier an input method can claim (Kotoeri's ⌃J ⌃K ⌃L ⌃;): a ⌃⌫ it handled
    // arrives stamped 229. So does the ↵ that accepts a candidate, after `compositionend`.
    const { press, enter, onDelete } = renderPanel({ deleteAccel: 'Ctrl+Backspace' });
    press({ altKey: false, ctrlKey: true, keyCode: 229 });
    expect(footer()).not.toMatch(/to delete/);

    press({ altKey: false, ctrlKey: true });
    enter({ keyCode: 229 });
    expect(onDelete).not.toHaveBeenCalled();
  });
});


describe('a conversation search failure', () => {
  it('says why and its Retry control searches again', async () => {
    // “Conversation history is unavailable” gave neither the backend's useful reason nor a way
    // out. Because the field already held the failed query, changing it just to trigger another
    // request was a hidden workaround rather than a recovery path.
    vi.useFakeTimers();
    try {
      vi.mocked(listConversations)
        .mockRejectedValueOnce(new Error('database is locked'))
        .mockResolvedValueOnce([]);
      const { field } = renderPanel();
      fireEvent.change(field, { target: { value: 'focus' } });
      expect(screen.getByText('Searching…')).toBeInTheDocument();
      expect(screen.queryByText('Why is my NSPanel stealing focus?')).toBeNull();
      await act(async () => {
        await vi.advanceTimersByTimeAsync(100);
      });

      const alert = screen.getByRole('alert');
      expect(alert).toHaveTextContent('Could not search conversations: database is locked');
      fireEvent.click(screen.getByRole('button', { name: 'Retry search' }));
      await act(async () => {
        await vi.advanceTimersByTimeAsync(100);
      });

      expect(listConversations).toHaveBeenCalledTimes(2);
      expect(listConversations).toHaveBeenLastCalledWith('focus', 60);
      expect(screen.queryByRole('alert')).toBeNull();
      expect(screen.getByText('No conversation matches that.')).toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });
});
