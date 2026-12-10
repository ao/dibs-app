/**
 * How much one ⌘Z takes back.
 *
 * That is a *feel* question, which is exactly why it is pinned here rather than checked by
 * looking at the screen: an undo that takes back one letter and an undo that takes back the
 * whole note are equally broken, and both look fine in a screenshot. Every test below names
 * a seam and asserts that one press stops there.
 *
 * Timestamps are passed in rather than read from a clock, so the pause seam is a number in a
 * test instead of a `setTimeout` and a flake.
 */
import { describe, expect, it } from 'vitest';
import {
  COALESCE_MAX_EDIT,
  COALESCE_MS,
  HISTORY_CHAR_BUDGET,
  HISTORY_ENTRY_LIMIT,
  canRedo,
  canUndo,
  currentSnapshot,
  newHistory,
  recordEdit,
  recordStep,
  redo,
  undo,
  type NoteField,
  type NoteHistory,
  type NoteSnapshot,
} from './noteHistory';

function snap(
  body: string,
  caret: number = body.length,
  field: NoteField = 'body',
  title = '',
): NoteSnapshot {
  return { title, body, field, start: caret, end: caret };
}

/** Type `text` one character at a time onto the end of the body, 20ms apart. */
function typeOut(history: NoteHistory, text: string, from = 0): NoteHistory {
  let out = history;
  let body = currentSnapshot(history).body;
  for (let i = 0; i < text.length; i += 1) {
    body += text.charAt(i);
    out = recordEdit(out, snap(body), from + (i + 1) * 20);
  }
  return out;
}

function bodyAfterUndo(history: NoteHistory): string | null {
  const moved = undo(history);
  return moved === null ? null : moved.snapshot.body;
}

describe('a run of typing', () => {
  it('is taken back by one press, not one press per letter', () => {
    // The whole point of coalescing. Without it, ⌘Z on a sentence is forty presses and
    // nobody uses it.
    const history = typeOut(newHistory(snap('')), 'deploy at four');
    expect(bodyAfterUndo(history)).toBe('');
  });

  it('is ended by a pause, so two thoughts are two presses', () => {
    const first = typeOut(newHistory(snap('')), 'deploy');
    const second = typeOut(first, ' at four', COALESCE_MS * 3);
    expect(bodyAfterUndo(second)).toBe('deploy');
  });

  it('is ended by a newline, because a paragraph is the unit people expect', () => {
    const first = typeOut(newHistory(snap('')), 'one');
    const second = typeOut(first, '\ntwo', 60);
    expect(bodyAfterUndo(second)).toBe('one');
  });

  it('is ended by a paste, so one gesture is one press', () => {
    // A single change larger than a keystroke run: a paste, a drag, or a cut.
    const typed = typeOut(newHistory(snap('')), 'note: ');
    const pasted = recordEdit(typed, snap(`note: ${'x'.repeat(COALESCE_MAX_EDIT + 1)}`), 200);
    expect(bodyAfterUndo(pasted)).toBe('note: ');
  });

  it('is ended when typing turns into deleting', () => {
    // The regression this catches: without a direction check, ⌫ folds into the run that
    // typed the text, so one ⌘Z both restores the letter and retypes the word.
    const typed = typeOut(newHistory(snap('')), 'abcd');
    const backspaced = recordEdit(typed, snap('abc'), 120);
    expect(bodyAfterUndo(backspaced)).toBe('abcd');
  });

  it('keeps a run of deletions together', () => {
    // ⌫ held down is one gesture, so it is one entry — and the caret moving backwards over
    // what it removed is what the contiguity check has to allow.
    let history = newHistory(snap('abcdef'));
    history = recordEdit(history, snap('abcde'), 20);
    history = recordEdit(history, snap('abcd'), 40);
    history = recordEdit(history, snap('abc'), 60);
    expect(bodyAfterUndo(history)).toBe('abcdef');
  });

  it('is ended when the caret jumps somewhere else', () => {
    // Click elsewhere, type: two edits in two places must not come back together, or ⌘Z
    // changes text the user is not looking at.
    const typed = typeOut(newHistory(snap('')), 'world');
    const elsewhere = recordEdit(typed, snap('Xworld', 1), 120);
    expect(bodyAfterUndo(elsewhere)).toBe('world');
  });

  it('is ended by moving between the title and the body', () => {
    const typed = typeOut(newHistory(snap('')), 'body text');
    const named = recordEdit(
      typed,
      { title: 'N', body: 'body text', field: 'title', start: 1, end: 1 },
      120,
    );
    const moved = undo(named);
    expect(moved?.snapshot.title).toBe('');
    expect(moved?.snapshot.body).toBe('body text');
  });
});

