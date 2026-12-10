import { describe, expect, it } from 'vitest';
import type { DeleteOutcome } from '@dibs/api';
import { makeClip } from './testing';
import {
  clearHorizon,
  clearedMessage,
  deletedHint,
  deletedMessage,
  erasedMessage,
  forgetFinishedMessage,
  isUndoChord,
  offersUndo,
  placementOf,
  reinsert,
  restoredMessage,
  undoRoute,
  type Placement,
} from './undoDelete';

const outcome = (removed: number, recoverable: number, keepDays = 7): DeleteOutcome => ({
  removed,
  recoverable,
  keepDays,
});

describe('who gets ⌘Z', () => {
  it('puts a clip back when a delete was the last thing the user did, whatever the field holds', () => {
    // The delete is the newer action, so it is what undo undoes — even over a filtered list,
    // which is exactly where a user deletes the wrong row.
    expect(undoRoute({ fieldHasText: true, deletedSinceTyping: true })).toBe('restore');
    expect(undoRoute({ fieldHasText: false, deletedSinceTyping: true })).toBe('restore');
  });

  it('leaves ⌘Z to a non-empty search field when typing was the last thing the user did', () => {
    // Stealing the field's text undo would be a regression in the one control the panel is.
    expect(undoRoute({ fieldHasText: true, deletedSinceTyping: false })).toBe('field');
  });

  it('puts a clip back from an empty field, which has nothing of its own the user can see', () => {
    expect(undoRoute({ fieldHasText: false, deletedSinceTyping: false })).toBe('restore');
  });

  it('is ⌘Z and only ⌘Z — redo and the other modifiers stay the field’s', () => {
    const z = { key: 'z', metaKey: true, ctrlKey: false, altKey: false, shiftKey: false };
    expect(isUndoChord(z)).toBe(true);
    expect(isUndoChord({ ...z, key: 'Z', shiftKey: true })).toBe(false);
    expect(isUndoChord({ ...z, altKey: true })).toBe(false);
    expect(isUndoChord({ ...z, ctrlKey: true })).toBe(false);
    expect(isUndoChord({ ...z, metaKey: false })).toBe(false);
    expect(isUndoChord({ ...z, key: 'x' })).toBe(false);
  });

  it('is the key labelled Z on a Latin layout, wherever that key is', () => {
    // AZERTY puts Z where QWERTY has W, so the labelled Z reports `code: 'KeyW'`. Matching the
    // position would put Dibs's undo on the key labelled W. Dvorak's Z sits on QWERTY's `/`,
    // and the key in the Z position types `;` there — ⌘; is not undo.
    const at = (key: string, code: string) =>
      isUndoChord({ key, code, metaKey: true, ctrlKey: false, altKey: false, shiftKey: false });
    expect(at('z', 'KeyW')).toBe(true); // AZERTY's Z
    expect(at('w', 'KeyZ')).toBe(false); // AZERTY's W, in the Z position
    expect(at('z', 'Slash')).toBe(true); // Dvorak's Z
    expect(at(';', 'KeyZ')).toBe(false); // Dvorak's ;, in the Z position
  });

  it('is the Z position on a layout with no Latin letters, where WebKit reports the layout’s own', () => {
    // Russian and Ukrainian type я, Greek ζ, Hebrew ז in the Z position. A character match
    // alone never fired there, so ⌘Z never restored anything on those layouts.
    const at = (key: string, code: string) =>
      isUndoChord({ key, code, metaKey: true, ctrlKey: false, altKey: false, shiftKey: false });
    expect(at('я', 'KeyZ')).toBe(true);
    expect(at('ζ', 'KeyZ')).toBe(true);
    expect(at('ז', 'KeyZ')).toBe(true);
    expect(at('ч', 'KeyX')).toBe(false); // the Russian letter in the X position is not undo
  });

  it('is never claimed while an input method is composing', () => {
    // The candidate window owns the keyboard; WebKit reports a key it took as keyCode 229.
    const z = { key: 'z', metaKey: true, ctrlKey: false, altKey: false, shiftKey: false };
    expect(isUndoChord({ ...z, isComposing: true })).toBe(false);
    expect(isUndoChord({ ...z, keyCode: 229 })).toBe(false);
    expect(isUndoChord({ ...z, isComposing: false, keyCode: 90 })).toBe(true);
  });
});

