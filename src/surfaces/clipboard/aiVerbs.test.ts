/**
 * The one-key verbs — ⌘⇧R rewrite, ⌘⇧S summarise, ⌘⇧T translate — as claims without a DOM: which
 * keystroke is which verb, and what each works on. The rules are `aiVerbs.ts`'s module comment.
 */
import { describe, expect, it } from 'vitest';
import type { Clip, NoteSummary } from '@dibs/api';
import type { Row } from './rows';
import type { VaultHit } from './vaultIpc';
import type { AskSelection } from '../ask/types';
import { VERB_KEYS, verbChord, verbTarget, verbWhileAskIsOff } from './aiVerbs';
import { knowPasswordManagers } from './format';

function key(code: string, mods: Partial<Record<'metaKey' | 'shiftKey' | 'altKey' | 'ctrlKey', boolean>>, typed = '') {
  return { code, key: typed, metaKey: false, shiftKey: false, altKey: false, ctrlKey: false, ...mods };
}

const CMD_SHIFT = { metaKey: true, shiftKey: true };

function clip(previewText: string, over: Partial<Clip> = {}): Row {
  const c = {
    id: 'c1',
    kind: 'text',
    previewText,
    meta: {},
    pinned: false,
    source: { bundleId: 'com.apple.Safari', appName: 'Safari' },
    ...over,
  } as unknown as Clip;
  return { type: 'clip', id: c.id, ranked: { clip: c, spans: [], labelSpans: [] } } as unknown as Row;
}

const NOTE: Row = { type: 'note', id: 'n1', note: { id: 'n1', title: 'Deploy runbook' } as unknown as NoteSummary };
const VAULT_ID = { root: '/vault', device: '1', inode: '2' };
const VAULT: Row = {
  type: 'vault',
  id: 'Work/Plan.md',
  hit: {
    path: 'Work/Plan.md',
    title: 'Plan',
    folder: 'Work',
    heading: 'Goals',
    snippet: '',
    vaultId: VAULT_ID,
  } as unknown as VaultHit,
};
const SELECTION: AskSelection = { text: 'selected', chars: 8, truncated: false, appName: 'Mail', bundleId: null };
const SELECTION_ROW: Row = { type: 'selection', id: 'selection', selection: SELECTION };
const APP: Row = { type: 'app', id: 'app.safari', app: { id: 'app.safari', title: 'Safari', alias: null } };
const ASK: Row = { type: 'ask', id: 'ask', ask: { question: 'teh quick fox', enabled: true, forced: false } };
const CALC: Row = {
  type: 'calc',
  id: '2+2',
  calc: { query: '2+2', kind: 'calculation', expression: '2+2', text: '4', valueToPaste: '4', subtitle: 'Arithmetic', needsLive: false, pending: false, fetchOnEnter: false },
};

describe('verbChord', () => {
  it('reads ⌘⇧R, ⌘⇧S and ⌘⇧T by the physical key', () => {
    expect(verbChord(key('KeyR', CMD_SHIFT, 'R'))).toBe('rewrite');
    expect(verbChord(key('KeyS', CMD_SHIFT, 'S'))).toBe('summarise');
    expect(verbChord(key('KeyT', CMD_SHIFT, 'T'))).toBe('translate');
  });

  it('follows the key, not the letter it types, as every chord in Dibs does (AGENTS.md §2)', () => {
    // On a Russian layout the R key types "К"; on Dvorak the key that types "r" is KeyO. The chord
    // is a position, so the first is rewrite and the second is not.
    expect(verbChord(key('KeyR', CMD_SHIFT, 'К'))).toBe('rewrite');
    expect(verbChord(key('KeyO', CMD_SHIFT, 'R'))).toBeNull();
  });

  it('wants ⌘⇧ exactly', () => {
    // ⌘R is a file row's reveal, ⌘T the shell's Terminal, ⌥⌘ and ⌃ chords are someone else's.
    expect(verbChord(key('KeyR', { metaKey: true }))).toBeNull();
    expect(verbChord(key('KeyS', { shiftKey: true }))).toBeNull();
    expect(verbChord(key('KeyT', { ...CMD_SHIFT, altKey: true }))).toBeNull();
    expect(verbChord(key('KeyR', { ...CMD_SHIFT, ctrlKey: true }))).toBeNull();
    expect(verbChord(key('KeyR', { ctrlKey: true, shiftKey: true }))).toBeNull();
    expect(verbChord(key('KeyA', CMD_SHIFT))).toBeNull();
  });

  it('lists every chord it answers, so the Help sheet cannot name one it does not', () => {
    for (const entry of VERB_KEYS) {
      expect(verbChord(key(entry.code, CMD_SHIFT))).toBe(entry.verb);
    }
    expect(VERB_KEYS.map((entry) => entry.keys)).toEqual(['⌘⇧R', '⌘⇧S', '⌘⇧T']);
  });
});

