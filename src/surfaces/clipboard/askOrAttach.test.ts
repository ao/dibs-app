/**
 * What ⌘↵ does on the row under the cursor — attach it, or send the question — as claims without
 * a DOM. The rule is `askOrAttach.ts`'s module comment; these tables are its corpus.
 *
 * The two tables are the two halves of the owner's rule ("nothing is sent until ↵"): the
 * ALWAYS-attach rows are the field holding only that row's own search, where a ⌘↵ that sent would
 * put a search box's contents in front of a model; the ALWAYS-send rows are questions, where a ⌘↵
 * that only attached would swallow the user's question. The property loop then holds the two
 * invariants over many rows and texts no table thought of.
 */
import { describe, expect, it } from 'vitest';
import type { Clip, FileHit, NoteSummary } from '@dibs/api';
import type { VaultHit } from './vaultIpc';
import type { Row } from './rows';
import type { AskSelection } from '../ask/types';
import { askIntent } from './fieldIntent';
import {
  askOrAttach,
  canRideAlong,
  cmdEnterHint,
  isQuestion,
  subjectOf,
  type AttachSubject,
} from './askOrAttach';
import { knowPasswordManagers } from './format';

function clip(previewText: string, over: Partial<Clip> = {}): Row {
  const c = {
    id: `c-${previewText.length}`,
    kind: 'text',
    hash: 'h',
    previewText,
    flavors: [],
    source: { bundleId: 'com.apple.Safari', appName: 'Safari' },
    firstCopiedAt: '2026-09-01T00:00:00.000Z',
    lastCopiedAt: '2026-09-01T00:00:00.000Z',
    copyCount: 1,
    pinned: false,
    pinAlias: null,
    meta: {},
    ...over,
  } as Clip;
  return { type: 'clip', id: c.id, ranked: { clip: c, spans: [], labelSpans: [] } } as unknown as Row;
}

function note(title: string): Row {
  const n = { id: 'n1', title, preview: 'drain the queue', pinned: false, pinAlias: null } as unknown as NoteSummary;
  return { type: 'note', id: n.id, note: n };
}

function vault(title: string): Row {
  const hit = { path: `Work/${title}.md`, title, folder: 'Work', heading: null, snippet: 'a line' } as unknown as VaultHit;
  return { type: 'vault', id: hit.path, hit };
}

function file(path: string): Row {
  const name = path.split('/').pop() ?? path;
  const hit: FileHit = { path, display: path, name, isDir: false, reveals: false, source: 'path' };
  return { type: 'file', id: path, file: hit };
}

function app(title: string, alias: string | null = null): Row {
  return { type: 'app', id: `app.${title.toLowerCase().replace(/\s+/g, '-')}`, app: { id: `app.${title}`, title, alias } };
}

const SELECTION: AskSelection = { text: 'a selected paragraph', chars: 20, truncated: false, appName: 'Safari', bundleId: 'com.apple.Safari' };
const selectionRow: Row = { type: 'selection', id: 'selection', selection: SELECTION };

const HIDDEN = clip('Deploy token', { meta: { label: 'Deploy token', secret: true } });
const IMAGE = clip('Screenshot 2026-10-28', { kind: 'image' });
const FILE_CLIP = clip('/Users/me/report.pdf', { kind: 'file' });
const SAFARI = app('Safari');
const VSCODE = app('Visual Studio Code', 'Code');
const CHROME = app('Google Chrome');

/** The rows that are not things — a computed answer, a verb, a command — which carry nothing. */
const NOT_A_THING: Row[] = [
  { type: 'ask', id: 'ask', ask: { question: 'q', enabled: true, forced: false } },
  { type: 'calc', id: '2+2', calc: { query: '2+2', kind: 'calculation', expression: '2+2', text: '4', valueToPaste: '4', subtitle: 'Arithmetic', needsLive: false, pending: false, fetchOnEnter: false } },
  { type: 'command', id: 'system.restart', command: { id: 'system.restart', title: 'Restart', icon: null } as never },
  { type: 'dibs', id: 'dibs.about', dibs: { id: 'dibs.about', title: 'About Dibs', glyph: 'i' } as never },
  { type: 'prefixHelp', id: '/', help: { prefix: '/', title: 'Files', detail: '', insert: '/' } as never },
  { type: 'scope', id: 'notes', scope: { word: 'notes', scope: 'notes', hint: '' } as never },
  { type: 'scopeEmpty', id: 'scope-empty', empty: { scope: 'vault', query: 'x' } },
  { type: 'chat', id: 'conv-1', chat: { id: 'conv-1', title: 'Old thread' } as never },
];

