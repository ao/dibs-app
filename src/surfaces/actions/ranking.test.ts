import { describe, expect, it } from 'vitest';
import { usageTable } from './frecency';
import { applies, rankActions, usageKindFor, type RankedAction } from './ranking';
import { makeAction, makeClip, makeUsage, NOW } from './testing';
import type { ActionDescriptor, ActionTarget, ActionUsage } from './types';

const jsonClip = makeClip({ id: 'c-json', kind: 'json', previewText: '{"a":1}' });
const imageClip = makeClip({ id: 'c-img', kind: 'image', previewText: 'screenshot.png' });

const onJson: ActionTarget = { type: 'clip', clip: jsonClip };
const onImage: ActionTarget = { type: 'clip', clip: imageClip };
const noClip: ActionTarget = { type: 'none' };

const prettyJson = makeAction({
  id: 'json.pretty',
  title: 'Pretty-print JSON',
  kind: 'clip',
  appliesToKinds: ['json'],
});
const minifyJson = makeAction({
  id: 'json.minify',
  title: 'Compact JSON',
  kind: 'clip',
  appliesToKinds: ['json'],
  keywords: ['minify'],
});
const anyClipHash = makeAction({ id: 'hash.sha256', title: 'SHA-256', kind: 'clip', appliesToKinds: null });
const askAi = makeAction({ id: 'ask.query', title: 'Ask AI', kind: 'query' });
const diff = makeAction({ id: 'clips.diff', title: 'Diff the last two clips', kind: 'global' });

function rank(
  actions: readonly ActionDescriptor[],
  query: string,
  target: ActionTarget,
  usage: readonly ActionUsage[] = [],
): RankedAction[] {
  return rankActions({ actions, query, target, usage: usageTable(usage), now: NOW });
}

function ids(ranked: readonly RankedAction[]): string[] {
  return ranked.map((entry) => entry.action.id);
}

describe('applies', () => {
  it('offers a clip action only for the kinds it names', () => {
    // §5.2: "smart type detection is nothing more than this". It is a predicate,
    // so a mismatch is not offered at all — a JSON formatter listed under a PNG
    // is worse than absent, because the user has to read it to reject it.
    expect(applies(prettyJson, onJson, '')).toBe(true);
    expect(applies(prettyJson, onImage, '')).toBe(false);
  });

  it('treats an empty or absent kind list as "any clip"', () => {
    expect(applies(anyClipHash, onJson, '')).toBe(true);
    expect(applies(makeAction({ kind: 'clip', appliesToKinds: [] }), onImage, '')).toBe(true);
  });

  it('takes Rust’s verdict for a clip over the kinds a verb prefers, when it has one', () => {
    // `applies_to` can be stricter than the kinds: "Base64 encode" prefers none and refuses an
    // image, "Sort lines" prefers text and refuses one line. A verb Rust turned down is absent
    // even when its kinds would allow it, and one Rust accepts is present whatever they say.
    const base64 = makeAction({ id: 'base64.encode', kind: 'clip', appliesToKinds: [] });
    expect(applies(base64, onImage, '', new Set(['hash.sha256']))).toBe(false);
    expect(applies(prettyJson, onJson, '', new Set())).toBe(false);
    expect(applies(prettyJson, onImage, '', new Set([prettyJson.id]))).toBe(true);
    // The verdict is about clip verbs only; a query verb still needs its noun typed.
    expect(applies(askAi, noClip, 'why', new Set())).toBe(true);
  });

  it('never offers a clip action when there is no clip', () => {
    expect(applies(anyClipHash, noClip, 'hash')).toBe(false);
  });

  it('offers a query action only once something has been typed', () => {
    // The typed string is the action's argument. With nothing typed there is no
    // noun, so there is nothing to run it on.
    expect(applies(askAi, noClip, '')).toBe(false);
    expect(applies(askAi, noClip, '   ')).toBe(false);
    expect(applies(askAi, noClip, 'why is the sky blue')).toBe(true);
  });

  it('offers a global action only when nothing is selected', () => {
    // The premise here used to be "always", and it was wrong — reported once 28 machine verbs
    // existed to make it visible: "the actions for the Application type are for the System as a
    // whole, for e.g. Restart, Screenshot etc.. should these not be from the primary window
    // rather?" Pressing `→` on Safari listed *Restart* and *Shut Down* among its actions.
    //
    // A global verb operates on nothing in particular, which means it is not a verb about
    // *this* clip either. It is reached by naming it in the main field instead.
    expect(applies(diff, noClip, '')).toBe(true);
    expect(applies(diff, onImage, 'zzz')).toBe(false);
    expect(applies(diff, onJson, '')).toBe(false);
  });
});

