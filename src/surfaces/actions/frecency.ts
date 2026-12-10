/**
 * Frecency — the `frecency(action, clipKind)` factor of spec §9's ranking.
 *
 * ## Why frequency alone is not enough
 *
 * A command palette that ranks by raw use count freezes: whatever you used most
 * in your first week stays on top forever, and the action you have run twice
 * today never climbs. Decaying the count by age fixes that without a separate
 * "recent" list to keep in sync.
 *
 * ## Why it saturates
 *
 * The boost approaches a ceiling rather than growing without bound. A habit
 * should reorder actions that all plausibly match what you typed; it must never
 * be able to bury a *better* textual match under an old favourite. Combined with
 * `ranking.ts` filtering non-matches out entirely, that means frecency only ever
 * reorders genuine candidates.
 *
 * Pure and DOM-free on purpose — `now` is a parameter, so every property below
 * is a plain assertion rather than a test that has to wait for a clock.
 */
import type { ActionUsage, ClipKind } from './types';

/** How long it takes an unused action's score to halve. */
export const FRECENCY_HALF_LIFE_DAYS = 14;

/** The most frecency can multiply a score by, minus one. */
export const FRECENCY_MAX_BOOST = 1.5;

/**
 * Decayed uses at which the boost reaches half its ceiling.
 *
 * Three, because the point at which something is a habit is the third time you
 * do it, not the thirtieth — and a value that made the curve slow would leave
 * frecency doing nothing for a week of ordinary use.
 */
export const FRECENCY_SATURATION = 3;

const MS_PER_DAY = 86_400_000;

/**
 * The `(action, clipKind)` bucket key.
 *
 * `\0` as the separator because an action id is namespaced with dots and a
 * clip kind contains a hyphen (`git-sha`); any printable separator could in
 * principle appear in an id from an extension and collide two buckets.
 */
export function usageKey(actionId: string, clipKind: ClipKind | null): string {
  return `${actionId}\0${clipKind ?? ''}`;
}

/** Index usage records for lookup during ranking. */
export function usageTable(usages: readonly ActionUsage[]): Map<string, ActionUsage> {
  const table = new Map<string, ActionUsage>();
  for (const usage of usages) {
    table.set(usageKey(usage.actionId, usage.clipKind), usage);
  }
  return table;
}

/**
 * The multiplier for one bucket, in `[1, 1 + FRECENCY_MAX_BOOST]`.
 *
 * Exactly `1` for an action that has never been run, which is what makes the
 * product in `ranking.ts` well defined for a first launch: a fresh install ranks
 * purely on fuzzy match and type affinity, with nothing to unlearn.
 */
export function frecencyWeight(usage: ActionUsage | undefined, now: number): number {
  if (!usage || usage.uses <= 0) return 1;

  const decayed = usage.uses * Math.pow(0.5, ageInDays(usage.lastUsedAt, now) / FRECENCY_HALF_LIFE_DAYS);
  return 1 + FRECENCY_MAX_BOOST * (decayed / (decayed + FRECENCY_SATURATION));
}

/**
 * Age of a use in days, never negative.
 *
 * A `lastUsedAt` in the future is not hypothetical: settings and stats sync
 * through user-owned storage (spec §16), so a record can arrive from a machine
 * whose clock is ahead. Clamping to zero treats it as "just now" instead of
 * letting `Math.pow` amplify it into an unbeatable score.
 */
function ageInDays(lastUsedAt: string | null, now: number): number {
  if (lastUsedAt === null) return 0;
  const then = Date.parse(lastUsedAt);
  if (Number.isNaN(then)) return 0;
  return Math.max(0, (now - then) / MS_PER_DAY);
}

/**
 * The table with one more use recorded, for an optimistic update.
 *
 * Rust owns the persisted counts, but waiting for a round trip before
 * re-ranking would mean the action you just ran is still ranked as if you had
 * not — visible as the list reshuffling a moment after the panel reopens.
 */
export function withUseRecorded(
  table: ReadonlyMap<string, ActionUsage>,
  actionId: string,
  clipKind: ClipKind | null,
  nowIso: string,
): Map<string, ActionUsage> {
  const next = new Map(table);
  const key = usageKey(actionId, clipKind);
  const existing = next.get(key);
  next.set(key, {
    actionId,
    clipKind,
    uses: (existing?.uses ?? 0) + 1,
    lastUsedAt: nowIso,
  });
  return next;
}