describe('the ALWAYS-attach corpus: the field holds only that row’s own search', () => {
  // Each of these is a user who found the thing and pressed ⌘↵ to take it along. Sending here
  // would put the search box's contents — "saf", a path — in front of a model as a question.
  const ALWAYS_ATTACH: readonly (readonly [string, Row | AttachSubject, string])[] = [
    ['', clip('slack webhook url https://hooks.example/abc'), 'an empty field on a clip'],
    ['   ', clip('slack webhook url'), 'a field of spaces on a clip'],
    ['', note('Deploy runbook'), 'an empty field on a note'],
    ['', vault('Meeting notes'), 'an empty field on a vault note'],
    ['', file('/Users/me/report.md'), 'an empty field on a file'],
    ['', SAFARI, 'an empty field on an application'],
    ['', selectionRow, 'an empty field on the Selection row'],
    ['webhook', clip('slack webhook url'), 'a word of the clip'],
    ['deploy runbook', note('Deploy runbook'), 'the note’s own title'],
    ['meeting notes', vault('Meeting notes'), 'the vault note’s own title'],
    ['aws account id', clip('aws account id 1234-5678'), 'a three-word search for a clip'],
    ['/Users/me/Doc', file('/Users/me/Documents/plan.md'), 'a path on a file row'],
    ['~/Desktop', file('/Users/me/Desktop/x.png'), 'a home path on a file row'],
    ['/Users/me/My Documents/a b c d', file('/Users/me/My Documents/a b c d'), 'a path of four words is still a path'],
    ['saf', SAFARI, 'a prefix of the application’s name'],
    ['Safari', SAFARI, 'the whole name'],
    ['vsc', VSCODE, 'its initials'],
    ['studio', VSCODE, 'a prefix of one of its words'],
    ['code', VSCODE, 'its other name'],
    ['visual stu', VSCODE, 'a two-word prefix of the name'],
    // Rust matches applications fuzzily (`actions/ranking.rs`): a typo still found the row, and
    // the row is what the user is looking at. Any search on an application row is its own.
    ['chrme', CHROME, 'a fuzzy search that found the application'],
    ['gogle chrm', CHROME, 'two fuzzy words that found it'],
    ['xyz', SAFARI, 'anything that is not a question, on an application row'],
    // Length alone is not a question: four words are a search on a clip like three are.
    ['the slack webhook url', clip('the slack webhook url'), 'four words that are the clip’s own'],
    ['invoice from acme corp', clip('invoice from acme corp, 30 days'), 'four words of an invoice'],
    // An input method writes the full-width forms: they are the same path.
    ['～/Desktop', file('/Users/me/Desktop/x.png'), 'a full-width tilde'],
    ['／Users/me', file('/Users/me/report.md'), 'a full-width solidus'],
    ['〜/Documents', file('/Users/me/Documents/plan.md'), 'the wave dash a Japanese IME types for ~'],
  ];

  for (const [text, row, why] of ALWAYS_ATTACH) {
    it(`attaches, sending nothing: ${why} (${JSON.stringify(text)})`, () => {
      const subject = 'type' in row ? subjectOf(row) : row;
      expect(askOrAttach(text, subject).action).toBe('attach');
    });
  }

  it('keeps what was typed, to be the question — except a path, which is where the file was found', () => {
    // The integration hunt's I1: the field was emptied on every attach, and a request typed before
    // ⌘↵ ("convert to json") was thrown away. What was typed stays, selected, so typing replaces it.
    expect(askOrAttach('webhook', subjectOf(clip('slack webhook url')))).toEqual({ action: 'attach', keep: true });
    expect(askOrAttach('convert to json', subjectOf(clip('invoice json')))).toEqual({ action: 'attach', keep: true });
    expect(askOrAttach('summarise this', subjectOf(selectionRow)).action).toBe('send');
    expect(askOrAttach('in french', subjectOf(selectionRow))).toEqual({ action: 'attach', keep: true });
    expect(askOrAttach('', subjectOf(clip('a clip')))).toEqual({ action: 'attach', keep: false });
    expect(askOrAttach('   ', subjectOf(clip('a clip')))).toEqual({ action: 'attach', keep: false });
    expect(askOrAttach('/Users/me/Doc', subjectOf(file('/Users/me/Documents/plan.md')))).toEqual({ action: 'attach', keep: false });
    expect(askOrAttach('～/Desktop', subjectOf(file('/Users/me/Desktop/x.png')))).toEqual({ action: 'attach', keep: false });
  });
});

