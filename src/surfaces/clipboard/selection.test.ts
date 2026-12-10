/**
 * Where the Selection row sits, and that a fresh panel's cursor is never on it — as claims
 * without a DOM. The rules are `selection.ts`'s module comment.
 *
 * The one this file exists for is the second: ↵ on a panel just opened pastes the newest clip,
 * and has since 0.1.0. A row drawn above it that took the cursor would turn that ↵ into "attach
 * what is selected in Safari" for every user, every time, with nothing on screen to say the
 * reflex had changed.
 */
import { describe, expect, it } from 'vitest';
import type { Answer, Clip } from '@dibs/api';
import type { AskSelection } from '../ask/types';
import { flatten, type Row, type Section } from './rows';
import {
  SELECTION_ROW_ID,
  selectionCount,
  selectionPreview,
  startAfterSelection,
  withSelection,
} from './selection';

const SAFARI: AskSelection = {
  text: 'The quick brown fox\njumps over the lazy dog.',
  chars: 44,
  truncated: false,
  appName: 'Safari',
  bundleId: 'com.apple.Safari',
};

function clipRow(id: string): Row {
  const clip = { id, kind: 'text', previewText: id, meta: {}, pinned: false } as unknown as Clip;
  return { type: 'clip', id, ranked: { clip, spans: [], labelSpans: [] } } as unknown as Row;
}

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

const KEPT: Section = { id: 'kept', title: 'Kept', rows: [clipRow('pinned-1')] };
const RECENT: Section = { id: 'clips', title: 'Recent', rows: [clipRow('newest'), clipRow('older')] };
const CALC: Section = { id: 'calc', title: 'Answer', rows: [{ type: 'calc', id: '2+2', calc: ANSWER }] };

describe('withSelection', () => {
  it('puts the selection first, in a section named for the app it came from', () => {
    const placed = withSelection([KEPT, RECENT], SAFARI);
    expect(placed[0]).toEqual({
      id: 'selection',
      title: 'Selected in Safari',
      rows: [{ type: 'selection', id: SELECTION_ROW_ID, selection: SAFARI }],
    });
    expect(placed.slice(1)).toEqual([KEPT, RECENT]);
  });

  it('leads even an answer, which otherwise leads everything', () => {
    // It is not a result of the query — it is what the user was looking at when they opened the
    // panel — so nothing the query finds outranks its place.
    expect(withSelection([CALC, RECENT], SAFARI).map((s) => s.id)).toEqual(['selection', 'calc', 'clips']);
  });

  it('says "Selected text" when the app gave no name', () => {
    expect(withSelection([RECENT], { ...SAFARI, appName: null })[0]!.title).toBe('Selected text');
    expect(withSelection([RECENT], { ...SAFARI, appName: '  ' })[0]!.title).toBe('Selected text');
  });

  it('adds nothing when there is no selection', () => {
    const sections = [KEPT, RECENT];
    expect(withSelection(sections, null)).toBe(sections);
  });

  it('is never drawn over the ? (Help) sheet, which is a page of keys, not things to ask about', () => {
    // The integration hunt's nit, ruled on: the Selection row sat above the Help sheet.
    const help: Section = {
      id: 'help',
      title: 'Help',
      rows: [{ type: 'prefixHelp', id: '/', help: { prefix: '/', label: 'Files' } } as unknown as Row],
    };
    expect(withSelection([help], SAFARI)).toEqual([help]);
  });
});

describe('startAfterSelection — where a cursor nobody moved starts', () => {
  const topOfRest = () => 0;

  it('skips the selection, so ↵ on a fresh panel still pastes the newest clip', () => {
    const rows = flatten(withSelection([RECENT], SAFARI));
    const start = startAfterSelection(rows, topOfRest);
    expect(rows[start]).toMatchObject({ type: 'clip', id: 'newest' });
  });

  it('is the list’s own start when there is no selection', () => {
    expect(startAfterSelection(flatten([RECENT]), topOfRest)).toBe(0);
    // And the rest's own rule is kept, offset past the selection: an answer that is not a
    // strong match sits above the list without taking the cursor (`answerTakesTheCursor`).
    expect(startAfterSelection(flatten([CALC, RECENT]), () => 1)).toBe(1);
    expect(startAfterSelection(flatten(withSelection([CALC, RECENT], SAFARI)), () => 1)).toBe(2);
  });

  it('asks the rest’s rule about the rows after the selection, not about the selection', () => {
    let seen: readonly Row[] = [];
    startAfterSelection(flatten(withSelection([CALC, RECENT], SAFARI)), (rest) => {
      seen = rest;
      return 0;
    });
    expect(seen[0]).toMatchObject({ type: 'calc' });
    expect(seen.some((row) => row.type === 'selection')).toBe(false);
  });

  it('rests on the selection only when it is the only row', () => {
    // Nothing else to start on. ↵ there attaches it and sends nothing, so even this cannot leave
    // the Mac on a reflex.
    expect(startAfterSelection(flatten(withSelection([], SAFARI)), topOfRest)).toBe(0);
  });
});

describe('the row’s one line', () => {
  it('previews the first line, whitespace folded, cut with an ellipsis', () => {
    expect(selectionPreview(SAFARI)).toBe('The quick brown fox jumps over the lazy dog.');
    const long = { ...SAFARI, text: `${'word '.repeat(60)}end` };
    const preview = selectionPreview(long);
    expect(preview.length).toBeLessThanOrEqual(120);
    expect(preview.endsWith('…')).toBe(true);
  });

  it('counts what will be sent, and says when Rust cut it short', () => {
    expect(selectionCount(SAFARI)).toBe('44 characters');
    expect(selectionCount({ ...SAFARI, chars: 32_768, truncated: true })).toBe('32,768 characters · cut short');
    expect(selectionCount({ ...SAFARI, chars: 1 })).toBe('1 character');
  });
});
