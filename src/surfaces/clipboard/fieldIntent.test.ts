/**
 * Where "Ask AI" goes in the one field, and what counts as plainly what a query is about — as
 * claims without a DOM.
 *
 * The rules are `fieldIntent.ts`'s module comment. The NEVER lists are inputs a looser rule
 * would get wrong: a field that only starts with `?`, and search hits that must not ride along
 * with a question unasked.
 */
import { describe, expect, it } from 'vitest';
import type { Answer, Clip, LatchedTarget, NoteSummary } from '@dibs/api';
import type { RankedClip } from './results';
import { buildSections, flatten, type Row, type Section } from './rows';
import {
  ANSWER_SECTIONS,
  ASK_ROW_ID,
  PHRASE_MIN_WORDS,
  arrangeField,
  askIntent,
  askPlacement,
  isStrongRow,
  latchShown,
  plainlyAbout,
} from './fieldIntent';

/** `answers::route`'s answer to `100 divided by 12`, as `answer_query` sends it. */
function divided(query: string): Answer {
  return {
    query,
    kind: 'calculation',
    expression: '100 ÷ 12',
    text: '8.333',
    valueToPaste: '8.333',
    subtitle: 'Arithmetic',
    needsLive: false,
    pending: false,
    fetchOnEnter: false,
  };
}

function ranked(id: string, previewText: string, meta: Record<string, unknown> = {}): RankedClip {
  return {
    clip: {
      id,
      kind: 'text',
      previewText,
      pinned: false,
      pinAlias: null,
      copyCount: 1,
      firstCopiedAt: '2026-09-01T00:00:00.000Z',
      lastCopiedAt: '2026-09-01T00:00:00.000Z',
      source: null,
      flavors: [],
      meta,
    } as unknown as Clip,
    spans: [],
    labelSpans: [],
  };
}

function note(id: string, title: string, preview = ''): NoteSummary {
  return {
    id,
    title,
    preview,
    createdAt: '2026-09-01T00:00:00.000Z',
    updatedAt: '2026-09-01T00:00:00.000Z',
    pinned: false,
    pinAlias: null,
  };
}

const clipRow = (c: RankedClip): Row => ({ type: 'clip', id: c.clip.id, ranked: c });
const noteRow = (n: NoteSummary): Row => ({ type: 'note', id: n.id, note: n });

function latch(kind: LatchedTarget['kind'], targetId: string): LatchedTarget {
  return {
    rank: 0,
    latchedQuery: 'q',
    kind,
    targetId,
    choiceCount: 2,
    lastChosenAt: '2026-09-17T10:00:00.000Z',
    exact: true,
  };
}

function sectionsFor(query: string, clips: RankedClip[] = [], notes: NoteSummary[] = []) {
  return buildSections({ clips: { pinned: [], unpinned: clips }, notes, apps: [], query });
}

function shape(sections: readonly Section[]): string[] {
  return sections.map((section) => section.id);
}

describe('the intent of the field', () => {
  it('is nothing for an empty or blank field', () => {
    expect(askIntent('')).toEqual({ question: '', forced: false });
    expect(askIntent('   ')).toEqual({ question: '', forced: false });
  });

  it.each([
    ['? what is a monad', 'what is a monad'],
    ['?  why', 'why'],
    ['？ なぜ', 'なぜ'],
    ['؟ لماذا', 'لماذا'],
    ['? 100 divided by 12', '100 divided by 12'],
    ['? trailing space   ', 'trailing space'],
  ])('ALWAYS forced: %s', (field, question) => {
    expect(askIntent(field)).toEqual({ question, forced: true });
  });

  it.each([
    // Text that merely starts with `?` is a search like any other — a pasted query string above all.
    '?utm_source=newsletter&utm_medium=email',
    '?kubernetes',
    '?',
    '? ',
    '? ?',
    '? -flag',
    // Question-shaped text is not forced either: only the user moves Ask.
    'what is the capital of france',
    'what is 100 divided by 12',
    'explain this regex to me?',
    // A leading space makes the whole text literal, `?` included (`prefix.ts`, G8).
    ' ? what is a monad',
    '\t? why',
  ])('NEVER forced: %s', (field) => {
    expect(askIntent(field).forced).toBe(false);
  });

  it('asks a field that only starts with ? as it was typed', () => {
    expect(askIntent('?utm_source=x')).toEqual({ question: '?utm_source=x', forced: false });
  });
});

