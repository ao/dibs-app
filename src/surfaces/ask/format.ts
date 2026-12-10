/** Digit grouping, so "8000" reads as a size rather than an id. */
export function formatCount(n: number): string {
  return n.toLocaleString('en-US');
}

/**
 * `text` as it goes between a pair of `"""` fences, unable to close them: three quotes become
 * two and a space — again, until none are left, because one pass made `"""""` into `"" """`, a
 * fence still. What follows a fence a clip closed would read as the user's own words.
 */
export function unfence(text: string): string {
  let out = text;
  while (out.includes('"""')) out = out.replaceAll('"""', '"" "');
  return out;
}

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/**
 * A short age for a conversation row.
 *
 * Coarse on purpose: "3d" is the useful fact when scanning an archive, and an
 * exact timestamp in a compact list row costs the width that the title needs.
 * The full timestamp goes in a `title` attribute at the call site.
 */
export function timeAgo(iso: string, now: number = Date.now()): string {
  const then = Date.parse(iso);
  if (!Number.isFinite(then)) return '';
  const delta = Math.max(now - then, 0);
  if (delta < MINUTE) return 'now';
  if (delta < HOUR) return `${Math.floor(delta / MINUTE)}m`;
  if (delta < DAY) return `${Math.floor(delta / HOUR)}h`;
  if (delta < 7 * DAY) return `${Math.floor(delta / DAY)}d`;
  return new Date(then).toLocaleDateString('en-US', { month: 'short', day: 'numeric' });
}
