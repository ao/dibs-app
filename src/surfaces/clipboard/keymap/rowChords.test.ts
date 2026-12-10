/**
 * The chord table's own claims: no chord means two things on one kind of row, none takes a key
 * every row already means, the ⌥ letters of a clip's name come after its configured ⌥ chords, and
 * every key the Help sheet names is one the row answers to.
 *
 * That the *surface* behaves as it did before the table is the existing suite's claim
 * (`unified.test.tsx`, `ClipboardSurface.test.tsx`, `prefixes.test.tsx` and the rest), and was
 * the condition for moving the chords here: it passed unchanged.
 */
import { describe, expect, it } from 'vitest';
import type { Answer, Clip, FileHit } from '@dibs/api';
import schema from '../../../fixtures/settings-schema.json';
import { matchesChord, parseAccelerator } from '../accelerator';
import type { Row } from '../rows';
import type { VaultHit } from '../vaultIpc';
import {
  chordLabel,
  chordsFor,
  dispatchRowChord,
  helpKeys,
  parseRowChords,
  ROW_CHORDS,
  type ChordAccelerators,
  type RowChordEnv,
  type RowKind,
} from './rowChords';
import { everyRowKeys } from './everyRow';
import { LEVEL_KEYS } from './levelKeys';

/** A setting's shipped default, from the fixture `cargo test` writes out of `schema.rs`. */
function shipped(key: string): string {
  const def = schema.find((entry) => entry.key === key);
  if (def === undefined || typeof def.default !== 'string') throw new Error(`${key} is not a string setting`);
  return def.default;
}

/** The row chords exactly as a fresh install has them. */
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

/**
 * A chord as the Mac reads it, as one comparable string. `CmdOrCtrl` is ⌘ on the only platform
 * Dibs ships on, while jsdom reads it as ⌃ — so two specs that would collide on a Mac must
 * collide here too, whichever way each spelled ⌘.
 */
function macKey(accel: string): string {
  const chord = parseAccelerator(accel.replace(/CmdOrCtrl|CommandOrControl/giu, 'Cmd'));
  if (chord === null) throw new Error(`${accel} names no key`);
  return `${chord.meta ? '⌘' : ''}${chord.ctrl ? '⌃' : ''}${chord.alt ? '⌥' : ''}${chord.shift ? '⇧' : ''}${chord.code}`;
}

const KINDS = Object.keys(ROW_CHORDS) as RowKind[];

const clip: Clip = {
  id: 'c1',
  kind: 'text',
  hash: 'h1',
  previewText: 'hello',
  flavors: [],
  source: { bundleId: null, appName: null },
  firstCopiedAt: '2026-10-28T10:00:00.000Z',
  lastCopiedAt: '2026-10-28T10:00:00.000Z',
  copyCount: 1,
  pinned: false,
  pinAlias: null,
  meta: {},
};
const answer: Answer = {
  query: '2+2',
  kind: 'calculation',
  expression: '2+2',
  text: '4',
  valueToPaste: '4',
  subtitle: 'arithmetic',
  needsLive: false,
  pending: false,
  fetchOnEnter: false,
};
const hit: VaultHit = { path: 'Inbox.md', title: 'Inbox', folder: '', heading: null, snippet: '', modifiedMs: 0 };
const file: FileHit = { path: '/Users/me/a.txt', display: '~/a.txt', name: 'a.txt', isDir: false, reveals: false, source: 'complete' };

const board = { id: 'b1', name: 'Acme', clipCount: 1, firstPreview: null, updatedAt: '2026-10-29T10:00:00Z' };
const snippet = { id: 's1', name: 'sig', preview: 'Best', secret: false, inputs: [], blocked: false, usedAt: null, useCount: 0 };