describe('what the toast says', () => {
  it('names ⌘Z and the window for a clip that can come back', () => {
    expect(deletedMessage(outcome(1, 1))).toBe('Deleted. ⌘Z puts it back for 7 days.');
    expect(deletedMessage(outcome(1, 1, 1))).toBe('Deleted. ⌘Z puts it back for 1 day.');
    expect(offersUndo(outcome(1, 1))).toBe(true);
  });

  it('never promises an undo for a hidden clip, which is erased at once', () => {
    // The one lie this feature could tell: "⌘Z puts it back" over a credential that is gone.
    const message = deletedMessage(outcome(1, 0));
    expect(message).not.toContain('⌘Z');
    expect(message).toContain('for good');
    expect(offersUndo(outcome(1, 0))).toBe(false);
  });

  it('says how many a clear took and how many of them can come back', () => {
    expect(clearedMessage(outcome(993, 993))).toBe('Cleared 993 clips. ⌘Z puts them back for 7 days.');
    expect(clearedMessage(outcome(999, 997, 30))).toBe(
      'Cleared 999 clips. ⌘Z puts them back for 30 days; 2 hidden clips went for good.',
    );
    expect(clearedMessage(outcome(1, 0))).not.toContain('⌘Z');
    expect(clearedMessage(outcome(0, 0))).toBe('Nothing to clear.');
  });

  it('reports an undo with nothing to undo instead of doing nothing', () => {
    expect(restoredMessage({ restored: [], restoredCount: 0, stillHeld: 0, keepDays: 7, evicted: 0, earlierDeleteAt: null })).toBe(
      'Nothing deleted to put back.',
    );
    expect(restoredMessage({ restored: [makeClip(), makeClip()], restoredCount: 2, stillHeld: 0, keepDays: 7, evicted: 0, earlierDeleteAt: null })).toBe(
      'Put back 2 clips.',
    );
  });

  it('counts a ⌘Z of more than a page by its count, which is all the reply carries', () => {
    // `store::trash::UNDO_PAGE`: a Clear of 3,000 put back answers with the count and no clips,
    // and the toast must still say 3,000 came back, not that nothing did.
    expect(restoredMessage({ restored: [], restoredCount: 3000, stillHeld: 0, keepDays: 7, evicted: 0, earlierDeleteAt: null })).toMatch(
      /^Put back 3,?000 clips\.$/,
    );
  });

  it('says how many stayed deleted past the history’s limits, where the limits are, and for how long', () => {
    // The store left them held rather than let the next copy erase them; a toast that only
    // said "Put back 1 clip." would leave the user believing the rest had come back too.
    const some = restoredMessage({ restored: [makeClip()], restoredCount: 1, stillHeld: 798, keepDays: 7, evicted: 0, earlierDeleteAt: null });
    expect(some).toContain('Put back 1 clip.');
    expect(some).toContain('798 more');
    expect(some).toContain('Settings › Storage');
    expect(some).toContain('7 days');
    const none = restoredMessage({ restored: [], restoredCount: 0, stillHeld: 3, keepDays: 30, evicted: 0, earlierDeleteAt: null });
    expect(none).toMatch(/^Nothing put back: 3 clips/);
    expect(none).toContain('30 days');
    expect(none).toContain('press ⌘Z again');
  });

  it('says when the history’s oldest clip made room for the one put back', () => {
    // A full history: putting back the newest clip it lost evicts its oldest, as it would
    // have without the delete. A row leaving the list as ⌘Z lands must not be a mystery.
    expect(restoredMessage({ restored: [makeClip()], restoredCount: 1, stillHeld: 0, keepDays: 7, evicted: 1, earlierDeleteAt: null })).toBe(
      "Put back 1 clip. The history's oldest clip made room, as without the delete.",
    );
    expect(restoredMessage({ restored: [makeClip()], restoredCount: 1, stillHeld: 0, keepDays: 7, evicted: 3, earlierDeleteAt: null })).toContain(
      'oldest 3 clips made room',
    );
  });

  it('says which delete came back when the latest had nothing that fits', () => {
    // A days-old "Clear everything" coming back must not read as the last ⌥⌫.
    const twoDaysAgo = new Date(Date.now() - 2 * 86_400_000).toISOString();
    const message = restoredMessage({
      restored: [makeClip(), makeClip()],
      restoredCount: 2,
      stillHeld: 1,
      keepDays: 7,
      evicted: 0,
      earlierDeleteAt: twoDaysAgo,
    });
    expect(message).toMatch(/^Put back 2 clips from an earlier delete \(2d ago\)/);
    expect(message).toContain("the latest would go past the history's limits");
  });

  it('says an erase is for good, and says so when there was nothing to erase', () => {
    expect(erasedMessage(12)).toBe('Erased 12 clips for good.');
    expect(erasedMessage(0)).toBe('Nothing to erase.');
  });

  it('draws the footer’s reminder only while the window holds something', () => {
    // No number: one press puts back one delete, not the whole window.
    expect(deletedHint(3)).toBe('put back the last delete');
    expect(deletedHint(0)).toBe('');
  });

  it('states the clear sheet’s horizon from the setting, not from the copy', () => {
    // DIBS-099 criterion 12's third clause: a hard-coded "7 days" passes at 7 and lies at 30.
    expect(clearHorizon(7)).toContain('7 days');
    expect(clearHorizon(30)).toContain('30 days');
    expect(clearHorizon(30)).not.toContain('cannot be undone');
  });
});