describe('verbTarget — what the verb works on', () => {
  it('takes the row under the cursor when it has text', () => {
    expect(verbTarget('rewrite', clip('a paragraph'), '')).toEqual({
      source: { kind: 'clip', id: 'c1' },
      label: 'a paragraph',
    });
    expect(verbTarget('summarise', NOTE, 'deploy')).toEqual({ source: { kind: 'note', id: 'n1' }, label: 'Deploy runbook' });
    expect(verbTarget('summarise', VAULT, '')).toEqual({
      source: { kind: 'vault', id: 'Work/Plan.md', vaultId: VAULT_ID, heading: 'Goals' },
      label: 'Plan',
    });
    expect(verbTarget('translate', SELECTION_ROW, '')).toEqual({ source: { kind: 'selection' }, label: 'Selected in Mail' });
  });

  it('refuses a hidden clip before Rust is asked, in Rust’s own words', () => {
    // A hidden clip is absent from every verb (AGENTS.md §1.4), and the field's own text is not a
    // way round that: the user pressed the key on *that* row.
    const hidden = clip('Deploy token', { meta: { label: 'Deploy token', secret: true } });
    expect(verbTarget('rewrite', hidden, 'some text')).toEqual({
      refused: 'Hidden clips are never sent to an AI provider.',
    });
  });

  it('refuses a clip whose secrecy is uncertain before Rust is asked, in Rust’s own words', () => {
    // Re-review (AGENTS §1.1): a password manager's clip, or one its app marked private, is
    // refused by Rust (`UNCERTAIN_TO_AI`); the hub says so before asking it.
    knowPasswordManagers(['com.apple.passwords']);
    const refused = { refused: 'This clip came from a password manager or was marked private by its app, or was made from such a clip, so it is never sent to an AI provider.' };
    expect(verbTarget('summarise', clip('a password', { source: { bundleId: 'com.apple.Passwords', appName: 'Passwords' } }), '')).toEqual(refused);
    expect(verbTarget('rewrite', clip('in private', { meta: { markedConcealed: true } }), '')).toEqual(refused);
    knowPasswordManagers([]);
    expect(verbTarget('rewrite', clip('ordinary'), '')).toEqual({ source: { kind: 'clip', id: 'c1' }, label: 'ordinary' });
  });

  it('refuses a row with no text of its own, rather than sending what was typed to find it', () => {
    // The field holds the search that found the row: "saf" on Safari is not text to rewrite, and
    // sending it would put a search word in front of a model as if the user had written it.
    expect(verbTarget('rewrite', APP, 'saf')).toEqual({ refused: 'Safari has no text to rewrite.' });
    expect(verbTarget('summarise', clip('', { kind: 'image' }), 'notes on it')).toEqual({
      refused: 'An image has no text to summarise.',
    });
    expect(verbTarget('translate', clip('/Users/me/report.pdf', { kind: 'file' }), 'report')).toEqual({
      refused: 'A copied file has no text to translate.',
    });
    expect(verbTarget('rewrite', CALC, '2+2')).toEqual({ refused: 'There is no text on this row to rewrite.' });
  });

  it('works on what is typed only with no row under the cursor, or on the Ask row', () => {
    expect(verbTarget('translate', undefined, '  bonjour  ')).toEqual({
      source: { kind: 'text', text: 'bonjour' },
      label: 'what you typed',
    });
    // On the Ask row, its question: the field without a forcing `? `.
    expect(verbTarget('rewrite', ASK, '? teh quick fox')).toEqual({
      source: { kind: 'text', text: 'teh quick fox' },
      label: 'what you typed',
    });
  });

  it('says there is nothing to work on, by the verb’s own name', () => {
    expect(verbTarget('rewrite', undefined, '')).toEqual({ refused: 'Nothing to rewrite here.' });
    expect(verbTarget('summarise', undefined, '   ')).toEqual({ refused: 'Nothing to summarise here.' });
    expect(verbTarget('translate', undefined, '\t')).toEqual({ refused: 'Nothing to translate here.' });
  });
});

describe('verbWhileAskIsOff', () => {
  it('refuses a rewrite and a summary with where to turn Ask on, and lets translation through', () => {
    // Translation can happen on this Mac with no model (macOS 26's own), so Rust decides it.
    expect(verbWhileAskIsOff('rewrite')).toBe('Ask AI is off, so nothing is rewritten — Settings › Ask turns it on.');
    expect(verbWhileAskIsOff('summarise')).toBe('Ask AI is off, so nothing is summarised — Settings › Ask turns it on.');
    expect(verbWhileAskIsOff('translate')).toBeNull();
  });
});