describe('the NEVER-send corpus: what is not clearly a question never goes on ⌘↵ alone', () => {
  // The owner's ruling for 0.3.0 (the bug hunt's #13 and I1): ⌘↵ asks the typed text only when
  // it ends with a question mark or starts with a question word. Everything else is kept — on a
  // row that can ride along, as the question of a card with the row attached; on one that cannot,
  // in the field, with a sentence saying how to ask it — and nothing is sent until ↵.
  const NEVER_SEND: readonly (readonly [string, string])[] = [
    ['may invoice', 'a month'],
    ['will smith contract', 'a name'],
    ['list of hosts', 'a list'],
    ['do not disturb', 'a phrase'],
    ['can opener', 'a thing — "can" alone opens nothing'],
    ['can of beans recipe', 'a thing'],
    ['which python', 'a shell command'],
    ['make install', 'another'],
    ['make invoice', 'a search the re-check names'],
    ['fix: typo in readme', 'a commit message'],
    ['fix flaky test', 'a search'],
    ['draft email to ann', 'a draft'],
    ['convert to json', 'the integration hunt’s I1'],
    ['haiku about cats', 'a request with no question word'],
    ['in french', 'a request that is all object'],
    ['you can call me al', '"can" after the first word'],
    ['tell', 'one word, not the phrase'],
    ['help menu', '"help" without "me"'],
    ['writer’s block', 'not "write"'],
    ['explainer video', 'not "explain"'],
  ];
  for (const [text, why] of NEVER_SEND) {
    it(`does not send ${JSON.stringify(text)} (${why}): attaches the row and keeps it, or says how to ask`, () => {
      expect(isQuestion(text)).toBe(false);
      expect(askOrAttach(text, subjectOf(clip('a clip')))).toEqual({ action: 'attach', keep: true });
      const decision = askOrAttach(text, subjectOf(NOT_A_THING[1]!));
      expect(decision.action).toBe('nothing');
      expect(decision.action === 'nothing' && decision.why).toMatch(/question/);
    });
  }

  it('asks it on the Ask row, which the user chose: ⌘↵ there is asking', () => {
    expect(askOrAttach('convert to json', subjectOf(NOT_A_THING[0]!))).toEqual({ action: 'send' });
  });
});

