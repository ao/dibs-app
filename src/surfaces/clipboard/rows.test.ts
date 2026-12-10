/**
 * The single list, as a set of claims about ordering and grouping.
 *
 * Pure, so every one of these is assertable without a DOM — which matters because grouping
 * is the part of a launcher a user notices instantly and a screenshot never shows.
 */
import { describe, expect, it } from 'vitest';
import type { Answer, Clip, NoteSummary } from '@dibs/api';
import type { RankedClip } from './results';
import type { AppEntry } from './launcherIpc';
import {
  LAUNCH_QUERY_MAX_CHARS,
  MIXED_CAPS,
  buildSections,
  flatten,
  indexOf,
  latchKind,
  looksLikeALaunch,
  rowAt,
  rowTypeLabel,
} from './rows';

function clip(id: string, pinned = false): RankedClip {
  return {
    clip: {
      id,
      kind: 'text',
      previewText: `clip ${id}`,
      pinned,
      pinAlias: null,
      copyCount: 1,
      firstCopiedAt: '2026-09-01T00:00:00.000Z',
      lastCopiedAt: '2026-09-01T00:00:00.000Z',
      source: null,
      flavors: [],
      meta: {},
    } as unknown as Clip,
    spans: [],
    labelSpans: [],
  };
}

function note(id: string, pinned = false): NoteSummary {
  return {
    id,
    title: `note ${id}`,
    preview: '',
    createdAt: '2026-09-01T00:00:00.000Z',
    updatedAt: '2026-09-01T00:00:00.000Z',
    pinned,
    pinAlias: null,
  };
}

function app(id: string, title = `app ${id}`): AppEntry {
  return { id, title, alias: null };
}

function latch(kind: 'clip' | 'note' | 'app' | 'chat', id: string, rank: number) {
  return {
    rank,
    latchedQuery: 'out',
    kind,
    targetId: id,
    choiceCount: 3,
    lastChosenAt: '2026-09-17T10:00:00.000Z',
    exact: true,
  };
}

function input(over: Partial<Parameters<typeof buildSections>[0]> = {}) {
  return buildSections({
    clips: { pinned: [], unpinned: [] },
    notes: [],
    apps: [],
    query: '',
    ...over,
  });
}

describe('the empty query', () => {
  it('shows what you kept, then what you copied', () => {
    // The one place Dibs differs from every competitor on purpose: Spotlight, Alfred and
    // Raycast all show nothing until you type. Durable memory is the claim, so opening
    // shows the things the user chose to keep.
    const sections = input({
      clips: { pinned: [clip('p1', true)], unpinned: [clip('r1'), clip('r2')] },
      notes: [note('n1', true), note('n2')],
    });

    expect(sections.map((s) => s.id)).toEqual(['kept', 'clips']);
    expect(sections[0]!.title).toBe('Kept');
    expect(sections[1]!.title).toBe('Recent');
  });

  it('puts pinned clips and pinned notes under one header', () => {
    // The user pinned them for one reason. Two headers would be filing by implementation
    // rather than by intent.
    const sections = input({
      clips: { pinned: [clip('p1', true)], unpinned: [] },
      notes: [note('n1', true)],
    });

    expect(sections).toHaveLength(1);
    expect(sections[0]!.rows.map((r) => r.type)).toEqual(['clip', 'note']);
  });

  it('leaves an unpinned note out of "Kept"', () => {
    const sections = input({ notes: [note('n1'), note('n2')] });
    expect(sections).toHaveLength(0);
  });

  it('never lists applications', () => {
    // A list of every installed bundle is noise, and Rust answers an empty filter with
    // nothing anyway (`AppCatalog::candidates`). "Applications once you type" is the same
    // bargain Spotlight makes.
    const sections = input({ apps: [app('app.safari')] });
    expect(flatten(sections)).toHaveLength(0);
  });

  it('draws no header when the history is the only section', () => {
    // A lone "Recent" over the whole window is a label with nothing to distinguish it
    // from, which is decoration rather than information.
    const sections = input({ clips: { pinned: [], unpinned: [clip('r1')] } });
    expect(sections).toHaveLength(1);
    expect(sections[0]!.title).toBe('');
  });
});