describe('rankActions — contextual with nothing typed', () => {
  it('puts the action that names the clip kind above one that applies to anything', () => {
    // This is what "contextual" means in §9: select a JSON clip and the JSON
    // action is already first, before a keystroke.
    const ranked = rank([anyClipHash, prettyJson], '', onJson);
    expect(ids(ranked)).toEqual(['json.pretty', 'hash.sha256']);
  });

  it('leaves a global action out entirely when a clip is selected', () => {
    // It used to rank below the clip's own verbs, which was the right shape for one global
    // verb and the wrong one for twenty-eight: a panel opened on a noun should list that
    // noun's verbs, and nothing else. See `applies`.
    const ranked = rank([diff, anyClipHash, prettyJson], '', onJson);
    expect(ids(ranked)).toEqual(['json.pretty', 'hash.sha256']);
  });

  it('drops the actions that do not apply to the clip', () => {
    const ranked = rank([prettyJson, minifyJson, anyClipHash], '', onImage);
    expect(ids(ranked)).toEqual(['hash.sha256']);
  });

  it('shows no query actions until something is typed', () => {
    expect(ids(rank([askAi, diff], '', noClip))).toEqual(['clips.diff']);
  });

  it('breaks ties on registry order so the list does not reshuffle', () => {
    const a = makeAction({ id: 'a', title: 'Same', kind: 'global' });
    const b = makeAction({ id: 'b', title: 'Same', kind: 'global' });
    expect(ids(rank([a, b], '', noClip))).toEqual(['a', 'b']);
    expect(ids(rank([b, a], '', noClip))).toEqual(['b', 'a']);
  });
});

describe('rankActions — searching', () => {
  it('ranks the better fuzzy match first', () => {
    const ranked = rank([minifyJson, prettyJson], 'pretty', onJson);
    expect(ids(ranked)[0]).toBe('json.pretty');
  });

  it('carries the spans the row needs to mark the match', () => {
    const ranked = rank([prettyJson], 'json', onJson);
    const entry = ranked[0]!;
    expect(entry.spans.length).toBeGreaterThan(0);
    // Spans index the title, which is the string the row renders.
    const marked = entry.spans
      .map((span) => prettyJson.title.slice(span.start, span.end))
      .join('');
    expect(marked.toLowerCase()).toContain('json');
  });

  it('matches a keyword when the title does not, and marks nothing', () => {
    // "minify" appears nowhere in "Compact JSON", so highlighting anything would
    // be a lie about where the match was.
    const ranked = rank([minifyJson, anyClipHash], 'minify', onJson);
    const entry = ranked.find((e) => e.action.id === 'json.minify');
    expect(entry).toBeDefined();
    expect(entry!.reason).toBe('keyword');
    expect(entry!.spans).toEqual([]);
  });

  it('drops a clip action the query does not match at all', () => {
    expect(ids(rank([prettyJson, anyClipHash], 'zzzz', onJson))).toEqual([]);
  });
});

