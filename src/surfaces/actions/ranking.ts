/**
 * Which actions the ⌘K panel offers, and in what order.
 *
 * Spec §9 states the ranking as a product: `fuzzy × typeAffinity ×
 * frecency(action, clipKind)`. This module is that sentence, made total.
 *
 * ## Applicability is a filter, not a weight
 *
 * §5.2 says "smart type detection is nothing more than this" about
 * `appliesTo(clip)`. It is a *predicate*: a clip action that does not apply is
 * removed, not demoted. Offering *Pretty-print JSON* for a PNG at rank 12 is
 * worse than not offering it, because the user has to read it to reject it.
 *
 * ## `kind: 'query'` is not a special case, and that is the whole point
 *
 * The typed string does double duty — it filters the list *and* it is the noun a
 * query action operates on (§5.2, §15.2). So a query action is a candidate
 * whenever the query is non-empty, and **a textual miss does not eliminate it**;
 * it scores at a floor instead. "Explain this to me like I'm five" matches no
 * action title, and *Ask AI* still has to be reachable with ↵ — that is the
 * generalisation that makes "Ask AI" an ordinary action rather than a hardcoded
 * row.
 *
 * ## Why the fuzzy score is normalised before multiplying
 *
 * `clipboard/search.ts` documents its score as "comparable only within one
 * matcher", and it is signed — a scattered subsequence in a long string scores
 * negative. Multiplying a negative fuzzy score by a frecency boost *reverses*
 * the boost, so a favourite action would sink the more you used it. Min–maxing
 * the scores into a positive band first makes the product monotone in every
 * factor, which is what the spec's `×` actually means.
 */
import { createMatcher, type Matcher, type Span } from '../clipboard/search';
import { frecencyWeight, usageKey } from './frecency';
import type { ActionDescriptor, ActionTarget, ActionUsage, ClipKind } from './types';

export interface RankedAction {
  readonly action: ActionDescriptor;
  /** Match spans over `action.title`, for the row's highlight. */
  readonly spans: readonly Span[];
  readonly score: number;
  /**
   * Why this row is in the list.
   *
   * - `title` — the query matched the title.
   * - `keyword` — it matched a keyword, so there is nothing in the title to mark.
   * - `noun` — a `kind: 'query'` action that did not match at all, kept because
   *   the query is its argument.
   * - `context` — no query; it is here because it applies to the clip.
   */
  readonly reason: 'title' | 'keyword' | 'noun' | 'context';
}

/**
 * A clip action naming the context clip's kind. The highest affinity there is:
 * this is the row the panel exists to put first.
 */
const AFFINITY_EXACT_KIND = 1;
/** A clip action that applies to anything — *Copy*, *Delete*, *Save to file*. */
const AFFINITY_ANY_CLIP = 0.7;
/** A global action: valid, but it is not about the thing you selected. */
const AFFINITY_GLOBAL = 0.6;
/** A query action: it needs you to have typed the noun, so it waits its turn. */
const AFFINITY_QUERY = 0.5;

/**
 * The weakest a real textual match may be scaled to.
 *
 * Not zero: a zero would annihilate the product and leave the order among the
 * weakest matches decided by nothing at all.
 */
const MATCH_FLOOR = 0.35;

/**
 * The weight a `kind: 'query'` action gets when the query does not match its
 * title. Below `MATCH_FLOOR`, so anything the user actually typed the name of
 * comes first — but non-zero, so ↵ can always reach it.
 */
const NOUN_WEIGHT = 0.3;

export interface RankInput {
  readonly actions: readonly ActionDescriptor[];
  readonly query: string;
  readonly target: ActionTarget;
  /** Keyed by `usageKey` — see `frecency.ts`. */
  readonly usage: ReadonlyMap<string, ActionUsage>;
  /** Rust's verdict on which clip verbs apply to the clip in hand, when it has one. */
  readonly applicable?: ReadonlySet<string> | null;
  /** Injected so ranking is deterministic in tests. */
  readonly now: number;
}