describe('a mixed search', () => {
  it('groups by type, clips first when the query is not naming an app', () => {
    // Clips lead for content searches because that is the common intent by a wide margin.
    const sections = input({
      query: 'webhook',
      clips: { pinned: [], unpinned: [clip('c1')] },
      notes: [note('n1')],
      apps: [app('app.slack', 'Slack')],
    });

    expect(sections.map((s) => s.title)).toEqual(['Clips', 'Notes', 'Applications']);
  });

  it('puts applications first when the query is naming one', () => {
    // "if i type 'out' to open Outlook (as an example) then I may have a lot of Clips above
    // it, which means the launcher becomes slow as i have to move quite far down the list."
    //
    // Clips-always-first is right for content searches and wrong for launcher use, so the
    // order follows intent rather than a fixed rule.
    const sections = input({
      query: 'out',
      clips: { pinned: [], unpinned: [clip('c1'), clip('c2')] },
      apps: [app('app.outlook', 'Microsoft Outlook')],
    });

    expect(sections.map((s) => s.title)).toEqual(['Applications', 'Clips']);
    // And the app is the first row, so ↵ launches it with no arrowing at all.
    expect(sections[0]!.rows[0]!.type).toBe('app');
  });

  it('omits a section with no hits rather than showing an empty one', () => {
    const sections = input({ query: 'sla', apps: [app('app.slack')] });
    expect(sections.map((s) => s.id)).toEqual(['apps']);
  });

  it('caps each type so none can bury the others', () => {
    // Without caps a query matching 300 clips pushes Notes and Applications off the bottom,
    // and the user concludes Dibs cannot find their note.
    const sections = input({
      query: 'x',
      clips: {
        pinned: [],
        unpinned: Array.from({ length: 40 }, (_, i) => clip(`c${i}`)),
      },
      notes: Array.from({ length: 40 }, (_, i) => note(`n${i}`)),
      apps: Array.from({ length: 40 }, (_, i) => app(`app.${i}`)),
    });

    const byId = new Map(sections.map((s) => [s.id, s.rows.length]));
    expect(byId.get('clips')).toBe(MIXED_CAPS.clips);
    expect(byId.get('notes')).toBe(MIXED_CAPS.notes);
    expect(byId.get('apps')).toBe(MIXED_CAPS.apps);
  });

  it('counts a pinned clip against the clip cap rather than exempting it', () => {
    // Pinned is not its own section while searching: the user is looking for something, and
    // "pinned" is a fact about a clip rather than a reason to break the results in two.
    const sections = input({
      query: 'x',
      clips: {
        pinned: Array.from({ length: 6 }, (_, i) => clip(`p${i}`, true)),
        unpinned: Array.from({ length: 6 }, (_, i) => clip(`u${i}`)),
      },
    });

    expect(sections).toHaveLength(1);
    expect(sections[0]!.rows).toHaveLength(MIXED_CAPS.clips);
    // And the pinned ones come first within it.
    expect(sections[0]!.rows[0]!.id).toBe('p0');
  });
});

/**
 * There are no scope cases here, and that is deliberate rather than an omission.
 *
 * ⌘2/⌘3/⌘4 keep their **dedicated renderers** — the windowed clip list with its own pinned
 * section, `AppList`, `NoteList` — because each is better at its one type than a generic
 * mixed list can be, and because the clip history is up to a million rows and genuinely needs
 * windowing. This module is only the ⌘1 view. Narrowing therefore removes the caps by not
 * coming through here at all.
 */