describe('putting a row back where it was', () => {
  const [a, b, c, d] = [makeClip({ id: 'a' }), makeClip({ id: 'b' }), makeClip({ id: 'c' }), makeClip({ id: 'd' })];
  const ids = (list: readonly { id: string }[] | null) => list?.map((x) => x.id) ?? null;
  const placed = (entries: [string, Placement][]) => new Map(entries);

  it('restores a clip between the same two neighbours it was deleted from', () => {
    const at = placementOf([a, b, c], 'b', '', 1)!;
    expect(ids(reinsert([a, c], [b], placed([['b', at]]), ''))).toEqual(['a', 'b', 'c']);
  });

  it('still lands beside its neighbour when a new copy arrived at the top meanwhile', () => {
    // An index alone would put it back one row low.
    const at = placementOf([a, b, c], 'b', '', 1)!;
    expect(ids(reinsert([d, a, c], [b], placed([['b', at]]), ''))).toEqual(['d', 'a', 'b', 'c']);
  });

  it('lands under the clip above it when the clip below it has gone for good meanwhile', () => {
    // The upper neighbour is tried first, and here it is the only anchor left: an index alone
    // would put `b` above `a`, because a new copy pushed everything down a row.
    const at = placementOf([a, b, c], 'b', '', 1)!;
    expect(ids(reinsert([d, a], [b], placed([['b', at]]), ''))).toEqual(['d', 'a', 'b']);
  });

  it('puts the first row back above the row that followed it', () => {
    const at = placementOf([a, b], 'a', '', 1)!;
    expect(at.after).toBeNull();
    expect(ids(reinsert([d, b], [a], placed([['a', at]]), ''))).toEqual(['d', 'a', 'b']);
  });

  it('restores two adjacent clips together, the later removal first, so each finds its neighbour', () => {
    // Taken in deletion order, `b` would anchor on `a` and land above `c`'s slot, and then
    // `c` would anchor on `a` too and land above `b`: a,c,b,d. Reverse order is the fix.
    const list = [a, b, c, d];
    const pb = placementOf(list, 'b', '', 1)!;
    const pc = placementOf([a, c, d], 'c', '', 2)!;
    expect(ids(reinsert([a, d], [c, b], placed([['b', pb], ['c', pc]]), ''))).toEqual([
      'a',
      'b',
      'c',
      'd',
    ]);
  });

  it('asks for a refetch rather than guessing when a clip has no place under this search', () => {
    // Membership is the backend's decision: a row deleted from "foo" may not match "bar".
    const at = placementOf([a, b], 'b', 'exact\u0000foo', 1)!;
    expect(reinsert([a], [b], placed([['b', at]]), 'exact\u0000bar')).toBeNull();
    expect(reinsert([a], [b], placed([]), '')).toBeNull();
  });

  it('never draws a restored clip twice', () => {
    const at = placementOf([a, b], 'b', '', 1)!;
    expect(ids(reinsert([a, b], [b], placed([['b', at]]), ''))).toEqual(['a', 'b']);
  });
});

describe('the notice after a launch finished an erase on quit', () => {
  it('counts the clips it erased, and claims no count when it erased the history as files', () => {
    expect(forgetFinishedMessage(3)).toMatch(/cut short when it last quit, so 3 clips were erased now\.$/);
    expect(forgetFinishedMessage(1)).toMatch(/so 1 clip was erased now\.$/);
    // A history moved aside as damaged is erased as files, and its clips are not counted: "0 clips
    // were erased" said nothing had been.
    expect(forgetFinishedMessage(0)).not.toMatch(/0 clips/);
    expect(forgetFinishedMessage(0)).toMatch(/cut short when it last quit, and was finished now\.$/);
  });
});
