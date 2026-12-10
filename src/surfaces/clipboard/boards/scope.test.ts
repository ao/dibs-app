/**
 * `@boards`' corpora (design §3.5, §9) through `prefix.ts`'s own functions, and where boards and a
 * board's clips go in the field (`sections.ts`).
 */
import { describe, expect, it } from 'vitest';
import type { Clip } from '@dibs/api';
import { chipFromTyping, routeField, scopeForWord, scopeMatches } from '../prefix';
import type { Section } from '../rows';
import { makeClip } from '../testing';
import type { BoardSummary } from './boardsIpc';
import {
  ERASE_ASK,
  ERASE_EVERYTHING_ERASES_CONVERSATIONS,
  ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS,
  eraseEverythingKeeps,
} from './eraseCopy';
import { boardClipSections, boardListSections, boardsInAll, foldBoardName, narrow, placeBoards } from './sections';

function board(name: string, over: Partial<BoardSummary> = {}): BoardSummary {
  return { id: `b-${name}`, name, clipCount: 0, firstPreview: null, updatedAt: '2026-10-29T10:00:00Z', ...over };
}

const BOARDS = [board('Acme'), board('Recipes'), board('Acme Launch'), board('Trips')];

describe('`@boards` ALWAYS', () => {
  it.each([
    ['@boards', '@boards '],
    ['@board', '@board '],
    ['＠boards', '＠boards '],
    ['@BOARDS', '@BOARDS '],
  ])('makes the Boards chip from %j and a space', (prev, next) => {
    expect(chipFromTyping({ prev, next, pasted: false })?.scope).toBe('boards');
  });

  it('is offered as a row from its start', () => {
    expect(scopeMatches('bo').map((m) => m.word)).toEqual(['boards']);
    const route = routeField({ text: '@bo', pasted: false });
    expect(route.kind === 'scopes' && route.matches.map((m) => m.word)).toEqual(['boards']);
    expect(scopeForWord('board')).toBe('boards');
  });
});

describe('`@boards` NEVER', () => {
  it.each([
    ['pasted', { prev: '', next: '@boards ', pasted: true }],
    ['after a leading space', { prev: ' @boards', next: ' @boards ', pasted: false }],
    ['a longer word', { prev: '@boardsx', next: '@boardsx ', pasted: false }],
    ['no space yet', { prev: '@board', next: '@boards', pasted: false }],
    ['typed in one go', { prev: '', next: '@boards ', pasted: false }],
  ])('makes a chip when %s', (_why, change) => {
    expect(chipFromTyping(change)).toBeNull();
  });

  it.each(['me@boards.io', '#boards', 'boards', ' @boards'])('routes %j as a plain search', (text) => {
    expect(routeField({ text, pasted: false }).kind).toBe('all');
  });
});

const rowsOf = (sections: readonly Section[]) => sections.flatMap((s) => s.rows);
const ids = (sections: readonly Section[]) => rowsOf(sections).map((r) => r.id);

describe('the boards list', () => {
  it('is every board in order, then "New board…"', () => {
    expect(ids(boardListSections(BOARDS, ''))).toEqual(['board:b-Acme', 'board:b-Recipes', 'board:b-Acme Launch', 'board:b-Trips', 'board:new']);
    const last = rowsOf(boardListSections(BOARDS, '')).at(-1);
    expect(last).toMatchObject({ type: 'board', board: { kind: 'new', name: '' } });
  });

  it('narrows by a word of the name, then fuzzily, and offers a name no board has', () => {
    expect(ids(boardListSections(BOARDS, 'lau'))).toEqual(['board:b-Acme Launch', 'board:new']);
    expect(rowsOf(boardListSections(BOARDS, 'lau')).at(-1)).toMatchObject({ board: { kind: 'new', name: 'lau' } });
  });

  it('offers nothing new for a name a board already has, whatever its case or width', () => {
    for (const typed of ['acme', 'ACME', 'ａｃｍｅ', ' Acme  ']) {
      expect(ids(boardListSections(BOARDS, typed))).not.toContain('board:new');
    }
    expect(foldBoardName('Acme   Launch')).toBe(foldBoardName('acme launch'));
  });
});

