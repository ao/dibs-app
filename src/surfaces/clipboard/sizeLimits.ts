/**
 * What the size limits did to a copy, in words — `src-tauri/src/capture/limits.rs`.
 *
 * Two facts reach the screen, and both used to be silent:
 *
 * - **A clipboard type shed from a stored clip.** Recorded by Rust in `meta.droppedFlavors`
 *   and said by the preview pane, beside the clip it is about. The clip was recorded and
 *   pastes; it is only missing an encoding, so a banner would be noise.
 * - **A whole copy refused.** A `CaptureRefusal`, drawn as a banner because there is no row
 *   to attach it to — and a copy that is simply absent is indistinguishable from a capture
 *   that never happened (TKT-057).
 *
 * Pure, so the sentences are tested without a surface. The setting labels are pinned to the
 * generated schema by `sizeLimits.test.ts`, so the remedy names a control the pane really has.
 */
import type { CaptureRefusal, Clip, DroppedFlavor, SizeLimit } from '@dibs/api';
import { formatAbsolute, formatBytes } from './format';

/** The two settings, by key and by the label the Settings pane draws for them. */
export const LIMIT_SETTINGS: Readonly<Record<SizeLimit, { key: string; label: string }>> = {
  flavorBytes: { key: 'clipboard.maxFlavorBytes', label: 'Maximum size of one clipboard type' },
  totalBytes: { key: 'clipboard.maxTotalBytes', label: 'Maximum total size' },
};

/** The Settings section both live in, which is where the banner's button goes. */
export const LIMITS_SECTION = 'Storage';

const TYPE_NAMES: Readonly<Record<string, string>> = {
  'public.utf8-plain-text': 'plain text',
  'public.html': 'HTML',
  'public.rtf': 'RTF',
  'public.png': 'PNG',
  'public.jpeg': 'JPEG',
  'public.heic': 'HEIC',
  'public.heif': 'HEIF',
  'public.tiff': 'TIFF',
  'com.compuserve.gif': 'GIF',
  'public.file-url': 'file link',
};

/** A clipboard type as a person would name it; an unknown UTI is shown as itself. */
export function typeName(uti: string): string {
  return TYPE_NAMES[uti] ?? uti;
}

function isDroppedFlavor(value: unknown): value is DroppedFlavor {
  if (typeof value !== 'object' || value === null) return false;
  const v = value as Record<string, unknown>;
  return (
    typeof v.uti === 'string' &&
    typeof v.bytes === 'number' &&
    (v.limit === 'flavorBytes' || v.limit === 'totalBytes')
  );
}

/** `meta.droppedFlavors`, validated. `[]` for an ordinary clip, and for anything malformed. */
export function droppedFlavors(clip: Clip): DroppedFlavor[] {
  const value = (clip.meta as { droppedFlavors?: unknown }).droppedFlavors;
  return Array.isArray(value) ? value.filter(isDroppedFlavor) : [];
}

function listOf(items: readonly string[]): string {
  if (items.length <= 1) return items.join('');
  return `${items.slice(0, -1).join(', ')} and ${items[items.length - 1]}`;
}

/** The preview pane's sentence about what a clip came without, or `null` if nothing. */
export function droppedNote(dropped: readonly DroppedFlavor[]): string | null {
  if (dropped.length === 0) return null;

  const sentences = (['flavorBytes', 'totalBytes'] as const).flatMap((limit) => {
    const these = dropped.filter((d) => d.limit === limit);
    if (these.length === 0) return [];
    const names = listOf(these.map((d) => `${typeName(d.uti)} (${formatBytes(d.bytes)})`));
    const verb = these.length === 1 ? 'was' : 'were';
    const why =
      limit === 'flavorBytes'
        ? `larger than ${LIMIT_SETTINGS.flavorBytes.label}`
        : `no room for it under ${LIMIT_SETTINGS.totalBytes.label}`;
    return [`${names} ${verb} not kept — ${why}.`];
  });

  return `${sentences.join(' ')} The clip still pastes its other types.`;
}

export interface RefusalText {
  readonly title: string;
  readonly reasons: readonly string[];
  readonly remedy: string;
}

/**
 * The banner's three parts.
 *
 * The remedy carries the **digits** to type as well as a readable size. The Settings field
 * takes a byte count (DIBS-079 open question 4), and a rounded "3.1 GB" converted back by hand
 * can come out below the number that was needed — a remedy that does not work.
 */
export function refusalText(refusal: CaptureRefusal): RefusalText {
  const from = refusal.appName ? ` from ${refusal.appName}` : '';
  const title = `A ${formatBytes(refusal.bytes)} copy${from} at ${formatAbsolute(refusal.at)} was not recorded.`;

  const reasons: string[] = [];
  if (refusal.flavorLimit !== null) {
    reasons.push(
      `Every clipboard type it came in is larger than ${LIMIT_SETTINGS.flavorBytes.label} (${formatBytes(refusal.flavorLimit)}).`,
    );
  }
  if (refusal.totalLimit !== null) {
    // Three cases, because the budget counts what the history occupies and a stored copy is a
    // row and index entries as well as its bytes (`CopyLimits::overhead`): a copy a little
    // smaller than the budget, with nothing pinned, can still not fit — and "larger than"
    // would then sit beside a number that says otherwise.
    const limit = `${LIMIT_SETTINGS.totalBytes.label} (${formatBytes(refusal.totalLimit)})`;
    reasons.push(
      refusal.pinnedBytes > 0
        ? `It cannot fit in ${limit}: pinned items hold ${formatBytes(refusal.pinnedBytes)} of it, and pinned items are never removed to make room.`
        : refusal.bytes > refusal.totalLimit
          ? `It is larger than ${limit}.`
          : `It cannot fit in ${limit} beside the space the history itself takes on disk.`,
    );
  }

  const raises: string[] = [];
  if (refusal.flavorLimit !== null) {
    raises.push(`${LIMIT_SETTINGS.flavorBytes.label} to at least ${refusal.bytes} bytes`);
  }
  if (refusal.totalNeeded !== null) {
    raises.push(`${LIMIT_SETTINGS.totalBytes.label} to at least ${refusal.totalNeeded} bytes`);
  }
  const unpin = refusal.totalLimit !== null && refusal.pinnedBytes > 0 ? ', or unpin something,' : '';
  const remedy = `To keep copies like it, raise ${raises.join(' and ')}${unpin} and copy it again.`;

  return { title, reasons, remedy };
}
