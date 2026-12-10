/**
 * The stickies' commands for the browser harness and the tests (`src-tauri/src/stickies/`).
 *
 * The layout list lives here; the notes are the mock's own, reached through `notes`, so a sticky
 * of a note deleted in the harness answers as Rust's does — `note: null`.
 */
import type { Note } from '@dibs/api';

interface MockLayout {
  frame: { x: number; y: number; width: number; height: number };
  collapsed: boolean;
  onTop: boolean;
  allSpaces: boolean;
  colour: string;
  translucent: boolean;
}

export interface MockNotes {
  readonly get: (id: string) => Note | null;
  readonly create: () => Note;
}

/** Rust's `MAX_STICKIES`. */
const MAX = 50;

let layouts = new Map<string, MockLayout>();
let hidden = false;

export function resetMockStickies(): void {
  layouts = new Map();
  hidden = false;
}

/** Dev/test only: which notes are stickies now. */
export function __mockStickyIds(): string[] {
  return [...layouts.keys()];
}

function make(id: string): void {
  if (layouts.has(id)) return;
  if (layouts.size >= MAX) {
    throw new Error('Dibs keeps at most 50 stickies, shown or hidden. Close one (its note stays in Notes) to make another.');
  }
  layouts.set(id, {
    frame: { x: 1200 - layouts.size * 26, y: 60 + layouts.size * 30, width: 260, height: 220 },
    collapsed: false,
    onTop: true,
    allSpaces: true,
    colour: 'yellow',
    translucent: false,
  });
}

export function mockStickies(cmd: string, args: Record<string, unknown>, notes: MockNotes): unknown {
  const id = String(args.noteId ?? '');
  switch (cmd) {
    case 'sticky_view': {
      const layout = layouts.get(id);
      if (!layout) throw new Error('This note is no longer a sticky.');
      return { layout: { ...layout }, note: notes.get(id) };
    }
    case 'sticky_make':
      if (notes.get(id) === null) throw new Error('That note is no longer there.');
      hidden = false;
      make(id);
      return null;
    case 'sticky_new': {
      // Refused before a note is made, as Rust refuses it.
      if (layouts.size >= MAX) make('0-the-bound-refuses-this');
      const note = notes.create();
      hidden = false;
      make(note.id);
      return { noteId: note.id, warning: null };
    }
    case 'sticky_change': {
      const layout = layouts.get(id);
      if (!layout) throw new Error('This note is no longer a sticky.');
      Object.assign(layout, args.change ?? {});
      return { layout: { ...layout }, warning: null };
    }
    case 'sticky_close':
      layouts.delete(id);
      return null;
    // The page's answers and its choices once its note is gone (`commands.rs`): the harness has
    // no quit or Undo waiting on them, and keeping a gone note's typing makes a note of it.
    case 'sticky_held':
    case 'sticky_hold':
    case 'sticky_quit_answer':
      return null;
    case 'sticky_undo_answer':
      return false;
    case 'sticky_keep_as_new': {
      const note = notes.create();
      note.title = String(args.title ?? '');
      note.body = String(args.body ?? '');
      layouts.delete(id);
      make(note.id);
      return note.id;
    }
    case 'sticky_focus_if_open':
      return layouts.has(id);
    case 'stickies_toggle': {
      if (layouts.size === 0) {
        throw new Error('No stickies yet. Make one with ⌥⌘S on a note, or “New sticky” from the menu bar or the > commands.');
      }
      hidden = !hidden;
      const n = layouts.size;
      const noun = n === 1 ? 'sticky' : 'stickies';
      return hidden ? `${n} ${noun} hidden. Show them from the menu bar, or > Show or hide stickies.` : `${n} ${noun} shown.`;
    }
    default:
      throw new Error(`mock IPC: unhandled stickies command '${cmd}'`);
  }
}

/** "Make a sticky" (`note_from_clip` with `sticky`): the new note's sticky, on screen. */
export function mockStickyMade(id: string): void {
  hidden = false;
  make(id);
}

/** Rust's `note_deleted`: a deleted note's sticky goes with it. */
export function mockStickyNoteDeleted(id: string): void {
  layouts.delete(id);
}