describe('a board’s clips', () => {
  const clips: Clip[] = [
    makeClip({ id: 'c1', previewText: 'the invoice for Acme' }),
    makeClip({ id: 'c2', previewText: 'a postcode', meta: { label: 'Office address' } }),
    makeClip({ id: 'c3', previewText: 'lunch order' }),
  ];

  it('are clip rows in the board’s order, so every clip key works on them', () => {
    const rows = rowsOf(boardClipSections(board('Acme'), clips, '', 'fuzzy'));
    expect(rows.map((r) => (r.type === 'clip' ? r.ranked.clip.id : r.type))).toEqual(['c1', 'c2', 'c3']);
  });

  it('narrow by text or by name, dropping what matches neither', () => {
    expect(narrow(clips, 'office', 'fuzzy').map((r) => r.clip.id)).toEqual(['c2']);
    expect(narrow(clips, 'lunch', 'exact').map((r) => r.clip.id)).toEqual(['c3']);
  });

  it('say how to fill an empty board, and when nothing matched', () => {
    expect(rowsOf(boardClipSections(board('Acme'), [], '', 'fuzzy'))[0]).toMatchObject({ board: { kind: 'empty' } });
    expect(rowsOf(boardClipSections(board('Acme'), clips, 'zebra', 'exact'))[0]).toMatchObject({ board: { kind: 'none', text: 'zebra' } });
  });
});

describe('boards in All', () => {
  it('show from two characters that start a word of a name, at most three', () => {
    expect(boardsInAll(BOARDS, 'a')).toBeNull();
    expect(boardsInAll(BOARDS, 'ac')?.rows.map((r) => r.id)).toEqual(['board:b-Acme', 'board:b-Acme Launch']);
    expect(boardsInAll(BOARDS, 'launch')?.rows.map((r) => r.id)).toEqual(['board:b-Acme Launch']);
    expect(boardsInAll(BOARDS, 'cme')).toBeNull();
    const many = Array.from({ length: 6 }, (_, i) => board(`Work ${i}`));
    expect(boardsInAll(many, 'wo')?.rows).toHaveLength(3);
  });

  it('go after Notes — or the vault, or the clips — and never onto the Help sheet', () => {
    const s = (...names: string[]) => names.map((id) => ({ id }));
    const boards = { id: 'boards' };
    expect(placeBoards(s('clips', 'notes', 'apps', 'ask'), boards).map((x) => x.id)).toEqual(['clips', 'notes', 'boards', 'apps', 'ask']);
    expect(placeBoards(s('clips', 'apps', 'ask'), boards).map((x) => x.id)).toEqual(['clips', 'boards', 'apps', 'ask']);
    expect(placeBoards(s('apps', 'ask'), boards).map((x) => x.id)).toEqual(['apps', 'boards', 'ask']);
    expect(placeBoards(s('help'), boards).map((x) => x.id)).toEqual(['help']);
    expect(placeBoards(s('clips'), null).map((x) => x.id)).toEqual(['clips']);
  });
});

describe('Erase everything’s sentence', () => {
  it('says what the constants decide', () => {
    expect(eraseEverythingKeeps()).toBe(
      ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS
        ? `Notes, snippets and board names are kept. ${ERASE_ASK}`
        : `Notes are kept; boards and snippets are erased too. ${ERASE_ASK}`,
    );
    expect(ERASE_ASK).toMatch(ERASE_EVERYTHING_ERASES_CONVERSATIONS ? /conversations on this Mac are erased as well/ : /are kept too/);
  });
});

describe('Erase everything erases the boards and the snippets (owner ruling 3, 2026-10-29)', () => {
  it('the constant is the owner’s, and the sheet says so: notes are kept, boards and snippets go', () => {
    expect(ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS).toBe(false);
    expect(eraseEverythingKeeps()).toMatch(/^Notes are kept; boards and snippets are erased too\. /);
  });
});

describe('Erase everything erases Ask’s conversations (the owner’s decision, 2026-11-05)', () => {
  it('the constant is the owner’s, and the sheet says so — of this Mac’s, which are the only ones it erases', () => {
    // The bug hunt (F2-3) made the sheet say they were kept; the owner reversed the erase, not the copy.
    expect(ERASE_EVERYTHING_ERASES_CONVERSATIONS).toBe(true);
    expect(eraseEverythingKeeps()).toBe('Notes are kept; boards and snippets are erased too. Ask’s conversations on this Mac are erased as well.');
    expect(eraseEverythingKeeps()).not.toMatch(/kept too|⌘Y/);
  });
});

describe('a regex that is not a pattern, inside a board (bug hunt 040, nit)', () => {
  it('says so — the clip list’s sentence — rather than "Nothing on Acme"', () => {
    const acme = board('Acme', { clipCount: 1 });
    const [section] = boardClipSections(acme, [makeClip({ id: 'one', previewText: 'first clip' })], '(unclosed', 'regex');
    const row = section!.rows[0]!;
    expect(row.type === 'board' && row.board.kind === 'none' ? row.board.error : null).toEqual(expect.any(String));
    const [plain] = boardClipSections(acme, [makeClip({ id: 'one', previewText: 'first clip' })], 'zzz', 'fuzzy');
    const none = plain!.rows[0]!;
    expect(none.type === 'board' && none.board.kind === 'none' ? none.board.error : 'missing').toBeUndefined();
  });
});
