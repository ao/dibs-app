/**
 * The preview pane.
 *
 * This pane is the reason ClipBook's author abandoned Maccy (§15.4): long text
 * "just disapears" — truncated with an ellipsis, no full-content view, and the
 * text cannot be selected. All three are requirements here, not niceties:
 *
 * - **No truncation.** `dibs-detail-body` is `pre-wrap` + `break-word`; the full
 *   `previewText` is rendered. Truncation is a *list* concern only (§15.5.7).
 * - **Selectable.** `Detail` sets `user-select: text` inline for exactly this,
 *   and `src/ui/List.test.tsx` already pins it down.
 * - **Metadata.** Source app, first/last copied, copy count, byte size, image
 *   dimensions — the questions you have when two clips look alike.
 *
 * When the store's 4 KB `previewText` cap has actually clipped something, the
 * pane says so. A preview that silently shows 4 KB of a 40 KB clip is the exact
 * failure this pane exists to fix (spec §10: never a silent no-op).
 */
import type { CSSProperties } from 'react';
import type { Clip } from '@dibs/api';
import { Detail } from '../../ui';
import { ClipThumbnail } from './ClipThumbnail';
import { droppedFlavors, droppedNote } from './sizeLimits';
import { pastedTypes, rebuiltFlavors, rebuiltNote } from './rebuilt';
import {
  clipByteSize,
  clipLabel,
  clipSecret,
  SECRET_MASK,
  formatAbsolute,
  formatBytes,
  imageDimensions,
  kindLabel,
  parseCssColor,
  thumbnailSrc,
} from './format';
import { recallFacts } from './SourceHost';

export interface ClipPreviewProps {
  clip: Clip;
  /** `appearance.previewWidth`. */
  width: number;
  /**
   * True when the pointer, not the selection, chose this clip.
   *
   * The pane and the selection can legitimately disagree — hover drives the
   * pane, the keyboard drives what ↵ will paste (see `useHoverPreview`) — so the
   * pane says which mode it is in. Surfaced as a data attribute rather than as a
   * sentence: the hovered row carries a visible tint, so the answer to "about
   * which row?" is already on screen, and a caption on every hover would be
   * noise. The attribute is what lets CSS mark the pane and what a test asserts
   * against.
   */
  fromHover: boolean;
  /**
   * `⌥S`-style label for the un-hide chord, so the pane can name the way back.
   *
   * Passed in rather than read here, because the chord is a preference and this component
   * has no settings access — the same arrangement `ClipRow` uses for its pin and rename
   * labels. Defaulted so the many callers that never show a secret need not thread it.
   */
  secretAcceleratorLabel?: string;
}

const encoder = new TextEncoder();

function metadataFor(clip: Clip): { label: string; value: string }[] {
  const name = clipLabel(clip);
  const rows: { label: string; value: string }[] = [
    ...(name === null ? [] : [{ label: 'Name', value: name }]),
    { label: 'Kind', value: kindLabel(clip.kind) },
    {
      label: 'Source',
      value: clip.source.appName ?? clip.source.bundleId ?? 'Unknown',
    },
    // The page it was copied from, and the words read in an image — none for a hidden clip.
    ...recallFacts(clip),
    { label: 'First copied', value: formatAbsolute(clip.firstCopiedAt) },
    { label: 'Last copied', value: formatAbsolute(clip.lastCopiedAt) },
    { label: 'Copied', value: clip.copyCount === 1 ? 'once' : `${clip.copyCount} times` },
    { label: 'Size', value: formatBytes(clipByteSize(clip)) },
  ];

  const dimensions = imageDimensions(clip);
  if (dimensions !== null) rows.push({ label: 'Dimensions', value: dimensions });

  // What the clip pastes, not only what it stores: a screenshot's TIFF rebuilt from its PNG is
  // pasted and not stored (`rebuilt.ts`), and a row listing `clip.flavors` alone said it was a PNG.
  const types = pastedTypes(clip);
  if (types.length > 1) {
    rows.push({ label: 'Flavors', value: types.join(', ') });
  }

  if (clip.pinAlias) rows.push({ label: 'Alias', value: `⌥${clip.pinAlias.toUpperCase()}` });

  return rows;
}

/**
 * Bytes the store holds of the plain text, versus bytes the preview shows of it.
 *
 * The plain text and not `flavors[0]`: `previewText` is a truncation of the plain text, and since
 * `flavors` is listed in the order the copy brought them, the first is as often a screenshot's
 * TIFF or a page's HTML — which made "16.9 MB more is stored than the preview index holds" of an
 * image, whose preview is no truncation of anything.
 */