/** One row of each kind the table has keys for. */
const ROWS: { readonly [K in RowKind]?: Row } = {
  board: { type: 'board', id: 'board:b1', board: { kind: 'board', board } },
  snippet: { type: 'snippet', id: 'snippet:s1', snippet: { kind: 'snippet', match: { summary: snippet, input: null, exact: true } } },
  clip: { type: 'clip', id: clip.id, ranked: { clip, spans: [], labelSpans: [] } },
  app: { type: 'app', id: 'app.safari', app: { id: 'app.safari', title: 'Safari', alias: null } },
  calc: { type: 'calc', id: '2+2', calc: answer },
  vault: { type: 'vault', id: hit.path, hit },
  file: { type: 'file', id: file.path, file },
  settingsPane: {
    type: 'settingsPane',
    id: 'syspane:com.apple.Displays-Settings.extension',
    pane: {
      id: 'syspane:com.apple.Displays-Settings.extension',
      title: 'Displays',
      parent: 'System Settings',
      tier: 0,
      matched: null,
      isPane: true,
      hasPages: true,
      copyable: true,
    },
  },
  note: {
    type: 'note',
    id: 'n1',
    note: { id: 'n1', title: 'Groceries', preview: '', createdAt: '', updatedAt: '', pinned: false, pinAlias: null },
  },
};

/** An env whose every verb records that it ran, at the given chords. */
function recordingEnv(accels: ChordAccelerators = SHIPPED) {
  const ran: string[] = [];
  const note = (verb: string) => () => {
    ran.push(verb);
  };
  const env: RowChordEnv = {
    chords: parseRowChords(accels),
    preview: note('preview'),
    togglePin: note('pin'),
    startRename: note('rename'),
    toggleSecret: note('secret'),
    openSource: note('openSource'),
    openPasteAs: note('pasteAs'),
    removeClip: note('remove'),
    pasteAliased: (alias) => {
      ran.push(`alias:${alias}`);
      return true;
    },
    openActions: note('actions'),
    copyAnswer: note('copyAnswer'),
    copyVaultLink: (event) => {
      event.preventDefault();
      ran.push('copyVaultLink');
      return true;
    },
    revealFile: note('revealFile'),
    copyFilePath: note('copyFilePath'),
    fieldSelecting: () => false,
    boards: {
      listed: true,
      open: note('board.open'),
      rename: note('board.rename'),
      remove: note('board.delete'),
      move: note('board.move'),
      removeHere: note('clip.offBoard'),
      moveHere: note('clip.move'),
      addToBoard: note('clip.addToBoard'),
    },
    snippets: {
      edit: note('snippet.edit'),
      toggleSecret: note('snippet.secret'),
      remove: note('snippet.delete'),
      copy: note('snippet.copy'),
    },
    settingsPanes: {
      pages: note('settingsPane.pages'),
      openPane: note('settingsPane.openPane'),
      copyLink: note('settingsPane.copyLink'),
    },
    makeSticky: (id, name) => {
      ran.push(`makeSticky:${id}:${name}`);
    },
  };
  return { env, ran };
}

