/**
 * "Make a note" and "Make a sticky" on a clip — the hub's half (`src-tauri/src/stickies/from_clip.rs`
 * has the verbs and the write).
 *
 * The verb names a view; this makes the note from the clip — Rust reads the clip by id and
 * refuses a hidden one — then opens it in Notes ("Make a note") or leaves Rust to open its sticky
 * ("Make a sticky", on top, without the keyboard, so the hub stays in front with the toast). The
 * toast names the note and offers Undo, which deletes it and closes its sticky — unless the note
 * was written since, when Rust refuses and says so: an Undo never takes words the user typed.
 *
 * **Once per ↵.** A second ↵ or click while the first is with Rust makes nothing more, and Undo
 * runs once however often it is clicked. Neither is bound to ⌘Z: the field's text undo and the
 * clips' undo-delete keep ⌘Z (bug class 3).
 */
import type { Note } from '@dibs/api';
import { noteFromClip, noteTitle, undoNoteFromClip, type MadeFromClip } from '../clipboard/notesIpc';

/** `from_clip::NOTE_VIEW`. */
export const NOTE_FROM_CLIP_VIEW = 'notes:from-clip';
/** `from_clip::STICKY_VIEW`. */
export const STICKY_FROM_CLIP_VIEW = 'stickies:from-clip';

export function isFromClipView(view: string): boolean {
  return view === NOTE_FROM_CLIP_VIEW || view === STICKY_FROM_CLIP_VIEW;
}

export interface FromClipHost {
  /** Show the new note in Notes, open in its editor. */
  readonly openInNotes: (note: Note) => void;
  readonly notify: (
    message: string,
    variant?: 'info' | 'error',
    action?: { readonly label: string; readonly onActivate: () => void },
    /** How long it stays up; the toast's own default when absent. */
    durationMs?: number,
  ) => void;
  /** The hub editor's pending save, written now — `null` once saved, or with no editor open. */
  readonly flushEditor: () => Promise<string | null>;
  /** Close the hub's editor if it has note `id` open. */
  readonly closeEditor: (id: string) => void;
  /**
   * What the hub is showing now — its mode, its field's text, the note in its editor — as one
   * string, compared and never read: a note made seconds after its verb ran (a picture's text,
   * `../clipboard/imageText.ts`) opens in Notes only if this has not changed since.
   */
  readonly hubAsIs?: () => string;
}

function message(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/** Clips with a note on its way: a second ↵ on one of them makes nothing more. */
const making = new Set<string>();

/** The view a verb named, on the clip it ran on. */
export function makeFromClip(view: string, clipId: string, host: FromClipHost): void {
  const sticky = view === STICKY_FROM_CLIP_VIEW;
  if (making.has(clipId)) return;
  making.add(clipId);
  noteFromClip(clipId, sticky)
    .then((made) => announceMade(made, sticky, host))
    .catch((err: unknown) => host.notify(`Could not make ${sticky ? 'a sticky' : 'a note'} from the clip: ${message(err)}`, 'error'))
    .finally(() => making.delete(clipId));
}

/**
 * A note Rust has just made of a clip — its text, or a picture's (`../clipboard/imageText.ts`):
 * opened in Notes unless it is a sticky's, and the toast that names it and offers Undo, which runs
 * once however often it is clicked.
 *
 * `openHere: false` — the hub moved on while Rust worked, the user typing or elsewhere: the note is
 * not pulled up over what they are doing (the re-check of img-text, #5). The toast offers "Open"
 * instead, which opens it in Notes; the note is kept, and deleted from Notes like any other.
 */
export function announceMade({ note, warning }: MadeFromClip, sticky: boolean, host: FromClipHost, openHere = true): void {
  const name = noteTitle({ title: note.title, preview: note.body });
  if (!sticky && !openHere) {
    host.notify(`Made a note “${name}”.`, 'info', { label: 'Open', onActivate: () => host.openInNotes(note) });
    return;
  }
  if (!sticky) host.openInNotes(note);
  let undone = false;
  const made = sticky ? `Made a sticky “${name}”.` : `Made a note “${name}”.`;
  host.notify(warning === null ? made : `${made} ${warning}`, warning === null ? 'info' : 'error', {
    label: 'Undo',
    onActivate: () => {
      if (undone) return;
      undone = true;
      undo(note, name, sticky, host);
    },
  });
}

function undo(note: Note, name: string, sticky: boolean, host: FromClipHost): void {
  // What the open editor holds is written first, so words typed into the new note count as a
  // change and Undo leaves them (Rust's refusal names the note). Words it could not write are on
  // screen only: the take-back is refused, saying why, never run under them (the re-check of st040,
  // PROBE-4). A sticky's own are its page's to write — Rust asks it (`note_from_clip_undo`).
  host
    .flushEditor()
    .then((unsaved) => {
      if (unsaved !== null) {
        host.notify(`“${name}” was not taken back — ${unsaved.replace(/\.$/, '')}.`, 'error');
        return;
      }
      return undoNoteFromClip(note.id, note.updatedAt).then((deleted) => {
        host.closeEditor(note.id);
        if (!deleted) host.notify(`“${name}” was already gone.`);
        else host.notify(sticky ? `Deleted “${name}” and closed its sticky.` : `Deleted “${name}”.`);
      });
    })
    .catch((err: unknown) => host.notify(message(err), 'error'));
}