describe('where the Ask row goes', () => {
  it('is nowhere for an empty field', () => {
    expect(askPlacement(askIntent(''))).toBe('none');
  });

  it.each(['webhook', 'what is the capital of france', 'what is 100 divided by 12?', '?kubernetes'])(
    'is last for %s',
    (field) => {
      expect(askPlacement(askIntent(field))).toBe('last');
    },
  );

  it('is first only when forced', () => {
    expect(askPlacement(askIntent('? webhook'))).toBe('top');
  });
});

describe('the arranged list', () => {
  it('adds nothing to the empty view', () => {
    const sections = sectionsFor('', [ranked('c1', 'one')]);
    expect(arrangeField({ sections, query: '', ai: true }).sections).toBe(sections);
  });

  it('puts Ask last under a search', () => {
    const plan = arrangeField({ sections: sectionsFor('one', [ranked('c1', 'one')]), query: 'one', ai: true });
    expect(plan.placement).toBe('last');
    expect(shape(plan.sections)).toEqual(['clips', 'ask']);
    expect(flatten(plan.sections).at(-1)).toEqual({
      type: 'ask',
      id: ASK_ROW_ID,
      ask: { question: 'one', enabled: true, forced: false },
    });
  });

  it('puts Ask last under a question too, whatever has or has not matched yet', () => {
    // The sources land at different times; a row whose ↵ leaves the Mac must not be at the top
    // under an unmoved cursor while they do.
    const query = 'what is the capital of france';
    for (const sections of [sectionsFor(query), sectionsFor(query, [ranked('c1', 'travel plans')])]) {
      expect(flatten(arrangeField({ sections, query, ai: true }).sections).at(-1)?.type).toBe('ask');
      expect(flatten(arrangeField({ sections, query, ai: true }).sections).at(0)?.type).toBe(
        sections.length === 0 ? 'ask' : 'clip',
      );
    }
  });

  it('puts Ask first when forced, still below an answer', () => {
    const query = '? 100 divided by 12';
    const answer = buildSections({
      clips: { pinned: [], unpinned: [ranked('c1', 'invoice 100')] },
      notes: [],
      apps: [],
      calc: divided(query),
      query,
    });
    expect(shape(arrangeField({ sections: answer, query, ai: true }).sections)).toEqual(['calc', 'ask', 'clips']);
  });

  it('keeps an answer first and Ask last for a question the calculator settles', () => {
    const query = 'what is 100 divided by 12';
    const answer = buildSections({
      clips: { pinned: [], unpinned: [] },
      notes: [],
      apps: [],
      calc: divided(query),
      query,
    });
    expect(shape(arrangeField({ sections: answer, query, ai: true }).sections)).toEqual(['calc', 'ask']);
  });

  it('slots any answer section ahead of the results, whatever built them', () => {
    expect(ANSWER_SECTIONS.has('answer')).toBe(true);
    const answer = { id: 'answer', title: 'Answer', rows: [] } as unknown as Section;
    const clips: Section = { id: 'clips', title: 'Clips', rows: [clipRow(ranked('c1', 'one'))] };
    expect(shape(arrangeField({ sections: [clips, answer], query: '? one', ai: true }).sections)).toEqual([
      'answer',
      'ask',
      'clips',
    ]);
    expect(shape(arrangeField({ sections: [clips, answer], query: 'one', ai: true }).sections)).toEqual([
      'answer',
      'clips',
      'ask',
    ]);
  });

  it('offers Ask, last, when it is off', () => {
    const query = 'what is the capital of france';
    expect(flatten(arrangeField({ sections: sectionsFor(query), query, ai: false }).sections)).toEqual([
      { type: 'ask', id: ASK_ROW_ID, ask: { question: query, enabled: false, forced: false } },
    ]);
  });

  it('keeps one id for the row, whatever is typed', () => {
    const a = arrangeField({ sections: sectionsFor('one'), query: 'one', ai: true });
    const b = arrangeField({ sections: sectionsFor('one two'), query: 'one two', ai: true });
    expect(flatten(a.sections).at(-1)?.id).toBe(flatten(b.sections).at(-1)?.id);
  });
});