describe('the ALWAYS-send corpus: the field holds a question', () => {
  // A question is the user's own words for a model; attaching instead would sit on it until a ↵
  // they have already pressed once, as ⌘↵.
  const ALWAYS_SEND: readonly (readonly [string, Row | AttachSubject, string])[] = [
    ['what is this?', clip('slack webhook url'), 'a question mark'],
    ['is this valid json', clip('{"a":1}'), 'an opening "is"'],
    ['summarise this', note('Deploy runbook'), 'a verb’s own name, opening it'],
    ['summarize', note('Deploy runbook'), 'the American spelling, alone'],
    ['proofread', vault('Meeting notes'), 'one verb word'],
    ['translate to french', clip('Bonjour'), '"translate"'],
    ['rewrite it shorter', clip('a long paragraph'), '"rewrite"'],
    ['fix the grammar in this paragraph please?', clip('a paragraph'), 'any request, asked with a mark'],
    ['how do I clear its cache', SAFARI, 'a question on an application'],
    ['chrome?', CHROME, 'an application’s own name, asked'],
    ['what is in here?', file('/Users/me/report.md'), 'a question on a file'],
    ['what does this say', selectionRow, 'a question on the Selection row'],
    ['? saf', SAFARI, 'forced with `? `, even over the app’s own search'],
    ['what’s this', clip('x'), 'a curly apostrophe on the opener'],
    ['Could you shorten it', clip('x'), 'a capitalised opener'],
    // The re-check: the unambiguous request openers, restored.
    ['can you summarise this', clip('a long paragraph'), '"can you"'],
    ['Can you make it shorter', clip('a long paragraph'), '"can you", capitalised, before a word that is no opener'],
    ['could you check the dates', clip('x'), '"could you"'],
    ['would you translate it', clip('x'), '"would you"'],
    ['please rewrite this politely', clip('x'), '"please"'],
    ['please find attached', clip('x'), '"please", even where an email says it'],
    ['tell me what this means', clip('x'), '"tell me"'],
    ['help me reply to this', clip('x'), '"help me"'],
    ['explain this error', clip('TypeError: x is undefined'), '"explain"'],
    ['describe the chart', clip('x'), '"describe"'],
    ['define idempotent', NOT_A_THING[1]!, '"define", on a row that carries nothing'],
    ['write a haiku about cats', clip('x'), '"write"'],
    ['compare these two', clip('x'), '"compare"'],
    ['？', clip('x'), 'a full-width question mark alone'],
    ['quel est le sens？', clip('x'), 'a full-width question mark at the end'],
    ['why is it 4', NOT_A_THING[1]!, 'a question on the answer row'],
    ['2+2 in binary?', NOT_A_THING[1]!, 'a question on a row that carries nothing'],
    ['anything at all', NOT_A_THING[0]!, 'anything typed, on the Ask row the user chose'],
  ];

  for (const [text, row, why] of ALWAYS_SEND) {
    it(`sends: ${why} (${JSON.stringify(text)})`, () => {
      const subject = 'type' in row ? subjectOf(row) : row;
      expect(askOrAttach(text, subject)).toEqual({ action: 'send' });
    });
  }
});

describe('rows that cannot ride along', () => {
  it('never attaches a hidden clip, an image or a file clip, and says why when nothing is typed', () => {
    // A hidden clip is absent from every verb, `ai.ask` included (AGENTS.md §1.4); an image and a
    // file carry no text (`actions::carries_text`). An empty ⌘↵ on one has nothing to do, and
    // a key that does nothing must say so (§1.1).
    for (const row of [HIDDEN, IMAGE, FILE_CLIP]) {
      const decision = askOrAttach('', subjectOf(row));
      expect(decision.action).toBe('nothing');
      expect(decision.action === 'nothing' && decision.why).toMatch(/\S/);
    }
    expect(askOrAttach('', subjectOf(HIDDEN))).toEqual({
      action: 'nothing',
      why: 'Hidden clips are never sent to an AI provider — type a question to ask without it.',
    });
  });

  it('sends a question alone from them, as ⌘↵ always has', () => {
    for (const row of [HIDDEN, IMAGE, FILE_CLIP, ...NOT_A_THING]) {
      expect(askOrAttach('what is the weather', subjectOf(row))).toEqual({ action: 'send' });
    }
  });

  it('keeps anything else typed over them, and says how to ask it', () => {
    for (const row of [HIDDEN, IMAGE, FILE_CLIP, ...NOT_A_THING.slice(1)]) {
      const decision = askOrAttach('weather tomorrow', subjectOf(row));
      expect(decision.action, row.type).toBe('nothing');
    }
    expect(askOrAttach('weather tomorrow', subjectOf(HIDDEN))).toEqual({
      action: 'nothing',
      why: 'Hidden clips are never sent to an AI provider — ⌘↵ asks a question: end it with “?”, or press ↵ on the Ask row.',
    });
  });

  it('never attaches a clip Rust will not send — a password manager’s, or one marked private — nor hints that it would', () => {
    // Re-review (AGENTS §1.1): ⌘↵ attached such a row, and the chip then failed in Rust. The hub
    // now knows it as Rust does (`clipUncertain`), and the footer names no ⌘↵ there.
    knowPasswordManagers(['com.1password.1password']);
    const fromManager = clip('vault entry', { source: { bundleId: 'com.1password.1password', appName: '1Password' } });
    const marked = clip('copied in private', { meta: { markedConcealed: true } });
    const madeFromMarked = clip('copied in private, trimmed', { meta: { derivedFromUncertain: true } });
    for (const row of [fromManager, marked, madeFromMarked]) {
      expect(canRideAlong(subjectOf(row))).toBe(false);
      expect(askOrAttach('', subjectOf(row))).toEqual({
        action: 'nothing',
        why: 'This clip came from a password manager or was marked private by its app, or was made from such a clip, so it is never sent to an AI provider — type a question to ask without it.',
      });
      expect(cmdEnterHint('', subjectOf(row), true)).toBeNull();
      expect(askOrAttach('what is the weather', subjectOf(row))).toEqual({ action: 'send' });
    }
    knowPasswordManagers([]);
  });

  it('names each of them as unable to ride along', () => {
    for (const row of [HIDDEN, IMAGE, FILE_CLIP, ...NOT_A_THING]) {
      expect(canRideAlong(subjectOf(row)), row.type).toBe(false);
    }
    expect(canRideAlong(subjectOf(undefined))).toBe(false);
  });

  it('a clip with no text at all carries nothing either', () => {
    expect(canRideAlong(subjectOf(clip('   ')))).toBe(false);
  });
});