describe('the flat keyboard sequence', () => {
  it('walks out of one section and into the next', () => {
    // This is what makes sections a *presentation* detail. A per-section cursor would be
    // four cursors to keep in step and a ↓ that stops at a boundary for no visible reason.
    const sections = input({
      query: 'x',
      clips: { pinned: [], unpinned: [clip('c1')] },
      notes: [note('n1')],
      apps: [app('a1')],
    });

    const flat = flatten(sections);
    expect(flat.map((r) => r.type)).toEqual(['clip', 'note', 'app']);
    expect(rowAt(sections, 1)?.id).toBe('n1');
    expect(rowAt(sections, 99)).toBeUndefined();
  });

  it('finds a row by identity, not by id alone', () => {
    // "Unique in practice" is not a property to build a selection on.
    const sections = input({
      query: 'x',
      clips: { pinned: [], unpinned: [clip('same')] },
      notes: [note('same')],
    });

    expect(indexOf(sections, { type: 'note', id: 'same', note: note('same') })).toBe(1);
    expect(indexOf(sections, { type: 'app', id: 'nope', app: app('nope') })).toBe(-1);
  });
});

describe('row labels', () => {
  it('names every type, because a mixed list has to say what a row is', () => {
    expect(rowTypeLabel('clip')).toBe('Clip');
    expect(rowTypeLabel('note')).toBe('Note');
    expect(rowTypeLabel('app')).toBe('Application');
  });
});

describe('whether a query is aiming at an application', () => {
  it('accepts a prefix of the title, or of any word in it', () => {
    // `out` for Outlook, `word` for Microsoft Word, `code` for Visual Studio Code — the names
    // people actually type.
    expect(looksLikeALaunch('out', [app('a', 'Microsoft Outlook')])).toBe(true);
    expect(looksLikeALaunch('word', [app('a', 'Microsoft Word')])).toBe(true);
    expect(looksLikeALaunch('code', [app('a', 'Visual Studio Code')])).toBe(true);
    expect(looksLikeALaunch('SAF', [app('a', 'Safari')])).toBe(true);
  });

  it('rejects a mere fuzzy hit, which almost any three letters produce', () => {
    // The trap this avoids: `ort` matches "Microsoft Word" as a subsequence, and promoting
    // applications on that basis would put them first permanently — the reported bug with the
    // sides swapped.
    expect(looksLikeALaunch('ort', [app('a', 'Microsoft Word')])).toBe(false);
    expect(looksLikeALaunch('tlk', [app('a', 'Microsoft Outlook')])).toBe(false);
  });

  it('rejects a single character, which is not a statement of intent', () => {
    expect(looksLikeALaunch('o', [app('a', 'Microsoft Outlook')])).toBe(false);
  });

  it('rejects a long query, because nobody types a sentence to launch an app', () => {
    // Past a handful of characters the user is describing content, and a clip match is the
    // better guess again.
    const long = 'o'.repeat(LAUNCH_QUERY_MAX_CHARS + 1);
    expect(looksLikeALaunch(long, [app('a', `${long}pp`)])).toBe(false);
  });

  it('rejects an empty or blank query', () => {
    expect(looksLikeALaunch('', [app('a', 'Safari')])).toBe(false);
    expect(looksLikeALaunch('   ', [app('a', 'Safari')])).toBe(false);
  });
});

