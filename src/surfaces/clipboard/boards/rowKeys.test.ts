/**
 * A board's and a snippet's keys are rows of the chord table (`keymap/rowChords.ts`), so the Help
 * sheet lists them from the keys themselves — and inside a board ⌥⌫ is what it does there, "remove
 * from board", never the clip's "delete".
 */
import { describe, expect, it } from 'vitest';
import type { Clip } from '@dibs/api';
import schema from '../../../fixtures/settings-schema.json';
import { parseAccelerator } from '../accelerator';
import {
  chordLabel,
  chordsFor,
  dispatchRowChord,
  helpKeys,
  parseRowChords,
  type ChordAccelerators,
  type RowChordEnv,
} from '../keymap/rowChords';
import type { Row } from '../rows';
import { makeClip } from '../testing';
import type { BoardSummary } from './boardsIpc';
import type { SnippetSummary } from '../snippets/snippetsIpc';

function shipped(key: string): string {
  const def = schema.find((entry) => entry.key === key);
  if (def === undefined || typeof def.default !== 'string') throw new Error(`${key} is not a string setting`);
  return def.default;
}

const SHIPPED: ChordAccelerators = {
  preview: shipped('hotkey.togglePreview'),
  pin: shipped('hotkey.pin'),
  rename: shipped('hotkey.rename'),
  secret: shipped('hotkey.secret'),
  openSource: shipped('hotkey.openSource'),
  pasteAs: shipped('hotkey.pasteAs'),
  remove: shipped('hotkey.delete'),
  actions: shipped('hotkey.actions'),
  addToBoard: shipped('hotkey.addToBoard'),
};

const board: BoardSummary = { id: 'b1', name: 'Acme', clipCount: 2, firstPreview: null, updatedAt: '2026-10-29T10:00:00Z' };
const snippet: SnippetSummary = { id: 's1', name: 'sig', preview: 'Best', secret: false, inputs: [], blocked: false, usedAt: null, useCount: 0 };
const clip: Clip = makeClip({ id: 'c1', hash: 'h1', previewText: 'hello' });

const ROWS = {
  board: { type: 'board', id: 'board:b1', board: { kind: 'board', board } } as Row,
  snippet: { type: 'snippet', id: 'snippet:s1', snippet: { kind: 'snippet', match: { summary: snippet, input: null, exact: true } } } as Row,
  clip: { type: 'clip', id: clip.id, ranked: { clip, spans: [], labelSpans: [] } } as Row,
};

function press(accel: string): KeyboardEvent {
  const chord = parseAccelerator(accel);
  if (chord === null) throw new Error(`${accel} names no key`);
  const key = chord.code.startsWith('Key') ? chord.code.slice(3).toLowerCase() : chord.code;
  return new KeyboardEvent('keydown', {
    code: chord.code,
    key,
    metaKey: chord.meta,
    ctrlKey: chord.ctrl,
    altKey: chord.alt,
    shiftKey: chord.shift,
    cancelable: true,
  });
}

function recordingEnv(inBoard: boolean) {
  const ran: string[] = [];
  const note = (verb: string) => () => {
    ran.push(verb);
  };
  const env: RowChordEnv = {
    chords: parseRowChords(SHIPPED),
    preview: note('preview'),
    togglePin: note('pin'),
    startRename: note('rename'),
    toggleSecret: note('secret'),
    openSource: note('openSource'),
    openPasteAs: note('pasteAs'),
    removeClip: note('delete'),
    pasteAliased: () => true,
    openActions: note('actions'),
    copyAnswer: note('copyAnswer'),
    copyVaultLink: () => true,
    revealFile: note('revealFile'),
    copyFilePath: note('copyFilePath'),
    fieldSelecting: () => false,
    inBoard,
    boards: {
      listed: true,
      open: note('board.open'),
      rename: note('board.rename'),
      remove: note('board.delete'),
      move: (_board, direction) => ran.push(`board.move ${direction}`),
      removeHere: note('clip.offBoard'),
      moveHere: (_clip, direction) => ran.push(`clip.move ${direction}`),
      addToBoard: note('clip.addToBoard'),
    },
    snippets: {
      edit: (_summary, focus) => ran.push(`snippet.edit ${focus}`),
      toggleSecret: note('snippet.secret'),
      remove: note('snippet.delete'),
      copy: note('snippet.copy'),
    },
  };
  return { env, ran };
}

const lines = (kind: 'board' | 'snippet') => chordsFor(kind).map((chord) => `${chordLabel(chord.spec(SHIPPED))} ${chord.label}`);

