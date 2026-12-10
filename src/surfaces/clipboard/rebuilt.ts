/**
 * The types a clip pastes and does not store — `meta.rebuiltFlavors`, from
 * `src-tauri/src/capture/rebuild.rs`.
 *
 * A screenshot comes as a PNG and an uncompressed TIFF of the same picture, and where AppKit
 * rebuilds the TIFF from the PNG exactly — same pixels, colour profile and size — Dibs stores
 * the PNG alone and rebuilds the TIFF when it pastes. So `clip.flavors`, which lists what is
 * *stored*, no longer lists everything the clip *pastes*, and the preview pane's types row read
 * from it alone would say a screenshot is a PNG and nothing else. This is what keeps that row
 * true, and the sentence beside it says why the size is a PNG's — and, when a macOS update has
 * made the rebuild stop matching, that the clip now pastes its PNG alone.
 *
 * Pure, so both are tested without a surface.
 */
import type { Clip, RebuiltFlavor } from '@dibs/api';
import { formatBytes } from './format';
import { typeName } from './sizeLimits';

function isRebuiltFlavor(value: unknown): value is RebuiltFlavor {
  if (typeof value !== 'object' || value === null) return false;
  const v = value as Record<string, unknown>;
  return (
    typeof v.uti === 'string' &&
    typeof v.from === 'string' &&
    typeof v.at === 'number' &&
    typeof v.bytes === 'number'
  );
}

/** `meta.rebuiltFlavors`, validated. `[]` for an ordinary clip, and for anything malformed. */
export function rebuiltFlavors(clip: Clip): RebuiltFlavor[] {
  const value = (clip.meta as { rebuiltFlavors?: unknown }).rebuiltFlavors;
  return Array.isArray(value) ? value.filter(isRebuiltFlavor) : [];
}

/**
 * Every type the clip pastes, in the order it pastes them: what it stores, in the order it was
 * copied with (`clip.flavors` is read in that order), each rebuilt type back in its own slot.
 * A rebuilt type that has stopped matching (`stale`) is not pasted, so it is not listed.
 */
export function pastedTypes(clip: Clip): string[] {
  const types = clip.flavors.map((f) => f.uti);
  const rebuilt = rebuiltFlavors(clip)
    .filter((r) => r.stale !== true)
    .sort((a, b) => a.at - b.at);
  for (const r of rebuilt) types.splice(Math.min(r.at, types.length), 0, r.uti);
  return types;
}

/** The preview pane's sentence about a type it rebuilds rather than stores, or `null`. */
export function rebuiltNote(rebuilt: readonly RebuiltFlavor[]): string | null {
  if (rebuilt.length === 0) return null;
  return rebuilt
    .map((r) => {
      const name = typeName(r.uti);
      const from = typeName(r.from);
      if (r.stale === true) {
        return `This clip pastes as a ${from} only: macOS no longer rebuilds its ${name} exactly as it was copied, so Dibs leaves the ${name} out, and an app that reads only ${name} gets no image from it.`;
      }
      const comment =
        r.dropsComment === true ? ', and without the "Screenshot" comment macOS writes into a TIFF' : '';
      return `The ${name} (${formatBytes(r.bytes)}) is not stored: Dibs rebuilds it from the ${from} when you paste, with the same pixels, colour profile and size${comment}.`;
    })
    .join(' ');
}