describe('undo and redo', () => {
  it('brings the caret back with the text', () => {
    // An undo that restores the words but drops the caret to the end of the note leaves the
    // user hunting for where they were, which is most of what makes undo feel broken.
    const history = recordStep(newHistory(snap('one two', 3)), snap('one three', 9), 100);
    expect(undo(history)?.snapshot).toMatchObject({ body: 'one two', start: 3, field: 'body' });
  });

  it('redo returns exactly what undo took back', () => {
    const typed = typeOut(newHistory(snap('')), 'hello');
    const back = undo(typed)!;
    expect(canRedo(back.history)).toBe(true);
    expect(redo(back.history)?.snapshot.body).toBe('hello');
  });

  it('stops at the note as it was opened rather than past it', () => {
    // The oldest entry is the note on arrival, so ⌘Z can always get there and never
    // further — an editor that undoes into someone else's text is worse than one that stops.
    const history = typeOut(newHistory(snap('kept')), '!');
    const back = undo(history)!;
    expect(back.snapshot.body).toBe('kept');
    expect(canUndo(back.history)).toBe(false);
    expect(undo(back.history)).toBeNull();
  });

  it('does not let typing overwrite the state an undo just restored', () => {
    // The regression: if a keystroke after ⌘Z joined the run it undid, the undo would be
    // eaten by the next character and ⌘Z would appear not to work at all.
    const typed = typeOut(newHistory(snap('')), 'abc');
    const back = undo(typed)!;
    const retyped = recordEdit(back.history, snap('x'), 80);
    expect(bodyAfterUndo(retyped)).toBe('');
  });

  it('discards the redo branch once something else is typed', () => {
    const typed = typeOut(newHistory(snap('')), 'abc');
    const back = undo(typed)!;
    const diverged = recordStep(back.history, snap('zzz'), 500);
    expect(canRedo(diverged)).toBe(false);
  });

  it('ignores a change that only moved the selection', () => {
    // Moving the caret is not something ⌘Z should have an opinion about, and recording it
    // would spend the ring on nothing.
    const history = newHistory(snap('same', 0));
    expect(recordEdit(history, snap('same', 4), 500)).toBe(history);
  });
});

describe('an edit the editor made itself', () => {
  it('is always its own entry, so one press undoes exactly one toggle', () => {
    // A task toggle folded into the typing around it would make ⌘Z take back a checkbox and
    // a sentence together.
    const typed = typeOut(newHistory(snap('')), 'buy milk');
    const toggled = recordStep(typed, snap('- [ ] buy milk', 14), typed.at + 10);
    expect(bodyAfterUndo(toggled)).toBe('buy milk');
  });

  it('closes the run, so typing after it does not absorb it', () => {
    const toggled = recordStep(newHistory(snap('x')), snap('- [ ] x'), 10);
    const typed = recordEdit(toggled, snap('- [ ] xy'), 20);
    expect(bodyAfterUndo(typed)).toBe('- [ ] x');
  });
});

describe('the ring is bounded', () => {
  it('stops growing in entries, because a session is long', () => {
    let history = newHistory(snap('0'));
    for (let i = 1; i < HISTORY_ENTRY_LIMIT * 2; i += 1) {
      history = recordStep(history, snap(String(i)), i * 1000);
    }
    expect(history.entries).toHaveLength(HISTORY_ENTRY_LIMIT);
    // Still pointing at the newest state, which is the invariant the trim must not break.
    expect(currentSnapshot(history).body).toBe(String(HISTORY_ENTRY_LIMIT * 2 - 1));
  });

  it('stops growing in characters, because a long note is where this leaks', () => {
    // 100 entries of a 100 KB note is 20 MB held for as long as the panel lives. An entry
    // count alone does not bound bytes, which is why there are two ceilings.
    const big = 'x'.repeat(HISTORY_CHAR_BUDGET / 2);
    let history = newHistory(snap(`${big}a`));
    history = recordStep(history, snap(`${big}b`), 10);
    history = recordStep(history, snap(`${big}c`), 20);
    history = recordStep(history, snap(`${big}d`), 30);
    expect(history.entries.length).toBeLessThan(4);
    expect(currentSnapshot(history).body.endsWith('d')).toBe(true);
  });

  it('never trims below one undo, even for a note bigger than the whole budget', () => {
    // Turning undo *off* for a long note would be a worse answer to the memory question than
    // keeping two snapshots of it.
    const huge = 'y'.repeat(HISTORY_CHAR_BUDGET + 1);
    let history = newHistory(snap(`${huge}1`));
    history = recordStep(history, snap(`${huge}2`), 10);
    history = recordStep(history, snap(`${huge}3`), 20);
    expect(history.entries).toHaveLength(2);
    expect(undo(history)?.snapshot.body).toBe(`${huge}2`);
  });
});