describe('isQuestion', () => {
  it('reads an opener by the word, not the letters', () => {
    // `whatsapp` and `howto` are searches; `what` and `how` open questions.
    expect(isQuestion('whatsapp')).toBe(false);
    expect(isQuestion('howto')).toBe(false);
    expect(isQuestion('explainer video')).toBe(false);
    expect(isQuestion('how to')).toBe(true);
  });

  it('counts only question words and the verbs’ own names as openers — none that opens a search', () => {
    // The bug hunt's #13: `may`, `will`, `list`, `do` opened questions, so ⌘↵ on "may invoice"
    // sent a search to a model.
    for (const word of ['what', 'why', 'how', 'when', 'where', 'who', 'is', 'are', 'does', 'did', 'could', 'should', 'would']) {
      expect(isQuestion(`${word} something`), word).toBe(true);
    }
    for (const word of ['summarise', 'summarize', 'translate', 'rewrite', 'proofread', 'shorten']) {
      expect(isQuestion(`${word} it`), word).toBe(true);
    }
    // The re-check: request words that rarely start a search, and the phrases a request opens with.
    for (const word of ['explain', 'describe', 'define', 'write', 'compare', 'please']) {
      expect(isQuestion(`${word} something`), word).toBe(true);
    }
    for (const phrase of ['can you', 'could you', 'would you', 'tell me', 'help me', 'Can You', 'TELL ME']) {
      expect(isQuestion(`${phrase} something`), phrase).toBe(true);
    }
    for (const word of ['may', 'will', 'list', 'do', 'can', 'which', 'make', 'fix', 'give', 'tell', 'help', 'draft', 'reply', 'must', 'has', 'have']) {
      expect(isQuestion(`${word} something`), word).toBe(false);
    }
  });

  it('is never a question when there are no words', () => {
    expect(isQuestion('')).toBe(false);
    expect(isQuestion('   \n\t')).toBe(false);
  });

  it('does not take a mark inside the text for a question', () => {
    // A pasted query string is a search (`fieldIntent`'s forced-`?` rule says the same).
    expect(isQuestion('?utm_source=mail')).toBe(false);
    expect(isQuestion('a?b')).toBe(false);
  });

  it('is never a question for its length alone — only by its first word or its last mark', () => {
    // "invoice from acme corp" is how a clip is searched for; an earlier rule called four words
    // a question and sent it.
    expect(isQuestion('slack webhook url')).toBe(false);
    expect(isQuestion('the slack webhook url')).toBe(false);
    expect(isQuestion('invoice from acme corp payment terms net thirty')).toBe(false);
    expect(isQuestion('invoice from acme corp?')).toBe(true);
    expect(isQuestion('summarise the invoice from acme corp')).toBe(true);
  });
});

