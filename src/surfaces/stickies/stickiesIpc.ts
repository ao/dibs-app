/**
 * The stickies' calls into the core (`src-tauri/src/stickies/commands.rs`).
 *
 * The wire shapes are hand-written here, beside their commands, as Ask's are (`ask/types.ts`):
 * they are this feature's alone, and a generated barrel entry would put a serialised file
 * (`packages/api/src/index.ts`) in a stream that otherwise touches none.
 */
import type { Note } from '@dibs/api';
import { invoke } from '../../ipc/client';
import { commandQueue } from '../clipboard/inTurn';

/**
 * Every sticky command from this webview, in turn (`clipboard/inTurn.ts`): the stickies' family.
 * They run off the main thread, where two in flight finish in either order — two quick header
 * switches could land as the second then the first, leaving the window and the sidecar on the
 * older one. The note's own saves are the notes family's (`notesIpc.ts`), not this one.
 */
const inTurn = commandQueue();

/**
 * A sticky command whose caller was told it may still finish has answered after all
 * (`clipboard/inTurn.ts`): the sticky's layout is to be read again.
 */
export function onStickiesAnsweredLate(listener: () => void): () => void {
  return inTurn.onLate(listener);
}

/** `stickies::Colour`. */
export type StickyColour = 'yellow' | 'blue' | 'green' | 'pink' | 'purple' | 'grey';

/** Every colour, in the order the header's picker offers them. */
export const STICKY_COLOURS: readonly StickyColour[] = ['yellow', 'blue', 'green', 'pink', 'purple', 'grey'];

/** `stickies::Frame` — points, top-left origin. */
export interface StickyFrame {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

/** `stickies::Layout`: how a sticky sits on screen. Never its text. */
export interface StickyLayout {
  readonly frame: StickyFrame;
  readonly collapsed: boolean;
  readonly onTop: boolean;
  readonly allSpaces: boolean;
  readonly colour: StickyColour;
  readonly translucent: boolean;
}

/** `stickies::Change`: one header switch. */
export type StickyChange = Partial<Pick<StickyLayout, 'collapsed' | 'onTop' | 'allSpaces' | 'colour' | 'translucent'>>;

/** `commands::StickyView`. `note` is `null` when it was deleted. */
export interface StickyView {
  readonly layout: StickyLayout;
  readonly note: Note | null;
}

/** `commands::StickyChanged`. */
export interface StickyChanged {
  readonly layout: StickyLayout;
  /** Applied, but not saved for the next launch — said on the sticky. */
  readonly warning: string | null;
}

/** `commands::CLOSE_REQUESTED`: ⌘W or a close from outside the page. Save, then close. */
export const CLOSE_REQUESTED = 'sticky:close-requested';

/** `commands::NOTE_CHANGED`: another Mac changed this note (sync). Read it again. */
export const NOTE_CHANGED = 'sticky:note-changed';

export function stickyView(noteId: string): Promise<StickyView> {
  return inTurn(() => invoke<StickyView>('sticky_view', { noteId }));
}

export function stickyChange(noteId: string, change: StickyChange): Promise<StickyChanged> {
  return inTurn(() => invoke<StickyChanged>('sticky_change', { noteId, change }));
}

/** Un-stick: the window goes, the note stays in Notes. */
export function stickyClose(noteId: string): Promise<void> {
  return inTurn(() => invoke<void>('sticky_close', { noteId }));
}

/**
 * The sticky's editor holds words it could not write (a refused save, a failed one), or no longer
 * does. A quit Rust cannot refuse — a logout, an update — still says at the next launch which
 * sticky's words were not kept.
 */
export function stickyHeld(noteId: string, held: boolean): Promise<void> {
  return inTurn(() => invoke<void>('sticky_held', { noteId, held }));
}

/**
 * Make a note a sticky (or bring up the one it is), with the keyboard. A warning when it is on
 * screen but its place could not be saved for the next launch — said, and not a failure.
 */
export function stickyMake(noteId: string): Promise<string | null> {
  return inTurn(() => invoke<string | null>('sticky_make', { noteId })).then((warning) => warning ?? null);
}

/** `commands::StickyMade`: `noteId` is `null` when a "New sticky" was already on its way. */
export interface StickyMade {
  readonly noteId: string | null;
  readonly warning: string | null;
}

/** A new empty note as a sticky. */
export function stickyNew(): Promise<StickyMade> {
  return inTurn(() => invoke<StickyMade>('sticky_new'));
}

/** `commands::QUIT_REQUESTED`: the user is quitting — write what is held, and answer. */
export const QUIT_REQUESTED = 'sticky:quit-requested';
/** `commands::NOTE_GONE`: this sticky's note was deleted. */
export const NOTE_GONE = 'sticky:note-gone';
/** `commands::UNDO_REQUESTED`: the hub's Undo of "Make a sticky" asks to take this one back. */
export const UNDO_REQUESTED = 'sticky:undo-requested';

/** `commands::INSERT`: a clip pasted from the hub — put this text in where the caret is. */
export const INSERT = 'sticky:insert';

/** `commands::Gone`. */
export type GoneReason = 'here' | 'elsewhere' | 'undone';

/** The answer to a quit's question: why what this sticky holds could not be written, or `null`. */
export function stickyQuitAnswer(noteId: string, request: number, unsaved: string | null): Promise<void> {
  return inTurn(() => invoke<void>('sticky_quit_answer', { noteId, request, unsaved }));
}

/** The answer to an Undo's question: why it must not take the note back, or `null` to go ahead. */
export function stickyUndoAnswer(request: number, refusal: string | null): Promise<boolean> {
  return inTurn(() => invoke<boolean>('sticky_undo_answer', { request, refusal }));
}

/** The note is gone and this sticky holds typing: it stays for the user to choose. */
export function stickyHold(noteId: string): Promise<void> {
  return inTurn(() => invoke<void>('sticky_hold', { noteId }));
}

/** "Keep as a new note": the typing a gone note's sticky held, as a note in a sticky of its own. */
export function stickyKeepAsNew(noteId: string, title: string, body: string, change: StickyChange): Promise<string> {
  return inTurn(() => invoke<string>('sticky_keep_as_new', { noteId, title, body, change }));
}

/** Bring up `noteId`'s sticky if it is one. Whether it was. */
export function stickyFocusIfOpen(noteId: string): Promise<boolean> {
  return inTurn(() => invoke<boolean>('sticky_focus_if_open', { noteId }));
}

/** Show every sticky or hide every sticky. What happened, for a toast. */
export function stickiesToggle(): Promise<string> {
  return inTurn(() => invoke<string>('stickies_toggle'));
}