describe('plainly what the query is about', () => {
  const question = 'what is my aws account id';

  it('is a phrase of three words or more found in a clip or a note', () => {
    expect(PHRASE_MIN_WORDS).toBe(3);
    expect(isStrongRow(clipRow(ranked('c', 'notes: what is my AWS account id? 1234')), question)).toBe(true);
    expect(isStrongRow(noteRow(note('n', 'Accounts', 'what is my aws  account id — 1234')), question)).toBe(true);
    expect(isStrongRow(clipRow(ranked('c', 'what is my aws account id: 1234')), `${question}?`)).toBe(true);
  });

  it.each([
    // One- and two-word hits are ordinary search results: exactly what must not ride along unasked.
    ['webhook', 'slack webhook url https://hooks.example/abc'],
    ['deploy runbook', 'drain the queue before the deploy runbook'],
    ['runbook', 'Deploy runbook'],
  ])('NEVER from a short hit: %s in %s', (query, text) => {
    expect(isStrongRow(clipRow(ranked('c', text)), query)).toBe(false);
  });

  it('is a name the query covers', () => {
    expect(isStrongRow(clipRow(ranked('c', '1234-5678', { label: 'AWS account ID' })), question)).toBe(true);
    expect(isStrongRow(noteRow(note('n', 'VPN passwords')), "what's the vpn password")).toBe(true);
    expect(isStrongRow(noteRow(note('n', 'Deploy runbook')), 'deploy runbook')).toBe(true);
    expect(isStrongRow(noteRow(note('n', 'Runbook')), 'runbook')).toBe(true);
  });

  it('reads a vault note by its title and the line the search matched', () => {
    const vault = (title: string, snippet: string): Row => ({
      type: 'vault',
      id: `${title}.md`,
      hit: { path: `Projects/${title}.md`, title, folder: 'Projects', heading: null, snippet, modifiedMs: 0 },
    });
    expect(isStrongRow(vault('Deploy runbook', ''), 'deploy runbook')).toBe(true);
    expect(isStrongRow(vault('Notes', 'what is my aws account id: 1234'), question)).toBe(true);
    expect(isStrongRow(vault('Deploy runbook', ''), 'runbook')).toBe(false);
    expect(isStrongRow(vault('Inbox', 'aws'), question)).toBe(false);
  });

  it('is not one shared word, or a name the query only half mentions', () => {
    expect(
      isStrongRow(clipRow(ranked('c', '1 Main St', { label: 'Address' })), 'what is the address of the eiffel tower'),
    ).toBe(false);
    expect(isStrongRow(noteRow(note('n', 'Eiffel tower visit plan')), 'what is the address of the eiffel tower')).toBe(
      false,
    );
    expect(isStrongRow(noteRow(note('n', 'Deploy runbook')), 'runbook')).toBe(false);
  });

  it('is not a scattered match, which a long clip almost always has', () => {
    const long = ranked('c', 'we had a sync about what the plan is for my account at aws, and the id badge');
    expect(isStrongRow(clipRow(long), question)).toBe(false);
  });

  it('counts a hidden clip by its name, which is all it shows — ranking it sends nothing', () => {
    const hidden = ranked('c', 'GitHub token', { label: 'GitHub token', secret: true });
    expect(isStrongRow(clipRow(hidden), 'what is my github token again')).toBe(true);
  });

  it('is never an application', () => {
    const app: Row = { type: 'app', id: 'app.slack', app: { id: 'app.slack', title: 'Slack', alias: null } };
    expect(isStrongRow(app, 'how do i open slack')).toBe(false);
  });

  it('is this query’s latched row, when that row is the one in question', () => {
    const c1 = clipRow(ranked('c1', 'one'));
    expect(latchShown([latch('clip', 'c1')], [c1])).toBe(true);
    expect(latchShown([latch('app', 'app.whatsapp')], [c1])).toBe(false);
    expect(plainlyAbout(c1, 'webhook', [latch('clip', 'c1')])).toBe(true);
    expect(plainlyAbout(c1, 'webhook', [latch('clip', 'c2')])).toBe(false);
    expect(plainlyAbout(c1, 'webhook', [])).toBe(false);
  });
});