describe('the invariants, over many generated rows and texts', () => {
  /** A small seeded generator, so a failure names a case that can be run again. */
  function rng(seed: number): () => number {
    let s = seed >>> 0;
    return () => {
      s = (s * 1664525 + 1013904223) >>> 0;
      return s / 2 ** 32;
    };
  }

  const FRAGMENTS = [
    '', ' ', '  ', '\t', '?', '？', '؟', 'what', 'how', 'is', 'saf', 'Safari', 'vsc', 'code', '/', '~', '/Users', '／', '～', '〜',
    '~/Doc', 'git', 'status', '!', 'deploy', 'runbook', 'webhook', 'explain', 'the', 'a', 'é', '日本', '2+2', '=',
    '@notes', '>', 'please', 'fix', 'url?', '…',
  ];

  const SUBJECTS: AttachSubject[] = [
    ...[clip('slack webhook url'), clip('Deploy runbook text'), HIDDEN, IMAGE, FILE_CLIP, clip(' ')].map(subjectOf),
    subjectOf(note('Deploy runbook')),
    subjectOf(note('')),
    subjectOf(vault('Meeting notes')),
    subjectOf(file('/Users/me/report.md')),
    subjectOf(SAFARI),
    subjectOf(VSCODE),
    subjectOf(app('Cap')),
    subjectOf(selectionRow),
    subjectOf(undefined),
    subjectOf(CHROME),
    ...NOT_A_THING.map(subjectOf),
  ];

  it('never sends from an empty field, and never attaches what cannot ride along', () => {
    const next = rng(20261028);
    for (let i = 0; i < 5000; i += 1) {
      const words = Math.floor(next() * 6);
      let text = '';
      for (let w = 0; w < words; w += 1) {
        text += FRAGMENTS[Math.floor(next() * FRAGMENTS.length)]!;
        if (next() < 0.7) text += ' ';
      }
      const subject = SUBJECTS[Math.floor(next() * SUBJECTS.length)]!;
      const decision = askOrAttach(text, subject);
      const where = `case ${i}: ${JSON.stringify(text)} on ${JSON.stringify(subject)}`;
      if (text.trim() === '') expect(decision.action, where).not.toBe('send');
      if (!canRideAlong(subject)) expect(decision.action, where).not.toBe('attach');
      // Sent only when it is plainly a question, forced with `? `, or asked on the Ask row itself.
      if (decision.action === 'send') {
        expect(isQuestion(text) || askIntent(text).forced || subject.kind === 'ask', where).toBe(true);
      }
      // And a decision that does nothing always says why (§1.1).
      if (decision.action === 'nothing') expect(decision.why.trim(), where).not.toBe('');
    }
  });
});

describe('cmdEnterHint — what the footer says ⌘↵ will do', () => {
  // §1.1: a hint that names what a key does not do is worse than none. The footer said "⌘↵ ask
  // AI" on an empty field over a clip, where ⌘↵ attaches the clip and sends nothing.
  it('says attach where ⌘↵ attaches, and ask where it sends', () => {
    expect(cmdEnterHint('', subjectOf(clip('a clip')), true)).toBe('attach');
    expect(cmdEnterHint('saf', subjectOf(SAFARI), true)).toBe('attach');
    expect(cmdEnterHint('what is this?', subjectOf(clip('a clip')), true)).toBe('ask');
    expect(cmdEnterHint('2+2?', subjectOf(NOT_A_THING[1]!), true)).toBe('ask');
    expect(cmdEnterHint('2+2', subjectOf(NOT_A_THING[1]!), true)).toBeNull();
    expect(cmdEnterHint('convert to json', subjectOf(clip('a clip')), true)).toBe('attach');
  });

  it('names nothing where ⌘↵ does nothing, so the footer can name Ask’s own chord instead', () => {
    expect(cmdEnterHint('', subjectOf(HIDDEN), true)).toBeNull();
    expect(cmdEnterHint('', subjectOf(undefined), true)).toBeNull();
  });

  it('never says attach with Ask off, where ⌘↵ attaches nothing', () => {
    expect(cmdEnterHint('', subjectOf(clip('a clip')), false)).toBeNull();
    expect(cmdEnterHint('saf', subjectOf(SAFARI), false)).toBe('ask');
  });

  it('agrees with askOrAttach on every generated case', () => {
    const texts = ['', ' ', 'saf', 'what?', 'how to', 'webhook', '/Users', '～/x', 'chrme', '2+2'];
    const subjects = [clip('slack webhook url'), HIDDEN, IMAGE, note('Deploy runbook'), file('/Users/me/a.md'), SAFARI, selectionRow, ...NOT_A_THING].map(subjectOf);
    for (const text of texts) {
      for (const subject of subjects) {
        const decision = askOrAttach(text, subject).action;
        const expected = decision === 'attach' ? 'attach' : decision === 'send' ? 'ask' : null;
        expect(cmdEnterHint(text, subject, true), `${JSON.stringify(text)} on ${JSON.stringify(subject)}`).toBe(expected);
      }
    }
  });
});