describe('rankActions — the typed string as a noun (§5.2, §15.2)', () => {
  it('keeps a query action reachable even when it matches nothing', () => {
    // "explain this like I am five" names no action. *Ask AI* must still be one
    // ↵ away, because the query is its argument rather than its filter — that
    // generalisation is what makes "Ask AI" an ordinary registry entry.
    const ranked = rank([prettyJson, askAi], 'explain this like I am five', onJson);
    expect(ids(ranked)).toEqual(['ask.query']);
    expect(ranked[0]!.reason).toBe('noun');
  });

  it('ranks a query action below anything whose name was actually typed', () => {
    const ranked = rank([prettyJson, askAi], 'pretty', onJson);
    expect(ids(ranked)).toEqual(['json.pretty', 'ask.query']);
  });

  it('promotes the query action when its own name is typed', () => {
    const ranked = rank([prettyJson, askAi], 'ask', onJson);
    expect(ids(ranked)[0]).toBe('ask.query');
    expect(ranked[0]!.reason).toBe('title');
  });

  it('gives it a positive score, so ordering among nouns is never arbitrary', () => {
    const ranked = rank([askAi], 'anything at all', noClip);
    expect(ranked[0]!.score).toBeGreaterThan(0);
  });
});

describe('rankActions — frecency', () => {
  it('lifts a habitual action above an equally good match', () => {
    // Titles of the same length, so the fuzzy factor is genuinely equal and the
    // only thing that can reorder them is history.
    const cold = makeAction({ id: 'cold', title: 'Convert case', kind: 'clip' });
    const warm = makeAction({ id: 'warm', title: 'Convert code', kind: 'clip' });
    const query = 'convert';

    // Equal footing first: with no history the tie breaks on registry order.
    expect(ids(rank([cold, warm], query, onJson))).toEqual(['cold', 'warm']);

    const ranked = rank([cold, warm], query, onJson, [makeUsage('warm', 'json', 25, 0, NOW)]);
    expect(ids(ranked)).toEqual(['warm', 'cold']);
  });

  it('counts history for the clip kind it happened on', () => {
    // Heavy use on images must not reorder the list for a JSON clip.
    const a = makeAction({ id: 'a', title: 'Same name', kind: 'clip' });
    const b = makeAction({ id: 'b', title: 'Same name', kind: 'clip' });
    const ranked = rank([a, b], '', onJson, [makeUsage('b', 'image', 40, 0, NOW)]);
    expect(ids(ranked)).toEqual(['a', 'b']);
  });

  it('cannot resurrect an action the query excluded', () => {
    // Frecency reorders candidates; it never adds one. This is why applicability
    // and matching filter before scoring rather than weighting.
    const ranked = rank([prettyJson], 'zzzz', onJson, [makeUsage('json.pretty', 'json', 500, 0, NOW)]);
    expect(ranked).toEqual([]);
  });

  it('lets a stale favourite fall behind a fresh one', () => {
    const stale = makeAction({ id: 'stale', title: 'Convert case', kind: 'clip' });
    const fresh = makeAction({ id: 'fresh', title: 'Convert code', kind: 'clip' });
    const ranked = rank([stale, fresh], 'convert', onJson, [
      makeUsage('stale', 'json', 40, 400, NOW),
      makeUsage('fresh', 'json', 4, 0, NOW),
    ]);
    expect(ids(ranked)).toEqual(['fresh', 'stale']);
  });
});

describe('usageKindFor', () => {
  it('records a clip action against the clip kind it ran on', () => {
    expect(usageKindFor(prettyJson, onJson)).toBe('json');
  });

  it('records query and global actions against no kind at all', () => {
    // Their frecency is not about a clip, so bucketing them per kind would split
    // one habit across thirteen buckets and learn nothing.
    expect(usageKindFor(askAi, onJson)).toBeNull();
    expect(usageKindFor(diff, onJson)).toBeNull();
    expect(usageKindFor(prettyJson, noClip)).toBeNull();
  });
});
