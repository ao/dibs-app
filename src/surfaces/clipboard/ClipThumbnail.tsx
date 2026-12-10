/**
 * An image clip's thumbnail, in the row and in the preview pane.
 *
 * One component for both because the interesting part is not the `<img>` — it is
 * the two ways there isn't one, and getting those wrong twice would be the
 * obvious mistake:
 *
 * 1. **No thumbnail stored.** Most existing clips will never have one: the key
 *    is `meta.thumbnail` and the capture pipeline only started writing it
 *    recently, so every image captured before then is permanently without.
 *    Rendering `<img src={null}>`, or an `<img>` whose src is a path the
 *    webview cannot load, gets the platform's broken-image glyph — which reads
 *    as "this app is broken", not as "this image has no thumbnail".
 * 2. **A stored thumbnail that will not decode.** Truncated base64, a
 *    mislabelled MIME type. `onError` is the only signal, and without handling
 *    it the row keeps a broken-image icon forever.
 *
 * Both land on the same placeholder, so the failure is quiet and legible rather
 * than loud and wrong.
 *
 * ## Two different images
 *
 * The row draws `meta.thumbnail`, which is ~48px and rides along in `meta_json`
 * for every row of every `list_clips`. The *preview* asks Rust for
 * `get_clip_image` — the real pixels, for exactly one clip — because a 48px
 * thumbnail stretched across a 400px pane is not a preview of anything. Until
 * that resolves (and forever, on a build that has no such command) the pane shows
 * the thumbnail at its own small size rather than a blurry upscale of it, which
 * keeps the first paint instant and honest.
 */
import { useEffect, useState } from 'react';
import type { Clip } from '@dibs/api';
import { clipImage } from './clipboardIpc';
import { imageDimensions, kindGlyph, thumbnailSrc } from './format';

export interface ClipThumbnailProps {
  clip: Clip;
  /**
   * `row` is the mark in the row's leading slot (`--dibs-icon`, so it tracks the text
   * size dial and can never widen the title column); `preview` is the large one in
   * the detail pane, which also explains itself when it is absent.
   */
  variant: 'row' | 'preview';
}

export function ClipThumbnail({ clip, variant }: ClipThumbnailProps) {
  const thumb = thumbnailSrc(clip);
  const [full, setFull] = useState<string | null>(null);
  const [broken, setBroken] = useState(false);

  /**
   * Fetch the real image, for the preview only.
   *
   * `live` rather than an AbortController because there is nothing to abort — the
   * call is a Tauri command, not a fetch. What matters is that a reply for the
   * clip the pointer *used* to be on cannot overwrite the one it is on now: the
   * pane does not remount between clips, so a slow reply would otherwise arrive
   * and replace a correct image with a stale one.
   */
  useEffect(() => {
    if (variant !== 'preview' || clip.kind !== 'image') return;
    let live = true;
    setFull(null);
    void clipImage(clip.id).then((data) => {
      if (live) setFull(data);
    });
    return () => {
      live = false;
    };
  }, [clip.id, clip.kind, variant]);

  const src = full ?? thumb;

  // The pane does not remount between clips, so a stale `broken` would hide a
  // perfectly good image after one bad neighbour.
  useEffect(() => setBroken(false), [src]);

  const dimensions = imageDimensions(clip);

  if (src === null || broken) {
    if (variant === 'row') {
      return (
        <span className="dibs-row-kind">
          <span className="dibs-hub-thumb dibs-hub-thumb-empty" title="No thumbnail stored" aria-hidden>
            {kindGlyph('image')}
          </span>
        </span>
      );
    }
    /**
     * Spec §10: say which of the two it is.
     *
     * "The pixels would not decode" and "there are no pixels here" have different
     * answers — the first is a bug worth reporting, the second is just an old clip
     * captured before the pipeline wrote thumbnails. Both reach this branch, so
     * the sentence has to distinguish them, and the accessible name has to say the
     * same thing the sighted user reads.
     */
    const why = broken
      ? 'This image could not be decoded.'
      : 'No image data stored for this clip.';
    return (
      <div className="dibs-hub-preview-empty" role="img" aria-label={why}>
        <span className="dibs-hub-preview-empty-glyph" aria-hidden>
          {kindGlyph('image')}
        </span>
        <span className="dibs-hub-preview-empty-text">
          {why}
          {dimensions !== null && ` ${dimensions}.`} Paste the clip to get the original.
        </span>
      </div>
    );
  }

  const image = (
    <img
      className={
        variant === 'row'
          ? 'dibs-hub-thumb'
          : // Still the 48px thumbnail: shown at its own size, because a blurry
            // upscale of it looks like a bad preview rather than like one that is
            // still arriving.
            `dibs-hub-preview-image${full === null ? ' dibs-hub-preview-image-thumb' : ''}`
      }
      src={src}
      // Decorative in a row (the kind and dimensions are already announced);
      // in the preview it *is* the content, so it gets a real name.
      alt={variant === 'row' ? '' : `Image clip${dimensions === null ? '' : `, ${dimensions}`}`}
      onError={() => setBroken(true)}
      // The row thumbnail is fixed-size and cropped; the preview one is the
      // whole image, so it must not be able to push the metadata off the pane.
      loading="lazy"
      decoding="async"
      draggable={false}
    />
  );

  // In a row the thumbnail sits in the shared leading slot, so an image clip starts
  // its text in the same column as every other kind of row (`--dibs-icon`). In the
  // pane it is the content and owns its own box.
  return variant === 'row' ? <span className="dibs-row-kind">{image}</span> : image;
}