/**
 * True when this action can act on the current target at all.
 *
 * Exported because the footer counts what is *available* rather than what
 * matched, and because a caller sometimes needs the answer without ranking.
 */
export function applies(
  action: ActionDescriptor,
  target: ActionTarget,
  query: string,
  applicable: ReadonlySet<string> | null = null,
): boolean {
  switch (action.kind) {
    case 'clip': {
      if (target.type !== 'clip') return false;
      // Rust's own answer for this clip, when the panel has it (`useActionRegistry`). The kinds
      // below are only what a verb *prefers*: `applies_to` is arbitrary Rust and can be
      // stricter — "Sort lines" prefers text and refuses a one-line clip, "Base64 encode"
      // prefers nothing and refuses an image — and a verb offered and then refused is worse
      // than one never offered.
      if (applicable !== null) return applicable.has(action.id);
      const kinds = action.appliesToKinds;
      // Absent or empty means "any clip" — the majority of actions.
      if (!kinds || kinds.length === 0) return true;
      return kinds.includes(target.clip.kind);
    }
    case 'query':
      // No typed string means no noun, so there is nothing to run it on.
      return query.trim() !== '';
    case 'app':
      // No `appliesToKinds` equivalent: an application is an application. Rust's
      // `applies_to` is only ever consulted for `ActionKind::Clip`, so there is no
      // predicate here to approximate.
      return target.type === 'app';
    case 'file':
      // The same rule one noun along: a file verb needs a file, and Rust has already said the
      // path is one it will act on (`FileNoun::from_wire`) — and, when the panel has it, which
      // file verbs are for *this* file (`applies_to_file`): no *Eject* on a PDF.
      if (target.type !== 'file') return false;
      return applicable === null || applicable.has(action.id);
    case 'global':
      // **Only when nothing is selected**, and this is a correction rather than a tightening.
      //
      // A global verb operates on nothing in particular, and the panel used to offer it
      // alongside a noun's own verbs on the reasoning that `clips.diff` is global but
      // interesting while you are looking at the history. Twenty-eight machine verbs later
      // that reasoning collapsed: pressing `→` on Safari listed *Restart*, *Shut Down* and
      // *Screenshot Region* among its actions, which is what the report was about — "the
      // actions for the Application type are for the System as a whole… should these not be
      // from the primary window rather?"
      //
      // They should. A verb about the whole Mac is not one of Safari's verbs, and it is
      // reachable by naming it in the main field (`commandsOnly` in `launcherIpc`) — which is
      // both more discoverable and where the user looked for it.
      return target.type === 'none';
  }
}

/**
 * How well an action fits the *shape* of what is selected.
 *
 * Takes no target: `applies` has already established that a clip action has a
 * clip and that its kind list contains that clip's kind, so naming kinds at all
 * is what distinguishes "this is for JSON" from "this works on anything".
 */
function affinity(action: ActionDescriptor): number {
  switch (action.kind) {
    case 'clip': {
      const kinds = action.appliesToKinds;
      return kinds && kinds.length > 0 ? AFFINITY_EXACT_KIND : AFFINITY_ANY_CLIP;
    }
    case 'query':
      return AFFINITY_QUERY;
    case 'app':
    case 'file':
      // The same weight as a kind-specific clip verb, and for the same reason: `applies`
      // has already established that an application (or a file) is selected, so this verb
      // is *about* the thing in hand rather than merely valid alongside it.
      return AFFINITY_EXACT_KIND;
    case 'global':
      return AFFINITY_GLOBAL;
  }
}

/** The clip kind a run of this action would be recorded against. */
export function usageKindFor(action: ActionDescriptor, target: ActionTarget): ClipKind | null {
  return action.kind === 'clip' && target.type === 'clip' ? target.clip.kind : null;
}

interface Scored {
  readonly action: ActionDescriptor;
  readonly spans: readonly Span[];
  readonly raw: number;
  readonly reason: RankedAction['reason'];
  readonly index: number;
}