describe('a board row’s keys', () => {
  it('are → to open it, ⌥R to rename it, ⌥⌫ to delete the board, and ⌥⌘↑ ⌥⌘↓ to move it', () => {
    expect(lines('board')).toEqual(['→ open', '⌥R rename', '⌥⌫ delete board', '⌥⌘↑ move up', '⌥⌘↓ move down']);
    for (const [accel, verb] of [
      ['Right', 'board.open'],
      [SHIPPED.rename, 'board.rename'],
      [SHIPPED.remove, 'board.delete'],
      ['Alt+Cmd+Up', 'board.move up'],
    ] as const) {
      const { env, ran } = recordingEnv(false);
      expect(dispatchRowChord(press(accel), ROWS.board, env), accel).toBe(true);
      expect(ran).toEqual([verb]);
    }
  });
});

describe('a board row in All’s Boards section', () => {
  it('opens on →, and leaves renaming, deleting and moving to the @boards chip, where ⌘Z undoes a delete', () => {
    const { env, ran } = recordingEnv(false);
    const inAll = { ...env, boards: { ...env.boards!, listed: false } };
    expect(dispatchRowChord(press('Right'), ROWS.board, inAll)).toBe(true);
    for (const accel of [SHIPPED.rename, SHIPPED.remove, 'Alt+Cmd+Up']) {
      expect(dispatchRowChord(press(accel), ROWS.board, inAll), accel).toBe(false);
    }
    expect(ran).toEqual(['board.open']);
  });
});

describe('a snippet row’s keys', () => {
  it('are → or ⌘E to edit, ⌥R to edit its name, ⌥S to hide or show, ⌥⌫ to delete, ⌘C to copy it filled in', () => {
    expect(lines('snippet')).toEqual(['→ edit', '⌘E edit', '⌥R rename', '⌥S hide or show', '⌥⌫ delete', '⌘C copy, filled in']);
    for (const [accel, verb] of [
      ['Right', 'snippet.edit body'],
      [SHIPPED.rename, 'snippet.edit name'],
      [SHIPPED.secret, 'snippet.secret'],
      [SHIPPED.remove, 'snippet.delete'],
      ['Cmd+C', 'snippet.copy'],
    ] as const) {
      const { env, ran } = recordingEnv(false);
      expect(dispatchRowChord(press(accel), ROWS.snippet, env), accel).toBe(true);
      expect(ran).toEqual([verb]);
    }
  });
});

describe('a clip inside a board', () => {
  it('⌥⌫ takes it off the board and deletes nothing; outside a board ⌥⌫ deletes it', () => {
    const inside = recordingEnv(true);
    expect(dispatchRowChord(press(SHIPPED.remove), ROWS.clip, inside.env)).toBe(true);
    expect(inside.ran).toEqual(['clip.offBoard']);
    const outside = recordingEnv(false);
    expect(dispatchRowChord(press(SHIPPED.remove), ROWS.clip, outside.env)).toBe(true);
    expect(outside.ran).toEqual(['delete']);
  });

  it('⌥⌘↑ and ⌥⌘↓ move it there, and do nothing outside one', () => {
    const inside = recordingEnv(true);
    expect(dispatchRowChord(press('Alt+Cmd+Down'), ROWS.clip, inside.env)).toBe(true);
    expect(inside.ran).toEqual(['clip.move down']);
    const outside = recordingEnv(false);
    expect(dispatchRowChord(press('Alt+Cmd+Down'), ROWS.clip, outside.env)).toBe(false);
  });

  it('"Add to board…" answers its key on any clip row once it has one', () => {
    const bound = { ...recordingEnv(false) };
    const env = { ...bound.env, chords: parseRowChords({ ...SHIPPED, addToBoard: 'Alt+B' }) };
    expect(dispatchRowChord(press('Alt+B'), ROWS.clip, env)).toBe(true);
    expect(bound.ran).toEqual(['clip.addToBoard']);
  });
});

describe('the Help sheet', () => {
  it('lists the board and snippet keys, and ⌥⌫ inside a board as "remove from board"', () => {
    const groups = helpKeys(SHIPPED);
    expect(groups.map((g) => g.kind)).toEqual(expect.arrayContaining(['board', 'snippet']));
    const clipKeys = groups.find((g) => g.kind === 'clip')!.keys.map((k) => `${k.keys} ${k.label}`);
    expect(clipKeys).toContain('⌥⌫ delete');
    expect(clipKeys).toContain('⌥⌫ in a board: remove from board');
    expect(clipKeys).toContain('⌥⌘↓ in a board: move down');
    // Unbound as shipped, "Add to board…" is not named; bound, it is.
    expect(clipKeys.some((k) => k.includes('add to board'))).toBe(false);
    const bound = helpKeys({ ...SHIPPED, addToBoard: 'Alt+B' }).find((g) => g.kind === 'clip')!.keys.map((k) => `${k.keys} ${k.label}`);
    expect(bound).toContain('⌥B add to board…');
  });
});