describe('what the query has meant before', () => {
  it('puts the learned row first inside its own section', () => {
    // Alfred's Top Result Keyword Latching, Raycast's query-keyed frecency, Tuna's remembered
    // queries — all three bind the preference to the exact string typed and retrain in two or
    // three picks. That is why the right thing is first, and it is not fuzzy matching.
    const sections = input({
      query: 'out',
      clips: { pinned: [], unpinned: [clip('c1'), clip('c2'), clip('c3')] },
      latches: [latch('clip', 'c3', 1)],
    });

    expect(sections[0]!.rows[0]!.id).toBe('c3');
    // And the rest keep their own source's order — that order is match quality, and this has no
    // business second-guessing it.
    expect(sections[0]!.rows.slice(1).map((r) => r.id)).toEqual(['c1', 'c2']);
  });

  it('brings the learned row’s whole section to the front', () => {
    // The reported problem: "if i type 'out' to open Outlook ... I may have a lot of Clips above
    // it". Once `out` has meant Outlook, `out` means Outlook — with no heuristic involved.
    //
    // A whole *section* moves, not the row: lifting the row out would put an application under a
    // "Clips" header, which is the one thing grouping exists to prevent.
    const sections = input({
      query: 'zzz',
      clips: { pinned: [], unpinned: [clip('c1'), clip('c2')] },
      apps: [app('app.outlook', 'Microsoft Outlook')],
      latches: [latch('app', 'app.outlook', 1)],
    });

    expect(sections.map((s) => s.title)).toEqual(['Applications', 'Clips']);
    expect(sections[0]!.rows[0]!.id).toBe('app.outlook');
  });

  it('cannot conjure a row the query did not match', () => {
    // Latching reorders what already matched. It is not a search path, so a learned target that
    // is not in this result set simply does not appear — which is what keeps it from being able
    // to show something irrelevant with confidence.
    const sections = input({
      query: 'zzz',
      clips: { pinned: [], unpinned: [clip('c1')] },
      latches: [latch('app', 'app.absent', 1)],
    });

    expect(flatten(sections).map((r) => r.id)).toEqual(['c1']);
  });

  it('never lets a past choice outrank a better textual match across tiers', () => {
    // Sol #315 and Cerebro #313 (open since May 2017) both check "has this ever been chosen"
    // before comparing match quality, so one historical pick outranks every exact prefix match
    // forever — typing `cal` surfaces an app called "Cap". Kunkun #131 is the same class.
    //
    // Here the query is a genuine prefix of the app, so Applications lead on *match* grounds;
    // a latch on a clip must reorder within Clips and must not drag Clips above Applications.
    const sections = input({
      query: 'out',
      clips: { pinned: [], unpinned: [clip('c1'), clip('c2')] },
      apps: [app('app.outlook', 'Microsoft Outlook')],
      latches: [latch('clip', 'c2', 1)],
    });

    expect(sections[0]!.title).toBe('Applications');
    const clips = sections.find((s) => s.id === 'clips');
    expect(clips!.rows[0]!.id).toBe('c2');
  });

  it('does nothing at all when nothing has been learned', () => {
    // The ordinary case, and the one that has to stay correct: every list must be right without
    // latching, because latching refines an order rather than creating one.
    const withNone = input({
      query: 'webhook',
      clips: { pinned: [], unpinned: [clip('c1'), clip('c2')] },
    });
    const withEmpty = input({
      query: 'webhook',
      clips: { pinned: [], unpinned: [clip('c1'), clip('c2')] },
      latches: [],
    });

    expect(flatten(withNone).map((r) => r.id)).toEqual(['c1', 'c2']);
    expect(flatten(withEmpty).map((r) => r.id)).toEqual(['c1', 'c2']);
  });
});

describe('conversations in the list', () => {
  function chat(id: string, title = `chat ${id}`) {
    return {
      id,
      title,
      provider: 'anthropic',
      model: 'claude-opus-5',
      createdAt: '2026-09-01T00:00:00.000Z',
      updatedAt: '2026-09-01T00:00:00.000Z',
      messageCount: 2,
      preview: `question ${id}`,
    };
  }

  it('is a section of its own, last', () => {
    // "how do i ever get back to that specific Ask AI?" — by typing a word from it. Last,
    // because a query is far more often about a clip than about a transcript.
    const sections = input({
      clips: { pinned: [], unpinned: [clip('c1')] },
      notes: [note('n1')],
      apps: [app('a1')],
      chats: [chat('v1')],
      query: 'deploy',
    });

    expect(sections.map((s) => s.id)).toEqual(['clips', 'notes', 'apps', 'chats']);
    expect(sections.at(-1)!.title).toBe('Conversations');
  });

  it('never appears on an empty query', () => {
    // The opening view is what you kept. A conversation is not something you pinned, and
    // three of them on every launch would push the history down to answer a question
    // nobody has asked yet.
    const sections = input({
      clips: { pinned: [clip('p1', true)], unpinned: [] },
      chats: [chat('v1')],
      query: '',
    });

    expect(sections.map((s) => s.id)).not.toContain('chats');
  });

  it('is capped, like every other kind', () => {
    const many = Array.from({ length: 12 }, (_, i) => chat(`v${i}`));
    const sections = input({ chats: many, query: 'deploy' });

    expect(sections[0]!.rows).toHaveLength(MIXED_CAPS.chats);
  });

  it('can lead when the query has learned it means a conversation', () => {
    // The latch is the only thing allowed to put a transcript above a clip — and it is
    // allowed to, because by then the user has said so for this exact query. Without it
    // the ordering would be a rule the user cannot influence.
    const sections = input({
      clips: { pinned: [], unpinned: [clip('c1')] },
      chats: [chat('v1')],
      query: 'deploy',
      latches: [latch('chat', 'v1', 0)],
    });

    expect(sections[0]!.id).toBe('chats');
  });

  it('calls a conversation row a Conversation', () => {
    expect(rowTypeLabel('chat')).toBe('Conversation');
  });
});

