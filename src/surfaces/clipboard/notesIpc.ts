/**
 * Notes mode's calls into the core.
 *
 * Thin on purpose: every one of these is one `store::notes` function, and the
 * only judgement in the file is `noteTitle` — which is a *display* rule and
 * therefore belongs on this side of the wire.
 *
 * ## Why the list is matched in Rust and the clip list is not
 *
 * A clip's searchable text is `preview_text`, which the UI already holds, so
 * `results.ts` can rank clips locally and never ask again while you type. A note's
 * searchable text is its **body**, which the list rows deliberately do not carry —
 * so matching has to happen where the bodies are. That is the whole reason
 * `list_notes` takes a query at all.
 */
import type { Note, NoteSummary } from '@dibs/api';
import { invoke } from '../../ipc/client';
import { commandQueue } from './inTurn';

/**
 * Every note command, in turn (`inTurn.ts`; final hunt 040 #1). `update_note`, `delete_note` and
 * `set_note_pinned` run off the main thread since 0.4.0, where two in flight finish in either
 * order: an autosave still with Rust when the next one is sent could land last and keep the older
 * text — the last words lost under "Saved" — and a delete and the editor's unmount flush could
 * reach sync as "removed" then "saved". Each waits for the one before it to answer; the reads go
 * in turn too, so a note opened after a save is the saved note.
 */
const inTurn = commandQueue();

/**
 * A note command whose caller was told it may still finish has answered after all (`inTurn.ts`):
 * what the panel shows of the notes is to be read again.
 */
export function onNotesAnsweredLate(listener: () => void): () => void {
  return inTurn.onLate(listener);
}

/**
 * What an untitled note is called on screen.
 *
 * A note is usable the moment you start typing — that is the friction QuickNotes
 * exists to remove — so most notes have no title for their first few seconds and
 * some never get one. Falling back to the first line means the list reads as the
 * user's own words rather than as a column of “Untitled”.
 *
 * The last resort is *not* an empty string: a row with no text is a row you cannot
 * see, click or tell from a rendering bug.
 */
export function noteTitle(note: Pick<NoteSummary, 'title' | 'preview'>): string {
  const titled = note.title.trim();
  if (titled !== '') return titled;
  const firstLine = note.preview.trim().split('\n')[0]?.trim() ?? '';
  return firstLine === '' ? 'Empty note' : firstLine;
}

/**
 * The second line of a row, or `null` when there is nothing left to show.
 *
 * When the note has no title, the preview is *already* being used as the title, so
 * repeating it underneath would draw the same sentence twice.
 */
export function noteSubtitle(note: Pick<NoteSummary, 'title' | 'preview'>): string | null {
  if (note.title.trim() === '') return null;
  const rest = note.preview.trim();
  return rest === '' ? null : rest;
}

/** Notes matching `query`, pinned first then most recently edited. */
export function listNotes(query: string): Promise<NoteSummary[]> {
  return inTurn(() => invoke<NoteSummary[]>('list_notes', { query })).then((rows) => rows ?? []);
}

/** One note with its body — what opening the editor costs. */
export function getNote(id: string): Promise<Note | null> {
  return inTurn(() => invoke<Note | null>('get_note', { id })).then((note) => note ?? null);
}

/** Start an empty note. */
export function createNote(): Promise<Note> {
  return inTurn(() => invoke<Note>('create_note'));
}

/**
 * `update_note`'s answer (`store::notes::Saved`): written, gone, or refused because someone else
 * wrote the note after the editor's copy. Hand-written, as the stickies' shapes are: it is this
 * command's alone, and a generated barrel entry would be a serialised file for one type.
 */
type SaveAnswer =
  | { readonly outcome: 'written'; readonly note: Note }
  | { readonly outcome: 'gone' }
  | { readonly outcome: 'changed'; readonly note: Note };

/**
 * A save refused because the note was written somewhere else after the editor's copy — the main
 * notes view, a sticky, Ask, or another Mac through sync (`store::notes::update_if_unchanged`).
 * Nothing was written; `current` is the note as it is now. A rejection rather than a value, so a
 * caller that does not handle it passes it on instead of mistaking it for a save.
 */
export class NoteChangedElsewhere extends Error {
  readonly current: Note;

  constructor(current: Note) {
    super(`“${noteTitle({ title: current.title, preview: current.body })}” was changed somewhere else, so this change was not saved.`);
    this.name = 'NoteChangedElsewhere';
    this.current = current;
  }
}

/**
 * Save a note — only over the copy the editor started from, when it says which (`base`, that
 * copy's `updatedAt`).
 *
 * Resolves to `null` when the note is gone — deleted in another surface while this
 * editor still had it open. That is a race, not a failure, so it is a value the
 * caller can act on rather than a rejection it would have to pattern-match on a
 * message to recognise. Rejects with [`NoteChangedElsewhere`] when someone else wrote it after
 * `base`: then nothing was written, and the editor says so.
 */
export function updateNote(id: string, title: string, body: string, base?: string): Promise<Note | null> {
  return inTurn(() => invoke<SaveAnswer>('update_note', base === undefined ? { id, title, body } : { id, title, body, base })).then(
    (answer) => {
      switch (answer.outcome) {
        case 'written':
          return answer.note;
        case 'gone':
          return null;
        case 'changed':
          throw new NoteChangedElsewhere(answer.note);
      }
    },
  );
}

/** Delete a note. `false` when it was already gone. */
export function deleteNote(id: string): Promise<boolean> {
  return inTurn(() => invoke<boolean>('delete_note', { id }));
}

/** `note_from_clip`'s answer (`stickies::commands::MadeFromClip`). */
export interface MadeFromClip {
  readonly note: Note;
  /** The sticky is on screen, but its place could not be saved for the next launch. */
  readonly warning: string | null;
}

/**
 * "Make a note" / "Make a sticky" (`stickies::from_clip`): Rust reads the clip's text by id,
 * refuses a hidden one, and makes the note in one write — with `sticky`, its sticky opens too.
 * In the notes family's turn: it is a note being made.
 */
export function noteFromClip(clipId: string, sticky: boolean): Promise<MadeFromClip> {
  return inTurn(() => invoke<MadeFromClip>('note_from_clip', { clipId, sticky }));
}

/**
 * Undo of "Make a note" / "Make a sticky": the note goes, and its sticky — unless it was written
 * since `made` (its `updatedAt` as made), which Rust refuses, naming it. Whether it was deleted.
 */
export function undoNoteFromClip(noteId: string, made: string): Promise<boolean> {
  return inTurn(() => invoke<boolean>('note_from_clip_undo', { noteId, made }));
}

/** Pin or unpin — ordering only. Notes are never evicted. */
export function setNotePinned(id: string, pinned: boolean): Promise<Note | null> {
  return inTurn(() => invoke<Note | null>('set_note_pinned', { id, pinned })).then((note) => note ?? null);
}
