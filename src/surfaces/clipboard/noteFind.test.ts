/**
 * ⌘F in a note, as offsets and a count.
 *
 * Every number here becomes either a `<mark>` behind the textarea or a `setSelectionRange`
 * on it, so an offset that is off by one paints a highlight over the wrong word — a bug that
 * is invisible in code review and obvious the first time someone searches a note with an
 * accented character in it. That is why the folding claim below is asserted against what a
 * naive `toLowerCase()` would have returned.
 */
import { describe, expect, it } from 'vitest';
import {
  FIND_MATCH_CAP,
  findInNote,
  findStatus,
  firstIndexFrom,
  lineIndexAt,
  scrollTopFor,
  stepIndex,
} from './noteFind';

describe('finding text in a note', () => {
  it('finds every occurrence regardless of case', () => {
    const found = findInNote('Token, token, TOKEN', 'token');
    expect(found.matches).toEqual([
      { start: 0, end: 5 },
      { start: 7, end: 12 },
      { start: 14, end: 19 },
    ]);
    expect(found.truncated).toBe(false);
  });

  it('does not report matches that overlap each other', () => {
    // `aa` in `aaaa` is two hits, not three: stepping through hits that visually overlap
    // reads as ⌘G landing on the same place twice.
    expect(findInNote('aaaa', 'aa').matches).toEqual([
      { start: 0, end: 2 },
      { start: 2, end: 4 },
    ]);
  });

  it('keeps offsets aligned with the original text when a character lowercases to two', () => {
    // The regression: `İ`.toLowerCase() is two code units, so folding the whole string
    // shifts every index after it by one and the highlight lands a character to the right.
    expect('İstanbul'.toLowerCase().indexOf('stanbul')).toBe(2);
    expect(findInNote('İstanbul', 'stanbul').matches).toEqual([{ start: 1, end: 8 }]);
  });

  it('treats an empty query as nothing to find rather than as everything', () => {
    // A find bar the user has not typed into yet must not report the whole note as matched.
    expect(findInNote('anything', '').matches).toHaveLength(0);
  });

  it('takes the query literally, spaces and all', () => {
    // Deliberately not the fuzzy matcher the clip list uses: ⌘F is "take me to the word I
    // can see in my head", and in prose `the ` and `the` are different searches.
    expect(findInNote('the theme', 'the ').matches).toEqual([{ start: 0, end: 4 }]);
  });

  it('stops counting at a cap, and says that it did', () => {
    // One-character queries over a long note match thousands of times, and every match is a
    // DOM node in the highlight mirror.
    const found = findInNote('a'.repeat(FIND_MATCH_CAP + 25), 'a');
    expect(found.matches).toHaveLength(FIND_MATCH_CAP);
    expect(found.truncated).toBe(true);
  });
});

describe('the count in the find bar', () => {
  it('says which hit of how many, because that is the whole feedback loop', () => {
    // Without a total the user cannot tell "there are no more" from "the key stopped
    // working" when the next hit is off screen.
    const found = findInNote('a b a b a', 'a');
    expect(findStatus(found, 1, 'a')).toBe('2 of 3');
  });

  it('says so plainly when there is nothing', () => {
    expect(findStatus(findInNote('nope', 'zzz'), -1, 'zzz')).toBe('No matches');
  });

  it('marks a capped count so it does not claim a number it did not reach', () => {
    const found = findInNote('a'.repeat(FIND_MATCH_CAP + 1), 'a');
    expect(findStatus(found, 0, 'a')).toBe(`1 of ${FIND_MATCH_CAP}+`);
  });

  it('says nothing at all before the query is typed', () => {
    expect(findStatus(findInNote('x', ''), -1, '')).toBe('');
  });
});

describe('stepping through the hits', () => {
  it('wraps at both ends rather than going dead at the last one', () => {
    // A find bar that stops at the end makes the user guess whether there are no more
    // matches or the key stopped working.
    expect(stepIndex(3, 2, 1)).toBe(0);
    expect(stepIndex(3, 0, -1)).toBe(2);
  });

  it('has nowhere to go when there is nothing to find', () => {
    expect(stepIndex(0, -1, 1)).toBe(-1);
  });

  it('opens on the hit below where the user was reading, not at the top', () => {
    const matches = [
      { start: 5, end: 6 },
      { start: 40, end: 41 },
      { start: 90, end: 91 },
    ];
    expect(firstIndexFrom(matches, 30)).toBe(1);
    // Past the last one it wraps, so ⌘F always lands somewhere.
    expect(firstIndexFrom(matches, 500)).toBe(0);
    expect(firstIndexFrom([], 0)).toBe(-1);
  });
});

describe('scrolling the body to a hit', () => {
  it('knows which line an offset is on', () => {
    expect(lineIndexAt('a\nb\nc', 4)).toBe(2);
    expect(lineIndexAt('a\nb\nc', 0)).toBe(0);
  });

  it('scrolls down to a hit below the viewport, leaving it off the edge', () => {
    // A hit flush against the bottom border reads as clipped rather than as found.
    expect(scrollTopFor(20, 20, 200, 0)).toBe(240);
  });

  it('scrolls up to a hit above the viewport', () => {
    expect(scrollTopFor(5, 20, 200, 400)).toBe(80);
  });

  it('leaves a hit that is already on screen where it is', () => {
    // Otherwise every ⌘G would jolt the text even when nothing needed to move.
    expect(scrollTopFor(5, 20, 200, 40)).toBe(40);
  });

  it('does nothing when the line height cannot be read', () => {
    // `getComputedStyle` returns no line height under a test runner, and `NaN` arithmetic
    // would set `scrollTop` to `NaN` — which silently scrolls the field to the top.
    expect(scrollTopFor(20, Number.NaN, 200, 55)).toBe(55);
    expect(scrollTopFor(20, 20, 0, 55)).toBe(55);
  });
});
