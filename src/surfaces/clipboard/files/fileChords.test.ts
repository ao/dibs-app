/**
 * A file row's keys, each doing what the table says and nothing on another row. The table-wide
 * claims — no key twice on one row kind, none on a key every row means, the Help sheet's keys
 * answered — are `keymap/rowChords.test.ts`'s, and hold for these too.
 */
import { describe, expect, it, vi } from 'vitest';
import type { FileHit } from '@dibs/api';
import schema from '../../../fixtures/settings-schema.json';
import { formatAccelerator, parseAccelerator } from '../accelerator';
import { chordsFor, dispatchRowChord, helpKeys, parseRowChords, type RowAccelerators, type RowChordEnv } from '../keymap/rowChords';
import type { Row } from '../rows';
import type { FileChordEnv } from './fileChords';

function shipped(key: string): string {
  const def = schema.find((entry) => entry.key === key);
  if (def === undefined || typeof def.default !== 'string') throw new Error(key);
  return def.default;
}

const SHIPPED: RowAccelerators = {
  preview: shipped('hotkey.togglePreview'),
  pin: shipped('hotkey.pin'),
  rename: shipped('hotkey.rename'),
  secret: shipped('hotkey.secret'),
  openSource: shipped('hotkey.openSource'),
  pasteAs: shipped('hotkey.pasteAs'),
  remove: shipped('hotkey.delete'),
  actions: shipped('hotkey.actions'),
};

const folder: FileHit = { path: '/Users/me/src', display: '~/src', name: 'src', isDir: true, reveals: false, source: 'path', field: '~/src/' };
const file: FileHit = { ...folder, path: '/Users/me/src/a.txt', name: 'a.txt', isDir: false, field: '~/src/a.txt' };
const app: FileHit = { ...folder, path: '/Applications/Evil.app', name: 'Evil.app', reveals: true };

const rowOf = (hit: FileHit): Row => ({ type: 'file', id: hit.path, file: hit });

function press(accel: string): KeyboardEvent {
  // As WebKit would deliver it — `CmdOrCtrl` read as this platform reads it, like the chords.
  const chord = parseAccelerator(accel);
  if (chord === null) throw new Error(accel);
  const key = chord.code.startsWith('Key') ? chord.code.slice(3).toLowerCase() : chord.code;
  return new KeyboardEvent('keydown', { code: chord.code, key, metaKey: chord.meta, ctrlKey: chord.ctrl, altKey: chord.alt, shiftKey: chord.shift, cancelable: true });
}

function world(leftGoesUp = false, caretAtEnd = true) {
  const ran: string[] = [];
  const files: FileChordEnv = {
    into: (f) => ran.push(`into:${f.name}`),
    actions: (f) => ran.push(`actions:${f.name}`),
    up: () => {
      ran.push('up');
      return true;
    },
    leftGoesUp: () => leftGoesUp,
    caretAtEnd: () => caretAtEnd,
    back: () => ran.push('back'),
    forward: () => ran.push('forward'),
    quickLook: (f) => ran.push(`look:${f.name}`),
    terminal: (f) => ran.push(`terminal:${f.name}`),
    pasteAs: (f) => ran.push(`pasteAs:${f.name}`),
  };
  const env: RowChordEnv = {
    chords: parseRowChords(SHIPPED),
    preview: vi.fn(),
    togglePin: vi.fn(),
    startRename: vi.fn(),
    toggleSecret: vi.fn(),
    openSource: vi.fn(),
    openPasteAs: vi.fn(),
    removeClip: vi.fn(),
    pasteAliased: () => false,
    openActions: vi.fn(),
    copyAnswer: vi.fn(),
    copyVaultLink: () => false,
    revealFile: (f) => ran.push(`reveal:${f.name}`),
    copyFilePath: (f) => ran.push(`copy:${f.name}`),
    fieldSelecting: () => false,
    files,
  };
  return { env, ran };
}