describe('the answer row', () => {
  const ANSWER: Answer = {
    query: '2+2',
    kind: 'calculation',
    expression: '2+2',
    text: '4',
    valueToPaste: '4',
    subtitle: 'Arithmetic',
    needsLive: false,
    pending: false,
    fetchOnEnter: false,
  };

  it('leads, ahead of everything', () => {
    // The one section whose position is not negotiable, because it is not a guess. Every
    // other section is things that *might* be what you meant; `2+2` has one answer, and
    // `actions::calc` refused everything it was unsure about in order to say so.
    const sections = input({
      clips: { pinned: [], unpinned: [clip('c1')] },
      apps: [app('app.two', 'Twofold')],
      calc: ANSWER,
      query: '2+2',
    });

    expect(sections[0]!.id).toBe('calc');
    expect(sections[0]!.title).toBe('Answer');
  });

  it('leads even when the query is naming an application', () => {
    // `looksLikeALaunch` promotes Applications, and it still must not outrank an answer:
    // a query that computes is a statement, not a guess about intent.
    const sections = input({
      apps: [app('app.two', 'Two Dots')],
      calc: ANSWER,
      query: 'two',
    });

    expect(sections.map((s) => s.id)).toEqual(['calc', 'apps']);
  });

  it('leads even when a latch has learned something else for this query', () => {
    // The latch reorders *guesses*. `2+2` is not a preference, and no amount of past
    // clicking makes a clip the answer to it.
    const sections = input({
      clips: { pinned: [], unpinned: [clip('c1')] },
      calc: ANSWER,
      query: '2+2',
      latches: [latch('clip', 'c1', 0)],
    });

    expect(sections[0]!.id).toBe('calc');
  });

  it('is absent when the query does not compute', () => {
    // `null` is the ordinary answer. Five gates in Rust exist to make it so, because a
    // calculator that hijacks `Safari` is worse than no calculator.
    const sections = input({
      clips: { pinned: [], unpinned: [clip('c1')] },
      calc: null,
      query: 'safari',
    });

    expect(sections.map((s) => s.id)).not.toContain('calc');
  });

  it('is never shown on an empty query', () => {
    const sections = input({ clips: { pinned: [clip('p1', true)], unpinned: [] }, calc: ANSWER });
    expect(sections.map((s) => s.id)).not.toContain('calc');
  });

  it('is keyed by the query, so the cursor stays on it as you keep typing', () => {
    // A computed row has no other stable identity, and `indexOf` compares type and id — so
    // this is what stops the selection jumping off the answer at the next keystroke.
    const sections = input({ calc: ANSWER, query: ' 2+2 ' });
    expect(sections[0]!.rows[0]!.id).toBe('2+2');
  });

  it('is not latchable, because there is nothing to learn', () => {
    // Two reasons, either sufficient: Rust's `LatchTargetKind` has no `calc` variant and
    // would reject it, and an answer was never chosen among alternatives — recording it
    // would add a latch row for every arithmetic expression ever typed.
    const sections = input({ calc: ANSWER, query: '2+2' });
    expect(latchKind(sections[0]!.rows[0]!)).toBeNull();
  });

  it('calls itself an Answer', () => {
    expect(rowTypeLabel('calc')).toBe('Answer');
  });
});
