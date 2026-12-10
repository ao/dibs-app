/**
 * What Rust decides about a picture's text and about a clip sync keeps on this Mac
 * (`recall::image_text`, `stickies::from_clip`), for the two doubles: `mock.ts`, the browser
 * harness, and `surfaces/clipboard/testing.ts`, the tests' — and the snippets' (`mockSnippets.ts`).
 * One copy, so the doubles cannot refuse differently from each other, and each refusal is Rust's,
 * in its words and in its order (AGENTS.md §1.5: a fake must not accept what production refuses).
 *
 * A fixture picture's text is its `meta.ocrText`: there is no Vision in a browser.
 *
 * A leaf module with type-only imports, so no double imports another or `ipc/client`.
 */
import type { Clip } from '@dibs/api';

/** `ocr::OCR_MAX_IMAGE_BYTES`: decimal megabytes, as the refusal says them. */
export const IMAGE_MAX_BYTES = 40_000_000;
/** `from_clip::MAX_NOTE_BYTES`. */
export const NOTE_MAX_BYTES = 512 * 1024;

/** The flavours `clip_image_bytes` hands out (`ipc::commands::shown_image_uti`). */
const SHOWN = ['public.png', 'public.jpeg', 'public.tiff', 'public.heic', 'com.compuserve.gif'];

export const TOO_LARGE = 'That picture is too large to read text in: Dibs reads pictures of up to 40 MB.';
const READ_HIDDEN = "A hidden image's text is not read. Show it first.";
const NOTE_HIDDEN = "A hidden image's text cannot become a note. Show it first.";
const NOTE_TOO_LONG =
  'The text in this image is too long to be a note: notes go to your other Macs when sync is on, and one this long could not be sent.';

/** Why sync keeps `clip` on this Mac (`from_clip::kept_here`): the app it was copied or made from, or a source that never leaves. */
export type KeptHere = { readonly app: string } | 'source' | null;

export function keptHere(clip: Clip, excluded: readonly string[]): KeptHere {
  if (clip.kind === 'file') return null;
  const bundle = clip.source.bundleId;
  if (bundle !== null && excluded.includes(bundle)) return { app: clip.source.appName ?? bundle };
  const meta = clip.meta as Record<string, unknown>;
  if (meta.syncKeptHere === true) return 'source';
  const from = Array.isArray(meta.derivedFromApps) ? meta.derivedFromApps : [];
  const app = from.find((candidate): candidate is string => typeof candidate === 'string' && excluded.includes(candidate));
  return app === undefined ? null : { app };
}

/** `KeptHere::snippet_refusal`. */
export function snippetRefusal(why: Exclude<KeptHere, null>): string {
  return why === 'source'
    ? 'This clip was made from something sync keeps on this Mac, and snippets go to your other Macs when sync is on — so it cannot become a snippet'
    : `This clip came from ${why.app}, which you keep out of sync, and snippets go to your other Macs when sync is on — so it cannot become a snippet`;
}

/** `KeptHere::image_refusal`. */
function imageRefusal(why: Exclude<KeptHere, null>): string {
  return why === 'source'
    ? 'This image was made from something sync keeps on this Mac, and notes go to your other Macs when sync is on — so its text cannot become a note.'
    : `This image came from ${why.app}, which you keep out of sync, and notes go to your other Macs when sync is on — so its text cannot become a note.`;
}

/** The picture `clip_image_bytes` hands out — the first it shows — if `clip` has one. */
function shownPicture(clip: Clip) {
  return clip.kind === 'image' ? clip.flavors.find((flavour) => SHOWN.includes(flavour.uti)) : undefined;
}

/** `image_text::readable_picture`: a picture the text verbs are offered on — one shown, within the bound. */
export function readablePicture(clip: Clip): boolean {
  const picture = shownPicture(clip);
  return picture !== undefined && Number(picture.byteSize) <= IMAGE_MAX_BYTES;
}

/**
 * The text Rust reads in picture `clipId` — for `copy_image_text`, or, `forNote`, for
 * `note_from_image`, which asks `from_clip::image_may_become_note` first — or `''` for none.
 * Throws Rust's refusal.
 */
export function mockImageText(clips: readonly Clip[], clipId: string, excluded: readonly string[], forNote: boolean): string {
  const clip = clips.find((candidate) => candidate.id === clipId);
  if (!clip) throw new Error('That clip is gone.');
  const meta = clip.meta as Record<string, unknown>;
  if (meta.secret === true) throw new Error(forNote ? NOTE_HIDDEN : READ_HIDDEN);
  if (clip.kind !== 'image') throw new Error('That clip is not a picture.');
  if (forNote) {
    const why = keptHere(clip, excluded);
    if (why !== null) throw new Error(imageRefusal(why));
  }
  const picture = shownPicture(clip);
  if (!picture) throw new Error('That clip has no picture Dibs can read.');
  if (Number(picture.byteSize) > IMAGE_MAX_BYTES) throw new Error(TOO_LARGE);
  return typeof meta.ocrText === 'string' ? meta.ocrText.trim() : '';
}

/** How many lines `copy_image_text` says it copied (`image_text::line_count`). */
export function lineCount(text: string): number {
  return text.split('\n').filter((line) => line.trim() !== '').length;
}

/** The note `note_from_image` makes of `text`: its title (`from_clip::image_title`), or Rust's size refusal. */
export function imageNoteTitle(text: string): string {
  if (new TextEncoder().encode(text).length > NOTE_MAX_BYTES) throw new Error(NOTE_TOO_LONG);
  const first = text.split('\n').map((line) => line.trim()).find((line) => line !== '') ?? '';
  return /[\p{L}\p{N}]/u.test(first) ? [...first].slice(0, 120).join('').trim() : 'Text from image';
}
