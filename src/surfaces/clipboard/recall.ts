/**
 * Recall on the rows: the page a clip came from, the text in an image, and which matches by
 * meaning the list has not already shown.
 *
 * Pure, so every rule is assertable without a DOM. Two of them are privacy rules and say so:
 * a hidden clip has no page and no image text here, whatever its `meta` holds (Rust scrubs both
 * when it hides a clip — this is the renderer's half of the same promise).
 */
import type { Clip } from '@dibs/api';
import { clipSecret } from './format';
import type { SemanticResults } from './recallIpc';
import type { VaultHit } from './vaultIpc';
import type { RankedClip } from './results';

/** The most rows the "by meaning" group adds, so it never buries the rest of the list. */
export const MEANING_CAP = 5;

/** The page a clip was copied from, or `null` — always `null` for a hidden clip. */
export function sourceUrl(clip: Clip): string | null {
  if (clipSecret(clip)) return null;
  const value = (clip.meta as { sourceUrl?: unknown }).sourceUrl;
  if (typeof value !== 'string') return null;
  // Rust keeps only http(s); the renderer does not take that on trust before showing a host.
  return /^https?:\/\//i.test(value) ? value : null;
}

/** The host a row shows for a clip's page — `example.com`, without `www.` — or `null`. */
export function sourceHost(clip: Clip): string | null {
  const url = sourceUrl(clip);
  if (url === null) return null;
  try {
    const host = new URL(url).hostname;
    return host.replace(/^www\./i, '') || null;
  } catch {
    return null;
  }
}

/** The text Vision read in an image clip, or `null` — always `null` for a hidden clip. */
export function imageText(clip: Clip): string | null {
  if (clipSecret(clip) || clip.kind !== 'image') return null;
  const value = (clip.meta as { ocrText?: unknown }).ocrText;
  return typeof value === 'string' && value.trim() !== '' ? value.trim() : null;
}

/**
 * The matches the "by meaning" group shows: the ones the list does not already hold, at most
 * {@link MEANING_CAP}, hidden clips never (Rust never sends one; this does not rely on it).
 *
 * "Only when it adds results FTS didn't find" is the whole rule: a group that repeated the
 * clips above it would be noise the user learns to skip.
 */
export function meaningRows(results: SemanticResults | null, shown: ReadonlySet<string>): readonly RankedClip[] {
  if (results === null) return [];
  const out: RankedClip[] = [];
  for (const match of results.matches) {
    if (out.length >= MEANING_CAP) break;
    if (shown.has(match.clip.id) || clipSecret(match.clip)) continue;
    out.push({ clip: match.clip, spans: [], labelSpans: [] });
  }
  return out;
}

/** What happened to a clip since the "by meaning" reply arrived: the `clip:*` events, as data. */
export type ClipEvent =
  | { readonly type: 'removed'; readonly id: string }
  | { readonly type: 'updated'; readonly clip: Clip }
  | { readonly type: 'cleared' };

/**
 * The "by meaning" results after `event`, without asking Rust again.
 *
 * Removed → the match goes. Updated → its clip is replaced, so a rename or a pin is drawn as it
 * is now — or the match goes, if the clip is now hidden: a privacy rule, applied to the results
 * rather than left to {@link meaningRows}, so nothing that reads them later finds the clip
 * either. An update about a clip the results do not hold adds nothing: Rust decides what a query
 * means, so an unhidden clip waits for the next search.
 *
 * Cleared → every clip goes and the vault notes stay: a note is not history. Which clips survived
 * — the pinned ones, after a Clear that keeps them — the event does not say, and "Erase everything
 * now" takes those too, so none is kept here; `useMeaning` asks Rust again for them.
 *
 * Returns the same object when nothing it holds is touched, so React bails out of the render.
 */
export function patchMeaning(results: SemanticResults | null, event: ClipEvent): SemanticResults | null {
  if (results === null) return null;
  if (event.type === 'cleared') return results.matches.length === 0 ? results : { ...results, matches: [] };
  const id = event.type === 'removed' ? event.id : event.clip.id;
  if (!results.matches.some((match) => match.clip.id === id)) return results;
  if (event.type === 'removed' || clipSecret(event.clip)) {
    return { ...results, matches: results.matches.filter((match) => match.clip.id !== id) };
  }
  const clip = event.clip;
  return { ...results, matches: results.matches.map((match) => (match.clip.id === id ? { ...match, clip } : match)) };
}

/** The most vault notes the "by meaning" group adds, beside its clips. */
export const MEANING_VAULT_CAP = 3;

/**
 * The vault notes the "by meaning" group shows: the ones the vault's own group does not already
 * hold (`shown`, by path), at most {@link MEANING_VAULT_CAP}. Drawn, opened and cited as the
 * vault's rows are — they are vault rows.
 */
export function meaningVaultRows(results: SemanticResults | null, shown: ReadonlySet<string>): readonly VaultHit[] {
  const out: VaultHit[] = [];
  for (const hit of results?.vault ?? []) {
    if (out.length >= MEANING_VAULT_CAP) break;
    if (!shown.has(hit.path)) out.push(hit);
  }
  return out;
}

/** The group's header: "By meaning", with the date and app words that narrowed it. */
export function meaningTitle(results: SemanticResults | null): string {
  const filters = results?.filters ?? [];
  return filters.length === 0 ? 'By meaning' : `By meaning · ${filters.join(' · ')}`;
}