describe('a file row’s keys', () => {
  it('→ goes into a folder, and on a file — or an app it only reveals — opens its actions', () => {
    for (const [hit, want] of [
      [folder, 'into:src'],
      [file, 'actions:a.txt'],
      [app, 'actions:Evil.app'],
    ] as const) {
      const { env, ran } = world();
      const event = press('Right');
      expect(dispatchRowChord(event, rowOf(hit), env)).toBe(true);
      expect(event.defaultPrevented).toBe(true);
      expect(ran).toEqual([want]);
    }
  });

  // The 0.3.0 hunt's 13: → always went in or opened the actions, so a caret in the middle of an
  // edited path could not move right. As ←: only at the end of the field.
  it('→ goes in or opens the actions only with the caret at the end; elsewhere it moves the caret', () => {
    for (const hit of [folder, file]) {
      const { env, ran } = world(false, false);
      const event = press('Right');
      dispatchRowChord(event, rowOf(hit), env);
      expect(event.defaultPrevented, hit.name).toBe(false);
      expect(ran, hit.name).toEqual([]);
    }
  });

  it('⌘↑ goes up; ← goes up only at the end of a folder path, and otherwise moves the caret', () => {
    const up = world();
    dispatchRowChord(press('Cmd+Up'), rowOf(file), up.env);
    expect(up.ran).toEqual(['up']);

    const caret = world(false);
    const left = press('Left');
    expect(dispatchRowChord(left, rowOf(file), caret.env)).toBe(true);
    expect(left.defaultPrevented).toBe(false);
    expect(caret.ran).toEqual([]);

    const atEnd = world(true);
    const leftUp = press('Left');
    dispatchRowChord(leftUp, rowOf(file), atEnd.env);
    expect(leftUp.defaultPrevented).toBe(true);
    expect(atEnd.ran).toEqual(['up']);
  });

  it('⌘[ ⌘] ⌘Y ⌘T ⌥↵ ⌘R ⌘C each reach their verb', () => {
    const cases: [string, string][] = [
      ['Cmd+BracketLeft', 'back'],
      ['Cmd+BracketRight', 'forward'],
      [SHIPPED.preview, 'look:a.txt'],
      ['Cmd+T', 'terminal:a.txt'],
      [SHIPPED.pasteAs, 'pasteAs:a.txt'],
      ['Cmd+R', 'reveal:a.txt'],
      ['Cmd+C', 'copy:a.txt'],
    ];
    for (const [accel, verb] of cases) {
      const { env, ran } = world();
      const event = press(accel);
      expect(dispatchRowChord(event, rowOf(file), env), accel).toBe(true);
      expect(ran, accel).toEqual([verb]);
      expect(event.defaultPrevented, accel).toBe(true);
    }
  });

  it('rebinding the preview chord moves Quick Look with it', () => {
    const accels = { ...SHIPPED, preview: 'Alt+Space' };
    const { env, ran } = world();
    const rebound = { ...env, chords: parseRowChords(accels) };
    expect(dispatchRowChord(press(SHIPPED.preview), rowOf(file), rebound)).toBe(false);
    dispatchRowChord(press('Alt+Space'), rowOf(file), rebound);
    expect(ran).toEqual(['look:a.txt']);
    const sheet = helpKeys(accels).find((group) => group.kind === 'file')!;
    expect(sheet.keys.find((key) => key.id === 'file.quickLook')?.keys).toBe('⌥Space');
  });

  it('without the file verbs handed in, the keys are answered and do nothing', () => {
    const { env } = world();
    const bare: RowChordEnv = { ...env, files: undefined };
    for (const chord of chordsFor('file').filter((c) => !['file.reveal', 'file.copyPath'].includes(c.id))) {
      const spec = chord.spec(SHIPPED);
      if (spec.kind !== 'accelerator') continue;
      const event = press(spec.accel);
      expect(() => dispatchRowChord(event, rowOf(file), bare)).not.toThrow();
    }
  });

  it('lists every file key on the Help sheet', () => {
    const group = helpKeys(SHIPPED).find((g) => g.kind === 'file')!;
    const line = group.keys.map((key) => `${key.keys} ${key.label}`);
    expect(line).toEqual([
      '⌘R reveal in Finder',
      '⌘C copy path',
      '→ into a folder, or a file’s actions',
      '⌘↑ up a folder',
      '← up a folder, at the end of a folder path',
      '⌘[ back',
      '⌘] forward',
      `${formatAccelerator(SHIPPED.preview)} Quick Look`,
      '⌘T Terminal there',
      `${formatAccelerator(SHIPPED.pasteAs)} paste as…`,
      // ⌘K is in the table now (`rowChords.ts`'s `fileActionsHotkey`), so the sheet lists it.
      `${formatAccelerator(SHIPPED.actions)} actions`,
    ]);
  });
});