/** The keystroke an accelerator describes, as WebKit would deliver it. */
function press(accel: string): KeyboardEvent {
  const chord = parseAccelerator(accel);
  if (chord === null) throw new Error(`${accel} names no key`);
  const key = chord.code.startsWith('Key')
    ? chord.code.slice(3).toLowerCase()
    : chord.code.startsWith('Digit')
      ? chord.code.slice(5)
      : chord.code;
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

describe('the chord table', () => {
  it('gives no chord two meanings on one kind of row, at the shipped settings', () => {
    // Two `if`s matching one key on one row compiled fine, and the second was dead code nobody
    // saw. The table makes "one key, one verb, per row kind" a property to check — in each place a
    // row can be: everywhere, and inside a board, where a chord `within: 'board'` stands in for
    // the one with its key (⌥⌫ is "remove from board" there and "delete" elsewhere).
    for (const kind of KINDS) {
      for (const place of [undefined, 'board'] as const) {
        const seen = new Map<string, string>();
        for (const chord of chordsFor(kind).filter((c) => c.within === place)) {
          const spec = chord.spec(SHIPPED);
          if (spec.kind !== 'accelerator' || spec.accel === '') continue;
          const key = macKey(spec.accel);
          expect(seen.get(key), `${kind}${place ? ` in a ${place}` : ''}: ${chord.id} and ${seen.get(key)} are both ${key}`).toBeUndefined();
          seen.set(key, chord.id);
        }
      }
    }
  });

  it('takes no key that every row already means', () => {
    // A row chord on ⌘↵ would stop the ask from that row. These are the keys `onMixedKeyDown`
    // and `onHubKeyDown` give every row. Not ⌘K (`hotkey.actions`): no keymap of All's ever gave
    // it to every row — it did nothing there — and it is now a clip's and an application's own
    // key, beside →, which is asserted below.
    const everyRow = new Set(
      [
        'Enter',
        'Escape',
        'Tab',
        'Shift+Tab',
        'Up',
        'Down',
        'PageUp',
        'PageDown',
        'Cmd+Enter',
        'Cmd+Z',
        ...['1', '2', '3', '4', '5', '6', '7', '8', '9'].map((d) => `Cmd+${d}`),
        'Cmd+Comma',
        'Cmd+Q',
        shipped('hotkey.ask'),
        shipped('hotkey.stack.mark'),
        shipped('hotkey.stack.pasteNext'),
        shipped('hotkey.stack.join'),
      ].map(macKey),
    );
    for (const kind of KINDS) {
      for (const chord of chordsFor(kind)) {
        const spec = chord.spec(SHIPPED);
        if (spec.kind !== 'accelerator' || spec.accel === '') continue;
        expect(everyRow.has(macKey(spec.accel)), `${chord.id} (${spec.accel}) is a key every row means`).toBe(false);
      }
    }
  });

  it('reaches a clip’s name by ⌥ and its letter only after every configured ⌥ chord', () => {
    // `hotkey.pin` costs P as an alias, and rebinding it gives P back (`schema.rs`): the
    // configured chords are checked first. Here that is order in the table.
    const clipChords = chordsFor('clip');
    const alias = clipChords.findIndex((chord) => chord.id === 'clip.alias');
    expect(alias).toBeGreaterThan(0);
    for (const [index, chord] of clipChords.entries()) {
      const spec = chord.spec(SHIPPED);
      if (spec.kind === 'accelerator' && spec.accel !== '' && /^⌥Key[A-Z]$/u.test(macKey(spec.accel))) {
        expect(index, `${chord.id} must come before the alias letters`).toBeLessThan(alias);
      }
    }

    const row = ROWS.clip!;
    for (const [accel, verb] of [
      [SHIPPED.pin, 'pin'],
      [SHIPPED.rename, 'rename'],
      [SHIPPED.secret, 'secret'],
    ] as const) {
      const { env, ran } = recordingEnv();
      expect(dispatchRowChord(press(accel), row, env)).toBe(true);
      expect(ran).toEqual([verb]);
    }
    // …and a letter no chord claims is the name.
    const { env, ran } = recordingEnv();
    const named = press('Alt+Q');
    expect(dispatchRowChord(named, row, env)).toBe(true);
    expect(ran).toEqual(['alias:q']);
    expect(named.defaultPrevented).toBe(true);
    // Rebinding pin elsewhere gives P back to the names.
    const rebound = recordingEnv({ ...SHIPPED, pin: 'Alt+K' });
    dispatchRowChord(press('Alt+P'), row, rebound.env);
    expect(rebound.ran).toEqual(['alias:p']);
  });

  it('leaves the key alone when no clip has that name, as it always did', () => {
    // Spent but not prevented: the old `if` returned without `preventDefault`.
    const { env } = recordingEnv();
    const unnamed = { ...env, pasteAliased: () => false };
    const event = press('Alt+Q');
    expect(dispatchRowChord(event, ROWS.clip!, unnamed)).toBe(true);
    expect(event.defaultPrevented).toBe(false);
  });

  it('answers every key the Help sheet names for a row, on that row', () => {
    // The sheet is generated from the specs and the keys work by the matchers; this holds the
    // two to each other, so the sheet cannot name a key the row does not answer to.
    for (const kind of KINDS) {
      const row = ROWS[kind];
      expect(row, `a sample ${kind} row`).toBeDefined();
      for (const chord of chordsFor(kind)) {
        const spec = chord.spec(SHIPPED);
        // Unbound as shipped (`hotkey.addToBoard`): the sheet names no key, so there is none to answer.
        if (spec.kind === 'accelerator' && spec.accel === '') continue;
        const accel = spec.kind === 'accelerator' ? spec.accel : 'Alt+Q';
        const { env } = recordingEnv();
        const where = chord.within === 'board' ? { ...env, inBoard: true } : env;
        expect(chord.matches(press(accel), row as never, where), `${chord.id} does not answer ${accel}`).toBe(true);
      }
    }
  });

  it('runs nothing for a key that is no row chord, or with no row under the cursor', () => {
    const { env, ran } = recordingEnv();
    expect(dispatchRowChord(press('Cmd+Enter'), ROWS.clip!, env)).toBe(false);
    expect(dispatchRowChord(press('Shift+Right'), ROWS.clip!, env)).toBe(false);
    expect(dispatchRowChord(press(SHIPPED.pin), undefined, env)).toBe(false);
    // A note's one key is ⌥⌘S (a sticky); → there would open a panel with nothing in it.
    const note = ROWS.note!;
    expect(dispatchRowChord(press('Right'), note, env)).toBe(false);
    const sticky = recordingEnv();
    expect(dispatchRowChord(press('Alt+Cmd+S'), note, sticky.env)).toBe(true);
    // With the note's name, for what the hub says if it cannot (`stickies/hubHooks.ts`).
    expect(sticky.ran).toEqual(['makeSticky:n1:Groceries']);
    // Without a host that makes stickies, the key is not the row's and falls through.
    expect(dispatchRowChord(press('Alt+Cmd+S'), note, { ...sticky.env, makeSticky: undefined })).toBe(false);
    // ⌘C on a file row while the field holds a selection is the field's copy, not the path's.
    const selecting = { ...env, fieldSelecting: () => true };
    expect(dispatchRowChord(press('Cmd+C'), ROWS.file!, selecting)).toBe(false);
    expect(ran).toEqual([]);
  });

  it('opens the verbs on ⌘K as well as →, on a clip, an application and a file, and nowhere else', () => {
    // `hotkey.actions` was read by the Clips keymap alone, so in All it did nothing.
    for (const kind of ['clip', 'app'] as const) {
      const { env, ran } = recordingEnv();
      const event = press(SHIPPED.actions);
      expect(dispatchRowChord(event, ROWS[kind]!, env), kind).toBe(true);
      expect(ran, kind).toEqual(['actions']);
      expect(event.defaultPrevented, kind).toBe(true);
    }
    // Rebound, it follows the setting — and to an ⌥ letter, it wins over a clip's name.
    const rebound = recordingEnv({ ...SHIPPED, actions: 'Alt+K' });
    dispatchRowChord(press('Alt+K'), ROWS.clip!, rebound.env);
    expect(rebound.ran).toEqual(['actions']);
    // A row with no verbs leaves the key alone, as → does.
    const { env, ran } = recordingEnv();
    const note: Row = {
      type: 'note',
      id: 'n1',
      note: { id: 'n1', title: 'Groceries', preview: '', createdAt: '', updatedAt: '', pinned: false, pinAlias: null },
    };
    for (const row of [note, ROWS.calc!, ROWS.vault!]) {
      const event = press(SHIPPED.actions);
      expect(dispatchRowChord(event, row, env), row.type).toBe(false);
      expect(event.defaultPrevented, row.type).toBe(false);
    }
    expect(ran).toEqual([]);
    // A file row has verbs of its own (`actions::fileverbs`), reached through the file env.
    const opened: string[] = [];
    const withFiles = { ...env, files: { actions: (f: FileHit) => opened.push(f.path) } as unknown as NonNullable<RowChordEnv['files']> };
    const onFile = press(SHIPPED.actions);
    expect(dispatchRowChord(onFile, ROWS.file!, withFiles)).toBe(true);
    expect(onFile.defaultPrevented).toBe(true);
    expect(opened).toEqual([file.path]);
  });

  it('prevents the default exactly where the old code did', () => {
    const { env } = recordingEnv();
    const right = press('Right');
    expect(dispatchRowChord(right, ROWS.app!, env)).toBe(true);
    expect(right.defaultPrevented).toBe(true);
    const reveal = press('Cmd+R');
    expect(dispatchRowChord(reveal, ROWS.file!, env)).toBe(true);
    expect(reveal.defaultPrevented).toBe(true);
    const copy = press('CmdOrCtrl+C');
    expect(dispatchRowChord(copy, ROWS.calc!, env)).toBe(true);
    expect(copy.defaultPrevented).toBe(true);
  });
});

describe('the Help sheet’s key list', () => {
  it('lists every kind of row with keys, every key once, at the user’s own chords', () => {
    const groups = helpKeys(SHIPPED);
    // A note row has a key of its own since stickies (⌥⌘S), so it is listed, after the two the
    // user meets most; System Settings' rows last (`settingsPanes/paneChords.ts`, 0.4.0, stream FX-SS).
    expect(groups.map((group) => group.kind)).toEqual(['clip', 'app', 'note', 'file', 'calc', 'vault', 'board', 'snippet', 'settingsPane']);
    expect(groups.map((group) => group.title)).toEqual(['Clip', 'Application', 'Note', 'File', 'Answer', 'Obsidian note', 'Board', 'Snippet', 'System setting']);
    for (const group of groups) {
      const bound = chordsFor(group.kind).filter((chord) => chordLabel(chord.spec(SHIPPED)) !== '');
      expect(group.keys.map((key) => key.id)).toEqual(bound.map((chord) => chord.id));
    }
    const clipLine = groups[0]!.keys.map((key) => `${key.keys} ${key.label}`);
    expect(clipLine).toContain('⌥P pin');
    expect(clipLine).toContain('⌥ letter paste the clip you named with that letter');
    expect(clipLine).toContain('→ actions');
    expect(groups[0]!.keys.map((key) => key.id)).toContain('clip.actionsHotkey');
    expect(groups[1]!.keys.map((key) => key.id)).toEqual(['app.actionsHotkey', 'app.actions']);

    // Generated, not copied: rebinding pin changes the sheet.
    const rebound = helpKeys({ ...SHIPPED, pin: 'Alt+K' })[0]!.keys.find((key) => key.id === 'clip.pin');
    expect(rebound?.keys).toBe('⌥K');
  });

  it('leaves out a key the user unbound rather than print it blank', () => {
    const unbound = helpKeys({ ...SHIPPED, openSource: '' })[0]!.keys.map((key) => key.id);
    expect(unbound).not.toContain('clip.openSource');
    expect(chordLabel({ kind: 'accelerator', accel: '' })).toBe('');
  });

  it('lists a file row’s ⌘K beside its other keys — the verbs, as → opens them', () => {
    const file = helpKeys(SHIPPED).find((group) => group.kind === 'file')!;
    const actions = file.keys.find((key) => key.keys === chordLabel({ kind: 'accelerator', accel: SHIPPED.actions }));
    expect(actions?.label, 'the Help sheet leaves out ⌘K on a file row').toBe('actions');
  });
});

describe('the Help sheet’s keys on every row', () => {
  /** A keystroke as WebKit sends it for the printed key. */
  const samples: Readonly<Record<string, KeyboardEventInit>> = {
    ask: { key: 'Enter', code: 'Enter', metaKey: true },
    undo: { key: 'z', code: 'KeyZ', metaKey: true },
    'paste-nth': { key: '7', code: 'Digit7', metaKey: true },
    'verb.rewrite': { key: 'R', code: 'KeyR', metaKey: true, shiftKey: true },
    'verb.summarise': { key: 'S', code: 'KeyS', metaKey: true, shiftKey: true },
    'verb.translate': { key: 'T', code: 'KeyT', metaKey: true, shiftKey: true },
    stop: { key: '.', code: 'Period', metaKey: true },
  };

  it('names every key the list gives every row — ⌘↵, ⌘Z, ⌘., ⌘6–⌘9 and the one-key verbs — each one the keymap answers', () => {
    const keys = everyRowKeys({ numeric: true, translates: true, shortcuts: true });
    expect(keys.map((key) => `${key.keys} ${key.id}`)).toEqual([
      '⌘↵ ask',
      '⌘Z undo',
      '⌘. stop',
      '⌘6–⌘9 paste-nth',
      '⌘⇧R verb.rewrite',
      '⌘⇧S verb.summarise',
      '⌘⇧T verb.translate',
    ]);
    for (const key of keys) {
      const sample = samples[key.id];
      expect(sample, key.id).toBeDefined();
      expect(key.matches(new KeyboardEvent('keydown', sample)), `${key.keys} is printed and not answered`).toBe(true);
    }
    // ⌘5 is a tab, not a paste: the sheet's range starts where the keymap's does.
    const paste = keys.find((key) => key.id === 'paste-nth')!;
    expect(paste.matches(new KeyboardEvent('keydown', { key: '5', code: 'Digit5', metaKey: true }))).toBe(false);
  });

  it('leaves out ⌘6–⌘9 when they are off, ⌘⇧T where nothing on this Mac translates, and ⌘. with Shortcuts off', () => {
    const ids = everyRowKeys({ numeric: false, translates: false, shortcuts: false }).map((key) => key.id);
    expect(ids).not.toContain('paste-nth');
    expect(ids).not.toContain('verb.translate');
    expect(ids).not.toContain('stop');
    expect(ids).toContain('verb.rewrite');
  });

  it('⌘. clashes with nothing: no row kind’s chord, no shipped hotkey, no other key every row answers', () => {
    const stop = () => new KeyboardEvent('keydown', { key: '.', code: 'Period', metaKey: true, cancelable: true });
    const { env, ran } = recordingEnv();
    const note: Row = {
      type: 'note',
      id: 'n1',
      note: { id: 'n1', title: 'Groceries', preview: '', createdAt: '', updatedAt: '', pinned: false, pinAlias: null },
    };
    for (const row of [...Object.values(ROWS), note]) {
      const event = stop();
      expect(dispatchRowChord(event, row!, env), `${row!.type} answers ⌘.`).toBe(false);
      expect(event.defaultPrevented, row!.type).toBe(false);
    }
    expect(ran).toEqual([]);
    for (const entry of schema) {
      if (!entry.key.startsWith('hotkey.') || typeof entry.default !== 'string') continue;
      expect(matchesChord(stop(), parseAccelerator(entry.default)), `${entry.key} ships as ⌘.`).toBe(false);
    }
    const others = everyRowKeys({ numeric: true, translates: true, shortcuts: true }).filter((key) => key.id !== 'stop');
    for (const key of others) expect(key.matches(stop()), `${key.keys} is ⌘. too`).toBe(false);
    // A full stop that needs ⇧ on its layout is still the cancel key; ⌘⇧. on a US keyboard, ⌘>, is not.
    const stopKey = everyRowKeys({ numeric: false, translates: false, shortcuts: true }).find((key) => key.id === 'stop')!;
    expect(stopKey.matches(new KeyboardEvent('keydown', { key: '.', code: 'Semicolon', metaKey: true, shiftKey: true }))).toBe(true);
    expect(stopKey.matches(new KeyboardEvent('keydown', { key: '>', code: 'Period', metaKey: true, shiftKey: true }))).toBe(false);
    expect(stopKey.matches(new KeyboardEvent('keydown', { key: '.', code: 'Period', metaKey: true, altKey: true }))).toBe(false);
    // The US full stop's key types another character on other layouts — V on Dvorak, : on AZERTY —
    // and ⌘ with it is that character's chord (⌘V the field's paste), never the cancel key.
    expect(stopKey.matches(new KeyboardEvent('keydown', { key: 'v', code: 'Period', metaKey: true })), 'Dvorak’s ⌘V').toBe(false);
    expect(stopKey.matches(new KeyboardEvent('keydown', { key: ':', code: 'Period', metaKey: true })), 'AZERTY’s ⌘:').toBe(false);
    // A layout whose letters are not Latin keeps ⌘ chords on the US keys: that key is still ⌘..
    expect(stopKey.matches(new KeyboardEvent('keydown', { key: 'ю', code: 'Period', metaKey: true })), 'Russian’s ⌘ on the full stop’s key').toBe(true);
  });
});

describe('the Help sheet’s keys in a board and in `;` (final #14)', () => {
  /** A keystroke as WebKit sends it for the printed key, and whether the field is empty for it. */
  const samples: Readonly<Record<string, readonly [KeyboardEventInit, boolean][]>> = {
    'board.up': [[{ key: 'ArrowUp', code: 'ArrowUp', metaKey: true }, false]],
    'board.upEmpty': [
      [{ key: 'Escape', code: 'Escape' }, true],
      [{ key: 'ArrowLeft', code: 'ArrowLeft' }, true],
      [{ key: 'Backspace', code: 'Backspace' }, true],
    ],
    'board.step': [
      [{ key: '{', code: 'BracketLeft', metaKey: true, shiftKey: true }, false],
      [{ key: '}', code: 'BracketRight', metaKey: true, shiftKey: true }, false],
    ],
    'snippet.complete': [[{ key: 'Tab', code: 'Tab' }, false]],
  };

  it('names each key the hooks answer, and each is answered by the matcher the hook uses', () => {
    expect(LEVEL_KEYS.map((key) => key.id)).toEqual(['board.up', 'board.upEmpty', 'board.step', 'snippet.complete']);
    for (const key of LEVEL_KEYS) {
      for (const [init, fieldEmpty] of samples[key.id] ?? []) {
        expect(key.matches(new KeyboardEvent('keydown', init), fieldEmpty), `${key.keys} is printed and not answered`).toBe(true);
      }
    }
    // ← and ⌫ with text in the field are the caret's and the text's, not the board's.
    const back = LEVEL_KEYS.find((key) => key.id === 'board.upEmpty')!;
    expect(back.matches(new KeyboardEvent('keydown', { key: 'ArrowLeft', code: 'ArrowLeft' }), false)).toBe(false);
    expect(back.matches(new KeyboardEvent('keydown', { key: 'Backspace', code: 'Backspace' }), false)).toBe(false);
  });

  it('says which board-row keys answer only under @boards', () => {
    const board = helpKeys(SHIPPED).find((group) => group.kind === 'board')!;
    const labels = board.keys.map((key) => key.label);
    expect(labels).toContain('in @boards: rename');
    expect(labels).toContain('in @boards: delete board');
    expect(labels).toContain('in @boards: move up');
    // → opens a board row anywhere, All's Boards section included.
    expect(labels).toContain('open');
  });
});
