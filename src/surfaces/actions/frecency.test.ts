import { describe, expect, it } from 'vitest';
import {
  FRECENCY_HALF_LIFE_DAYS,
  FRECENCY_MAX_BOOST,
  frecencyWeight,
  usageKey,
  usageTable,
  withUseRecorded,
} from './frecency';
import { makeUsage, NOW } from './testing';
import type { ClipKind } from './types';

describe('frecencyWeight', () => {
  it('is exactly 1 for an action that has never been run', () => {
    // The multiplicative identity, so a first launch ranks purely on fuzzy match
    // and type affinity — there is nothing to unlearn.
    expect(frecencyWeight(undefined, NOW)).toBe(1);
    expect(frecencyWeight(makeUsage('a', null, 0, 0, NOW), NOW)).toBe(1);
  });

  it('grows with use count', () => {
    const once = frecencyWeight(makeUsage('a', null, 1, 0, NOW), NOW);
    const often = frecencyWeight(makeUsage('a', null, 20, 0, NOW), NOW);
    expect(often).toBeGreaterThan(once);
    expect(once).toBeGreaterThan(1);
  });

  it('never exceeds the ceiling, however heavily used', () => {
    // The point of saturating: an action run ten thousand times must not be able
    // to outrank the action whose name the user just typed in full.
    const absurd = frecencyWeight(makeUsage('a', null, 10_000, 0, NOW), NOW);
    expect(absurd).toBeLessThan(1 + FRECENCY_MAX_BOOST);
  });

  it('halves the decayed count over one half-life', () => {
    // 8 uses a fortnight ago should score as 4 uses now — that is what makes an
    // old favourite fall behind something used twice this morning.
    const fresh = frecencyWeight(makeUsage('a', null, 4, 0, NOW), NOW);
    const aged = frecencyWeight(makeUsage('a', null, 8, FRECENCY_HALF_LIFE_DAYS, NOW), NOW);
    expect(aged).toBeCloseTo(fresh, 10);
  });

  it('decays towards 1 rather than to it', () => {
    const ancient = frecencyWeight(makeUsage('a', null, 50, 365 * 2, NOW), NOW);
    expect(ancient).toBeGreaterThan(1);
    expect(ancient).toBeLessThan(1.01);
  });

  it('treats a future timestamp as "just now" instead of amplifying it', () => {
    // Stats sync through user-owned storage (§16), so a record can arrive from a
    // machine whose clock is ahead. A negative age in the exponent would produce
    // an unbeatable score.
    const future = frecencyWeight(makeUsage('a', null, 3, -30, NOW), NOW);
    const present = frecencyWeight(makeUsage('a', null, 3, 0, NOW), NOW);
    expect(future).toBe(present);
  });

  it('ignores an unparseable timestamp rather than producing NaN', () => {
    // One NaN in a score makes every comparison false, which sorts the list into
    // an arbitrary order with no error anywhere.
    const weight = frecencyWeight({ actionId: 'a', clipKind: null, uses: 3, lastUsedAt: 'not a date' }, NOW);
    expect(Number.isFinite(weight)).toBe(true);
    expect(weight).toBeGreaterThan(1);
  });
});

describe('usageKey', () => {
  it('separates the same action used on different clip kinds', () => {
    // Spec §9 ranks by `frecency(action, clipKind)`: being your most-used JSON
    // action says nothing about what you want for an image.
    expect(usageKey('json.pretty', 'json')).not.toBe(usageKey('json.pretty', 'image'));
    expect(usageKey('json.pretty', null)).not.toBe(usageKey('json.pretty', 'json'));
  });

  it('gives every (action, kind) pair its own bucket', () => {
    // Ids are dotted and `git-sha` is hyphenated, so neither character can be
    // the separator — a collision would silently merge two actions' histories.
    const pairs: [string, ClipKind | null][] = [
      ['a.b', 'git-sha'],
      ['a.b', 'json'],
      ['a', 'git-sha'],
      ['a', null],
      ['a.b', null],
    ];
    expect(new Set(pairs.map(([id, kind]) => usageKey(id, kind))).size).toBe(pairs.length);
  });
});

describe('usageTable', () => {
  it('indexes records by action and kind', () => {
    const table = usageTable([makeUsage('a', 'json', 3, 0, NOW), makeUsage('a', 'text', 9, 0, NOW)]);
    expect(table.get(usageKey('a', 'json'))?.uses).toBe(3);
    expect(table.get(usageKey('a', 'text'))?.uses).toBe(9);
    expect(table.get(usageKey('a', null))).toBeUndefined();
  });
});

describe('withUseRecorded', () => {
  it('adds a first use without mutating the table it was given', () => {
    // The panel re-ranks from the returned table; mutating in place would leave
    // React's memo believing nothing changed.
    const before = usageTable([]);
    const after = withUseRecorded(before, 'json.pretty', 'json', new Date(NOW).toISOString());
    expect(before.size).toBe(0);
    expect(after.get(usageKey('json.pretty', 'json'))).toEqual({
      actionId: 'json.pretty',
      clipKind: 'json',
      uses: 1,
      lastUsedAt: new Date(NOW).toISOString(),
    });
  });

  it('increments an existing bucket and refreshes its timestamp', () => {
    const before = usageTable([makeUsage('json.pretty', 'json', 4, 30, NOW)]);
    const after = withUseRecorded(before, 'json.pretty', 'json', new Date(NOW).toISOString());
    const bucket = after.get(usageKey('json.pretty', 'json'));
    expect(bucket?.uses).toBe(5);
    expect(bucket?.lastUsedAt).toBe(new Date(NOW).toISOString());
    // And the refresh is what the ranking actually feels.
    expect(frecencyWeight(bucket, NOW)).toBeGreaterThan(
      frecencyWeight(before.get(usageKey('json.pretty', 'json')), NOW),
    );
  });
});
