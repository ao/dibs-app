/**
 * "Copy text from image", "Make a note from image text" and "Make a sticky from image text" — the
 * hub's half (`src-tauri/src/recall/image_text.rs` has the verbs and the reading).
 *
 * Each verb names a view; this says "Reading the text…" and asks Rust by the image's id. Rust reads
 * the picture with the Mac's own Vision, as written — no language correction, so a code stays the
 * code — and refuses a hidden image. Then it reports whether the text was copied and kept, only
 * copied, only kept, or neither, naming the lines when it copied them. A note is made through the same path as "Make a note" and "Make a
 * sticky" (`../stickies/fromClip.ts`), with the toast that names it and offers Undo. A picture with
 * no text says so, and nothing is made.
 *
 * **A read can take a second, and the hub does not wait.** A note made after the user has moved on —
 * typed in the field, changed mode, opened another note (`FromClipHost.hubAsIs`) — is not pulled up
 * over what they are doing: the toast names it and offers "Open" instead.
 *
 * **Once per ↵, and never dropped.** A second ↵ or click of the same verb on an image Rust is
 * still reading asks nothing more, and says "Reading the text…" again. A different verb on that
 * image waits its turn behind the read in flight, and then runs — each says what it did, in the order
 * they were pressed. Neither Undo nor anything else here is bound to ⌘Z (bug class 3).
 *
 * The two calls are not in the notes' queue (`notesIpc.ts`): reading a large screenshot can take a
 * second, and an autosave must not wait behind it. The note's Undo is, and runs after.
 */
import { invoke } from '../../ipc/client';
import type { CopyOutcome } from '../ask/askIpc';
import { announceMade, type FromClipHost } from '../stickies/fromClip';
import type { MadeFromClip } from './notesIpc';

/** `image_text::COPY_VIEW`. */
export const COPY_IMAGE_TEXT_VIEW = 'image:copyText';
/** `image_text::NOTE_VIEW`. */
export const NOTE_FROM_IMAGE_VIEW = 'notes:from-image';
/** `image_text::STICKY_VIEW`. */
export const STICKY_FROM_IMAGE_VIEW = 'stickies:from-image';

/** Said while Rust reads. */
export const READING = 'Reading the text…';
/** Said when the picture has none, and nothing was made. */
export const NO_TEXT = 'No text was found in this image.';

/**
 * How long "Reading the text…" stays up: past any read measured, so it is not gone before the answer
 * that replaces it.
 */
const READING_MS = 20_000;

export function isImageTextView(view: string): boolean {
  return view === COPY_IMAGE_TEXT_VIEW || view === NOTE_FROM_IMAGE_VIEW || view === STICKY_FROM_IMAGE_VIEW;
}

interface ImageCopyOutcome {
  readonly lines: number;
  readonly outcome: CopyOutcome | null;
}

/** `copy_image_text`: no outcome when Vision found no text; otherwise both durable outcomes. */
function copyImageText(clipId: string): Promise<ImageCopyOutcome> {
  return invoke<ImageCopyOutcome>('copy_image_text', { clipId });
}

/** `note_from_image`: the note made — with `sticky`, its sticky open — or `null` for a picture with no text. */
function noteFromImage(clipId: string, sticky: boolean): Promise<MadeFromClip | null> {
  return invoke<MadeFromClip | null>('note_from_image', { clipId, sticky }).then((made) => made ?? null);
}

/**
 * What "Copy text from image" says. Rust's four sentences (decision 10), with the line count in the
 * two that copied: "Copied 3 lines from the image." was dropped when the outcome became four-way, and
 * the count is what tells the user Vision read the whole picture rather than a corner of it (R16G-9).
 * A sentence that did not copy keeps Rust's words, because no lines reached the clipboard.
 */
export function imageCopyMessage(lines: number, outcome: CopyOutcome): string {
  if (!outcome.copied) return outcome.message;
  const what = `${lines} ${lines === 1 ? 'line' : 'lines'} from the image`;
  if (outcome.kept) return `Copied and kept ${what}.`;
  // `HistoryRefusal::copied_message`: "Copied, but not kept in your history — <reason>."
  return outcome.message.replace(/^Copied,/, `Copied ${what},`);
}

function message(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/** Each verb asked of an image and not answered yet, as the view and the image's id. */
const pending = new Set<string>();
/** Per image, the end of the reads asked of it: a different verb waits behind them, in turn. */
const turns = new Map<string, Promise<void>>();

/** The view a verb named, on the image it ran on. */
export function readImageText(view: string, clipId: string, host: FromClipHost): void {
  host.notify(READING, 'info', undefined, READING_MS);
  const key = `${view}\u0000${clipId}`;
  if (pending.has(key)) return;
  pending.add(key);
  // The hub as the user left it when they pressed: a note made later opens only over this.
  const asIs = host.hubAsIs?.();
  const turn: Promise<void> = (turns.get(clipId) ?? Promise.resolve())
    .then(() => answer(view, clipId, host, asIs))
    .finally(() => {
      pending.delete(key);
      if (turns.get(clipId) === turn) turns.delete(clipId);
    });
  turns.set(clipId, turn);
}

/** Rust's answer to one verb, said — never a rejection, so the turn behind it runs whatever this came to. */
function answer(view: string, clipId: string, host: FromClipHost, asIs: string | undefined): Promise<void> {
  if (view === COPY_IMAGE_TEXT_VIEW) {
    return copyImageText(clipId)
      .then(({ lines, outcome }) => {
        if (lines === 0 || outcome === null) {
          host.notify(NO_TEXT);
          return;
        }
        host.notify(imageCopyMessage(lines, outcome), outcome.copied ? 'info' : 'error');
      })
      .catch((err: unknown) => host.notify(`Neither copied nor kept — ${message(err)}`, 'error'));
  }
  const sticky = view === STICKY_FROM_IMAGE_VIEW;
  return noteFromImage(clipId, sticky)
    .then((made) => (made === null ? host.notify(NO_TEXT) : announceMade(made, sticky, host, host.hubAsIs?.() === asIs)))
    .catch((err: unknown) => host.notify(`Could not make ${sticky ? 'a sticky' : 'a note'} from the image: ${message(err)}`, 'error'));
}