function clippedBytes(clip: Clip): number {
  const text = clip.flavors.find((f) => f.uti === 'public.utf8-plain-text');
  if (!text) return 0;
  return Math.max(0, Number(text.byteSize) - encoder.encode(clip.previewText).length);
}

export function ClipPreview({
  clip,
  width,
  fromHover,
  secretAcceleratorLabel = '⌥S',
}: ClipPreviewProps) {
  const secret = clipSecret(clip);
  // Not for a secret: the swatch *is* the content, and `previewText` on a hidden colour
  // clip is its name, which would parse as no colour anyway — but relying on that would
  // make the masking an accident of the parser rather than a decision.
  const color = clip.kind === 'color' && !secret ? parseCssColor(clip.previewText) : null;
  const clipped = clippedBytes(clip);
  const name = clipLabel(clip);
  // Drawn only in the not-secret branch below, for the reason `clipped` is: a size is a fact
  // about the content. That branch is the one guard — "is not mentioned on a hidden clip" holds it.
  const notKept = droppedNote(droppedFlavors(clip));
  // Beside it and for the same reason: "Size" is what is stored, which for a rebuilt screenshot
  // is its PNG's — and it is a size, so it is drawn where `notKept` is, never on a hidden clip.
  const rebuilt = rebuiltNote(rebuiltFlavors(clip));

  return (
    <aside
      className="dibs-hub-preview"
      // A custom property rather than `width`, so the stacked fallback for a
      // narrow panel can override it in CSS without fighting an inline style.
      style={{ '--dibs-hub-preview-w': `${width}px` } as CSSProperties}
      data-from-hover={fromHover}
      aria-label="Preview"
    >
      {/* The clip's own name is a better title than its kind — "Prod deploy
          token" tells you what you are looking at and "Text" does not. The kind
          is still in the metadata table below. */}
      <Detail title={name ?? kindLabel(clip.kind)} metadata={metadataFor(clip)}>
        {color !== null && (
          <span
            className="dibs-hub-preview-swatch"
            style={{ background: color }}
            role="img"
            aria-label={`Colour ${clip.previewText.trim()}`}
          />
        )}

        {/* Every *unhidden* image clip gets the block, thumbnail or not: the pane is
            where you look to answer "which screenshot is this", and an image clip that
            showed only its filename there was feedback #3.

            `!secret` is the half Rust cannot reach. `ClipThumbnail` draws
            `meta.thumbnail` first and swaps in the fetched original only when it
            arrives — and marking leaves `meta` alone by design (DIBS-111 criterion 9,
            which is how the row keeps its name) — so the 48px picture is already in
            this renderer's hands before `get_clip_image` is called, and the store
            refusing the original does nothing about it. `ClipRow.tsx` has always
            returned its lock branch ahead of the thumbnail; the pane had not. */}
        {!secret && (clip.kind === 'image' || thumbnailSrc(clip) !== null) && (
          <ClipThumbnail clip={clip} variant="preview" />
        )}

        {/* A secret's body, and the note that explains what the pane is not showing.
            The pane is the one place whose whole job is "show me all of it", so it has to
            say *why* it isn't, or a hidden clip reads as an empty one. */}
        {secret ? (
          <>
            <div className="dibs-hub-secret-mask" aria-label="contents hidden">
              {SECRET_MASK}
            </div>
            <p className="dibs-hub-preview-note">
              Hidden. <kbd>↵</kbd> still pastes the real contents; press{' '}
              <kbd>{secretAcceleratorLabel}</kbd> to show them again.
            </p>
          </>
        ) : (
          <>
            {/* dir="auto" so an RTL clip is laid out right-to-left instead of
                arriving as visually scrambled bidi. */}
            <div dir="auto">{clip.previewText}</div>

            {/* Suppressed for a secret above, and not merely because it would read
                oddly: the arithmetic is `byteSize − previewText.length`, so on a hidden
                clip it would announce the length of the thing being hidden. */}
            {clipped > 0 && (
              <p className="dibs-hub-preview-note">
                {formatBytes(clipped)} more is stored than the preview index holds. Paste the clip
                to get all of it.
              </p>
            )}

            {/* A type shed by `capture/limits.rs`. Here and not in a banner: the clip was
                recorded and pastes, and this is the pane that lists the types it did keep. */}
            {notKept !== null && <p className="dibs-hub-preview-note">{notKept}</p>}
            {rebuilt !== null && <p className="dibs-hub-preview-note">{rebuilt}</p>}
          </>
        )}
      </Detail>
    </aside>
  );
}