/**
 * Rank the registry for the current query and target.
 *
 * The panel calls this on every keystroke over the whole registry, which is tens
 * of entries — cheap enough that memoising the *result* (as the surface does) is
 * about avoiding React re-renders, not about the cost of this function.
 */
export function rankActions(input: RankInput): RankedAction[] {
  const { actions, query, target, usage, now, applicable = null } = input;
  const trimmed = query.trim();

  // Always fuzzy: a command palette is a place you half-remember a name, not a
  // place you write a regular expression. `clipboard.searchMode` governs the
  // clip list, deliberately not this one.
  const compiled = createMatcher('fuzzy', trimmed);
  // Only the regex mode can fail to compile, and this is never regex — but
  // handling it keeps the panel from having a crash path at all.
  const matcher: Matcher = compiled.ok ? compiled.matcher : () => ({ spans: [], score: 0 });
  const hasQuery = trimmed !== '';

  const scored: Scored[] = [];

  actions.forEach((action, index) => {
    if (!applies(action, target, query, applicable)) return;

    const titleMatch = matcher(action.title);
    if (titleMatch !== null) {
      scored.push({
        action,
        spans: titleMatch.spans,
        raw: titleMatch.score,
        reason: hasQuery ? 'title' : 'context',
        index,
      });
      return;
    }

    // The title missed. Keywords are matched next so `minify` can find
    // *Compact JSON* — but there is nothing in the title to mark, so the row
    // renders unhighlighted rather than lying about where the match was.
    const keywordMatch = bestKeywordMatch(matcher, action.keywords);
    if (keywordMatch !== null) {
      scored.push({ action, spans: [], raw: keywordMatch, reason: 'keyword', index });
      return;
    }

    // A query action survives a total miss: the query is its argument, not its
    // filter. Anything else is genuinely not what the user asked for.
    if (action.kind === 'query') {
      scored.push({ action, spans: [], raw: Number.NEGATIVE_INFINITY, reason: 'noun', index });
    }
  });

  const band = matchBand(scored);

  const ranked = scored.map((entry) => {
    const weight = entry.reason === 'noun' ? NOUN_WEIGHT : band(entry.raw);
    const key = usageKey(entry.action.id, usageKindFor(entry.action, target));
    const score = weight * affinity(entry.action) * frecencyWeight(usage.get(key), now);
    return { action: entry.action, spans: entry.spans, score, reason: entry.reason, index: entry.index };
  });

  // Ties break on registry order, so the list does not reshuffle between two
  // keystrokes that score identically — the same stability rule the clip list
  // follows.
  ranked.sort((a, b) => b.score - a.score || a.index - b.index);

  return ranked.map(({ action, spans, score, reason }) => ({ action, spans, score, reason }));
}

function bestKeywordMatch(matcher: Matcher, keywords: readonly string[] | null | undefined): number | null {
  if (!keywords || keywords.length === 0) return null;
  let best: number | null = null;
  for (const keyword of keywords) {
    const match = matcher(keyword);
    if (match !== null && (best === null || match.score > best)) best = match.score;
  }
  return best;
}

/**
 * Map this candidate set's raw fuzzy scores onto `[MATCH_FLOOR, 1]`.
 *
 * Min–max rather than a fixed curve because the matcher's scale depends on the
 * query: one-character queries score in the tens, phrase matches in the
 * thousands. Normalising per keystroke keeps "best match" meaning best match
 * *now*.
 */
function matchBand(scored: readonly Scored[]): (raw: number) => number {
  const real = scored.filter((s) => Number.isFinite(s.raw)).map((s) => s.raw);
  if (real.length === 0) return () => MATCH_FLOOR;

  const min = Math.min(...real);
  const max = Math.max(...real);
  // Every candidate scored the same — an empty query, or one that matched
  // everything equally. Give them all full weight and let affinity and frecency
  // decide, which is exactly what "contextual, ranked" means with nothing typed.
  if (max === min) return () => 1;

  return (raw) => {
    if (!Number.isFinite(raw)) return MATCH_FLOOR;
    return MATCH_FLOOR + ((raw - min) / (max - min)) * (1 - MATCH_FLOOR);
  };
}
