/**
 * An image clip, as big as the window will allow — and then bigger, because the window is
 * not big enough.
 *
 * "for images, another Action they should have by default is being able to preview them
 * Full Screen quickly. as the current small previews are too small in most cases."
 *
 * ## Why this is not the preview pane made wider
 *
 * The preview pane is a *sidebar* — it exists so you can keep arrowing the list while
 * seeing what each row holds, so it is bounded by `appearance.previewWidth` and shares the
 * window with the rows. Widening it does not solve the problem, because the problem is
 * that a screenshot of a screen does not fit in a fraction of a window. So this covers the
 * whole panel, the list included, and shows one image fitted to that space.
 *
 * ## Why fitting the panel was still not big enough, which is the second ask
 *
 * "cmd+Y to show the preview, the image should be much bigger so we can see a zoomed
 * version." The first build of this screen fitted and stopped: `max-inline-size: 100%` with
 * no `width`, so an image was scaled *down* to the panel and never *up*. That is two
 * different disappointments with one cause.
 *
 * - **A screenshot of a screen.** The panel is 860×800 (`src-tauri/tauri.conf.json`), so a
 *   6016×3384 capture fits at about 14% and every word in it is gone. "Full size" was the
 *   name of a screen that had never shown anything at full size. The panel cannot grow — it
 *   is the window — so the only route to legible is to let the image exceed the stage and to
 *   let the user move around inside it.
 * - **A small image.** Never upscaled, deliberately: an upscaled 200px capture is blurrier
 *   than the original and reads as a rendering bug. That reasoning is kept and is still why
 *   **fit is the default and fit still never enlarges** — the first paint is honest. What
 *   changed is that it is no longer the only thing on offer. A user who wants the blur can
 *   ask for it; a build that refuses to magnify at all was answering a question about
 *   rendering quality with a decision about what the user is allowed to look at.
 *
 * So: `+` and `−` step the zoom, `0` returns to fit, `1` is actual size, and the arrows pan
 * once there is more image than stage. All of them are named in this screen's own footer,
 * because the verb that opens it already advertises them — `image.fullscreen`'s search
 * keywords in `src-tauri/src/actions/builtin.rs` include `"zoom"` and `"big"` — and a
 * promise kept only in a search keyword is the worst place to keep one.
 *
 * `+` from fit magnifies relative to the *fitted* size rather than to the natural size,
 * measured off the rendered element. Scaling from natural instead would make the first `+`
 * on a 6016px screenshot a 7× jump and the first `+` on a 200px icon do nothing at all.
 *
 * ## Why the magnified image is not centred, which is the whole of "and then move around"
 *
 * The stage is a centring flex box (`justify-content: center; align-items: center`,
 * `clipboard.css`), which is right for an image that fits and is a trap for one that does
 * not: a scroll container whose child is centre-aligned overflows at **both** ends, and the
 * start-side half is unreachable — `scrollLeft`/`scrollTop` floor at 0 and no scrollbar goes
 * below it. A zoom built that way magnifies a 6016×3384 screenshot and then shows only its
 * bottom-right corner for ever, which is worse than the small picture the user complained
 * about because it looks like it ought to work.
 *
 * **The release is `safe center` on the stage, in `clipboard.css` — not a margin on the image.**
 * The first version of this file used `margin: auto` and reasoned that auto margins "resolve to
 * zero when the free space is negative, which puts the entire overflow on the end side". The first
 * half is true and the conclusion does not follow: resolving to zero leaves
 * `justify-content: center` applying exactly as it did before, so the overflow stays on both
 * sides. It repaired the block axis by accident and left the left 1074px of a magnified
 * 6016×3384 screenshot unreachable — measured in Chromium 154 on that fixture, after the fix.
 *
 * Auto margins absorb only POSITIVE free space; there is no such thing as an auto margin that
 * acts on overflow. `safe center` is the keyword that does: align as asked while the child fits,
 * fall back to `start` the moment it does not. One declaration per axis in the stylesheet, where
 * alignment already lives, and nothing here to drift.
 *
 * ## Why it fetches rather than reusing the thumbnail
 *
 * The row's thumbnail is at most 48px on its longest edge and 16 KiB, which is a mark on a
 * row rather than a picture. `get_clip_image` returns the full stored image, and it is
 * fetched on open rather than held with the clip because a 999-row history of full-size
 * images is not a thing to keep in a React list.
 *
 * ## The hidden case, which this screen used to get backwards
 *
 * A clip marked secret still has `kind === 'image'`, so ⌘Y opens this screen on it. The
 * store refuses the pixels — `clip_image_data_url` returns `Ok(None)` for a secret — and
 * `Ok(None)` is *also* the command's word for "this clip has no image flavour". One value,
 * two meanings: the viewer read the refusal as an absence and told the user
 * *"This clip has no stored image."* about an image that is stored, while its own footer
 * printed that image's byte count two lines below.
 *
 * It is a privacy defect even though nothing leaked, because of where the sentence sends the
 * user. Somebody who hid a screenshot of a password vault and is told it is gone either
 * deletes the clip or goes back and copies it again — which produces a new, **unmarked**
 * clip holding the same secret, which is the one thing marking it was for.
 *
 * So the decision is read from the clip, here, where `meta.secret` already is. Not from a
 * widened command: letting `get_clip_image` distinguish the two cases would put "this clip
 * is secret" into a reply available to every caller, in order to fix a sentence. And the
 * words are the ones the rest of the app already uses for this state — `Hidden <kind>` from
 * the row, the remedy clause from the preview pane — rather than a third spelling of one
 * condition.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { MouseEvent as ReactMouseEvent } from 'react';
import type { Clip } from '@dibs/api';
import { invoke } from '../../ipc/client';
import { isImeKeystroke } from './accelerator';
import { clipByteSize, clipSecret, formatBytes, kindLabel } from './format';

export interface ImageViewerProps {
  readonly clip: Clip;
  readonly onClose: () => void;
  /**
   * `⌥S`-style label for the un-hide chord, so this screen can name the way back.
   *
   * Passed in rather than read here, for the same reason `ClipPreview` takes it: the chord
   * is a preference and this component has no settings access. Defaulted to the shipped
   * accelerator so the single mount site needs no change to get an honest message, and so a
   * caller that forgets it degrades to a correct label rather than to a blank.
   */
  readonly secretAcceleratorLabel?: string;
}

/**
 * The zoom floor and ceiling. Below the floor there is nothing to see; above the ceiling a
 * stored image is a wall of its own pixels and the browser is decoding for nothing.
 */
const MIN_SCALE = 0.1;
const MAX_SCALE = 8;
/** One press is one step. 1.5 rather than 2, because doubling overshoots "a bit closer". */
const STEP = 1.5;
/** Pixels an arrow press moves the stage. A line, not a page: page-sized panning overshoots. */
const PAN = 80;

/** Stable because exactly one viewer is mounted at a time (`ClipboardSurface` mounts it once). */
const HIDDEN_NOTE_ID = 'dibs-hub-imageviewer-hidden';

function clamp(value: number): number {
  return Math.min(MAX_SCALE, Math.max(MIN_SCALE, value));
}

/**
 * What capture recorded, as numbers.
 *
 * The same two `meta` fields `imageDimensions` formats for the preview pane, read here
 * rather than reused because this needs them as numbers to multiply. It is the *fallback*:
 * the decoded image wins when it has arrived, because that is what is actually stored rather
 * than what capture believed. Having a fallback at all is what makes the first `+` work
 * before — or without — a `load` event, and a cached image whose `load` fired before React
 * attached the handler is a real and silent way never to get one.
 */
function metaPixels(clip: Clip): { w: number; h: number } | null {
  const { width, height } = clip.meta as { width?: unknown; height?: unknown };
  if (typeof width !== 'number' || typeof height !== 'number') return null;
  if (width <= 0 || height <= 0) return null;
  return { w: width, h: height };
}

export function ImageViewer({ clip, onClose, secretAcceleratorLabel = '⌥S' }: ImageViewerProps) {
  const secret = clipSecret(clip);

  /** `undefined` while loading, `null` when there is nothing stored. Moot when `secret`. */
  const [src, setSrc] = useState<string | null | undefined>(undefined);
  const [error, setError] = useState<string | null>(null);
  /** Natural pixel dimensions, once the browser has decoded it. */
  const [decoded, setDecoded] = useState<{ w: number; h: number } | null>(null);
  /**
   * `null` is fit-to-stage; a number is an explicit multiplier of the natural size.
   *
   * Two states rather than one number seeded with the fit scale, because the fit scale is not
   * known until the element has been laid out and it changes when the window is resized.
   * `null` means "whatever fits", which stays true across a resize; a number frozen at open
   * would stop meaning fit the moment the window moved.
   */
  const [scale, setScale] = useState<number | null>(null);

  const stageRef = useRef<HTMLDivElement | null>(null);
  const imgRef = useRef<HTMLImageElement | null>(null);

  useEffect(() => {
    let live = true;
    setSrc(undefined);
    setError(null);
    setDecoded(null);
    setScale(null);

    // Not asked for at all when the clip is hidden. The store would refuse it, so the only
    // thing the round trip could add is `Ok(None)` — the value whose second meaning is the
    // false sentence this branch exists to stop.
    if (secret) {
      setSrc(null);
      return;
    }

    invoke<string | null>('get_clip_image', { clipId: clip.id })
      .then((data) => {
        if (!live) return;
        setSrc(data ?? null);
      })
      .catch((err: unknown) => {
        if (!live) return;
        // The backend's own words. "This clip has no image" and "the blob is missing
        // from disk" are different problems, and only one of them is the user's to
        // care about. Design §10 (`## 10. Error handling`) has no row for a missing
        // blob; the standard it sets for every row it does have is quoted rather than
        // glossed — row 1 is "Accessibility not granted | Visible banner + degraded
        // copy-only mode. **Never a silent no-op.**" and the provider row is "Surface
        // the real status and message. **Never swallow.**"
        setError(err instanceof Error ? err.message : String(err));
        setSrc(null);
      });

    return () => {
      live = false;
    };
  }, [clip.id, secret]);

  /** True when there is a picture on the stage — the only state in which zoom means anything. */
  const showing = typeof src === 'string';
  const natural = decoded ?? metaPixels(clip);

  /**
   * The scale the stage is currently drawing at, measured rather than computed.
   *
   * At fit the browser owns the number: it is whatever `max-*` resolved to. Reading it off
   * the element is the only way to magnify *from what the user is looking at*. `clientWidth`
   * is 0 in a layout-free environment, so this falls back to 1 — which is why a test can
   * assert the attribute and must not pretend to assert the pixels.
   */
  const measuredScale = useCallback((): number => {
    if (scale !== null) return scale;
    const img = imgRef.current;
    if (img === null || natural === null) return 1;
    return img.clientWidth > 0 ? img.clientWidth / natural.w : 1;
  }, [natural, scale]);

  const zoomBy = useCallback(
    (factor: number) => setScale(clamp(measuredScale() * factor)),
    [measuredScale],
  );

  /**
   * ⎋ and ↵ close; `+ − 0 1` zoom; the arrows pan. Capture-phase, all of it.
   *
   * Capture because the hub's own keymaps are on the document too, and ⎋ over this must
   * mean "close the image" rather than also "hide the window" — the same one-key-two-
   * effects bug the Settings pane had. `stopPropagation`, not just `preventDefault`, for
   * exactly that reason.
   *
   * ↵ closes as well because this is a *look*, not a decision: having looked, the thing
   * you want is the list back, and both keys agreeing costs nothing.
   *
   * The zoom keys are claimed **only while an image is on the stage**. Over `Loading…`, over
   * an absent image and over a hidden one they are not swallowed, so this screen never takes
   * a key away from the surface underneath in order to do nothing with it. The arrows are
   * additionally only claimed once the image overflows the stage, so list navigation behind a
   * fitted image is untouched — and panning is what makes the magnified image reachable rather
   * than a view of one corner, which it is only because the image is not centred when it
   * overflows (see the note at the top of this file: the origin of the scroll is the image's own
   * top-left, so `0,0` and the end of each axis are the two corners and everything is between).
   *
   * An axis that overflows is claimed **whole**, including a press at either end that moves
   * nothing. That reads as an exception to the rule above and is not one: the alternative is
   * that an arrow at the left edge falls through to the list and silently moves the selection
   * *behind* the image, so ⎋ returns the user to a different row than the one they were
   * looking at. A key that does nothing visible is better than a key that changes something
   * invisible.
   */
  const onKeyDown = useCallback(
    (event: KeyboardEvent) => {
      // The search field keeps focus under this screen, so a composition can be open
      // beneath it — ⌘Y is a chord, and a chord is the app's even mid-composition. Every
      // key below is a bare one an input method spends (↵ accepts, ⎋ dismisses, the arrows
      // walk candidates, `+` and digits are being composed), and this listener runs first
      // and stops what it claims, so claiming them closed the viewer on a ↵ that was meant
      // for 日本 and left the input method its key nowhere.
      if (isImeKeystroke(event)) return;

      const stop = () => {
        event.preventDefault();
        event.stopPropagation();
      };

      if (event.key === 'Escape' || event.key === 'Enter') {
        stop();
        onClose();
        return;
      }

      if (!showing || event.metaKey || event.ctrlKey || event.altKey) return;

      // `=` as well as `+`, because `+` is shift-`=` on a US layout and charging the user a
      // modifier for the commonest press on this screen is a toll for nothing.
      if (event.key === '+' || event.key === '=') {
        stop();
        zoomBy(STEP);
        return;
      }
      if (event.key === '-' || event.key === '_') {
        stop();
        zoomBy(1 / STEP);
        return;
      }
      if (event.key === '0') {
        stop();
        setScale(null);
        return;
      }
      if (event.key === '1') {
        stop();
        setScale(1);
        return;
      }

      const stage = stageRef.current;
      if (stage === null) return;
      const overflowsX = stage.scrollWidth > stage.clientWidth;
      const overflowsY = stage.scrollHeight > stage.clientHeight;

      if ((event.key === 'ArrowLeft' || event.key === 'ArrowRight') && overflowsX) {
        stop();
        stage.scrollLeft += event.key === 'ArrowRight' ? PAN : -PAN;
        return;
      }
      if ((event.key === 'ArrowUp' || event.key === 'ArrowDown') && overflowsY) {
        stop();
        stage.scrollTop += event.key === 'ArrowDown' ? PAN : -PAN;
      }
    },
    [onClose, showing, zoomBy],
  );

  useEffect(() => {
    document.addEventListener('keydown', onKeyDown, true);
    return () => document.removeEventListener('keydown', onKeyDown, true);
  }, [onKeyDown]);

  /**
   * The explicit size, when the user has asked for one.
   *
   * `max-inline-size`/`max-block-size` have to be *released* as well as a size set: the
   * stylesheet caps the image at the stage, which is the whole point at fit and is precisely
   * what has to go when the user has asked for more image than stage.
   *
   * **No `margin` here.** An earlier version set `margin: auto` to make the overflow reachable
   * and it did not work — see the note at the top of this file. Reachability is the stage's
   * `justify-content: safe center` / `align-items: safe center`, and it belongs there because
   * alignment is a container decision. These four properties are inline only because the numbers
   * come from this component's state.
   */
  const imageStyle = useMemo(() => {
    if (scale === null || natural === null) return undefined;
    return {
      inlineSize: `${Math.round(natural.w * scale)}px`,
      blockSize: `${Math.round(natural.h * scale)}px`,
      maxInlineSize: 'none',
      maxBlockSize: 'none',
    } as const;
  }, [natural, scale]);

  /**
   * Zoomed means an explicit size is *in force*, not merely requested.
   *
   * `scale` alone is the request. It only becomes a size when the pixel dimensions are known,
   * and they are unknown until `load` fires on a clip whose `meta` carries no `width`/`height`
   * — a stored blob the webview cannot decode never gets there at all. Reporting `150%` and
   * making the stage scrollable off `scale` alone described a state that was not true: the
   * stylesheet's cap was still on, so nothing had resized and there was nothing to scroll.
   * Every signal that says "bigger than fit" therefore hangs off the style, which is the thing
   * that actually makes it bigger.
   */
  const zoomed = imageStyle !== undefined;

  /**
   * A click dismisses — except on the picture itself once the picture is bigger than the stage.
   *
   * At fit the whole surface really is the image and its backdrop, so aiming is a tax and a
   * click anywhere goes back. Zoomed, that is no longer true: the stage is a scroll container
   * holding something the user is reading, with a scrollbar on it, and a click on a magnified
   * image is the single most natural pointer gesture there is. Taking four `+` presses and the
   * screen away on one of them is the recoverability failure — the zoom is not restored on
   * reopen, deliberately, because fit is the honest first paint — so the gesture is scoped out
   * of the stage rather than defended against afterwards.
   *
   * ⎋, ↵ and `0` are all unaffected, so no state here has to be clicked out of.
   */
  const onSurfaceClick = useCallback(
    (event: ReactMouseEvent<HTMLDivElement>) => {
      if (zoomed && stageRef.current?.contains(event.target as Node) === true) return;
      onClose();
    },
    [onClose, zoomed],
  );

  /** The decoded size when there is one, so the bar reports what is stored, not what capture said. */
  const dimensions = decoded === null ? null : `${decoded.w} × ${decoded.h}`;
  const size = clipByteSize(clip);
  /**
   * `Hidden image`, derived exactly as the row derives it.
   *
   * `kindLabel` has no `image` case, so it falls through to its capitalise branch and the
   * lower-casing brings it back — which is how `ClipRow` already renders `Hidden image` for
   * this very clip. Taking the same expression rather than the literal is what stops the two
   * surfaces drifting the next time a kind is renamed.
   */
  const hiddenNoun = `Hidden ${kindLabel(clip.kind).toLowerCase()}`;

  /**
   * `Fit`, or the percentage — read off the same state the stage is drawing at.
   *
   * `Fit` rather than a percentage at the default, because the percentage at fit is whatever
   * the window happens to be, and `zoomed` rather than `scale` so the bar cannot announce
   * `150%` over an image that is still capped at the stage.
   */
  const zoomLabel = zoomed && scale !== null ? `${Math.round(scale * 100)}%` : 'Fit';

  return (
    // `role="dialog"` and `aria-modal`, unlike the note editor: this genuinely *is* a
    // thing over the top of something you go back to.
    <div
      className="dibs-hub-imageviewer"
      role="dialog"
      aria-modal="true"
      aria-label="Image, full size"
      // The name stays constant — a dozen tests and every screen reader's "where am I" use
      // it — so the one state that contradicts the name is attached as a *description*
      // instead. Without it a screen-reader user pressing ⌘Y on a hidden clip hears
      // "Loading…" and then silence, because the stage swaps in after an await.
      aria-describedby={secret ? HIDDEN_NOTE_ID : undefined}
      // `cursor: zoom-out` in `clipboard.css` was a loose synonym for "back" while this screen
      // had one state. It is a lie now: the app has a real zoom-out on `−` and a real fit on
      // `0`, so a pointer naming one operation while performing another is the "false" failure
      // in miniature. Overridden here rather than deleted at source only because
      // `clipboard.css` is not this change's to edit — the rule should go. See the hand-back.
      style={{ cursor: 'default' }}
      onClick={onSurfaceClick}
    >
      <div
        className="dibs-hub-imageviewer-stage"
        ref={stageRef}
        // Scrollable only when there is something to scroll. At fit the image is inside the
        // stage by construction, and a scroll container there would offer a scrollbar over
        // nothing. Keyed off `zoomed` rather than `scale`, so the stage never becomes a scroll
        // container around an image that has not actually been resized.
        style={zoomed ? { overflow: 'auto' } : undefined}
      >
        {secret ? (
          /**
           * The honest message, announced rather than merely drawn.
           *
           * Both halves of it are quotations. `Hidden image` is the row's noun phrase for a
           * hidden clip with nothing to display; the second sentence is the preview pane's
           * remedy clause, word for word. A third phrasing for one state is how this app
           * came to disagree with itself about ⌘V across two windows.
           */
          <p className="dibs-hub-imageviewer-status" id={HIDDEN_NOTE_ID} role="status">
            {`${hiddenNoun}. `}
            <kbd>↵</kbd> still pastes the real contents; press{' '}
            <kbd>{secretAcceleratorLabel}</kbd> to show them again.
          </p>
        ) : (
          <>
            {src === undefined && <p className="dibs-hub-imageviewer-status">Loading…</p>}

            {src === null && (
              <p className="dibs-hub-imageviewer-status" role="status">
                {error === null
                  ? 'This clip has no stored image.'
                  : `Could not read the image — ${error}`}
              </p>
            )}

            {typeof src === 'string' && (
              <img
                className="dibs-hub-imageviewer-img"
                ref={imgRef}
                src={src}
                alt={clip.previewText || 'Clipboard image'}
                // The zoom state, as an attribute, because the rendered size is a layout
                // fact and layout is exactly what the test environment does not do.
                data-zoom={zoomed ? 'scaled' : 'fit'}
                data-scale={zoomed ? String(scale) : undefined}
                style={imageStyle}
                onLoad={(event) =>
                  setDecoded({
                    w: event.currentTarget.naturalWidth,
                    h: event.currentTarget.naturalHeight,
                  })
                }
              />
            )}
          </>
        )}
      </div>

      {/* The facts a small preview cannot show, and the way out. Dimensions come from the
          decoded image rather than from `meta`, so they are what is actually stored rather
          than what capture recorded.

          The byte figure stays on a hidden clip, and that is deliberate rather than
          overlooked: `clipByteSize` totals the flavour byte sizes, which marking does not
          touch and which the preview pane publishes for the same clip under the label
          `Size`. Removing it here alone would remove no disclosure and would make the two
          screens disagree about one clip. `Image · 2.4 MB` under `Hidden image` is two true
          statements; it was only a contradiction while the stage claimed absence. */}
      <div className="dibs-footer dibs-hub-imageviewer-bar">
        <span className="dibs-hub-count">
          {dimensions === null ? 'Image' : dimensions}
          {size > 0 && ` · ${formatBytes(size)}`}
          {/* Where the zoom is, so "it looks small" and "I am zoomed out" are
              distinguishable, and so returning to fit is a state the user can see they are
              not currently in. The two spellings are decided at `zoomLabel`. */}
          {showing && ` · ${zoomLabel}`}
        </span>
        <span className="dibs-hub-hints">
          {showing && (
            <>
              {/* `{' '}` between the two keys, not a newline: JSX keeps a newline between two
                  pieces of text and *strips* one between an element and its neighbour, which
                  is how this app once shipped a banner reading "press ⌘Vyourself". */}
              <span className="dibs-hub-hint">
                <kbd>+</kbd>{' '}
                <kbd>−</kbd> zoom
              </span>
              <span className="dibs-hub-hint">
                <kbd>0</kbd> fit
              </span>
              <span className="dibs-hub-hint">
                <kbd>1</kbd> 100%
              </span>
            </>
          )}
          {/* Pan, named on screen because the same rule that got the zoom keys into this bar
              applies to the key route that makes the zoom usable: a key route nothing on screen
              mentions is a key route the user does not have.

              Only while zoomed, for two reasons. At fit there is nothing to pan, so naming the
              arrows there would advertise a key that does nothing and would spend width on the
              default footer — and this panel is 860pt wide, which is the cause of the adjacent
              complaint about a footer that overflows. The arrows are claimed on the axes that
              actually overflow, which is a layout fact; `zoomed` is the closest thing this
              component knows without measuring, and the gap between them — scaled, but still
              smaller than the stage — is the one case where this hint is early. */}
          {zoomed && (
            <span className="dibs-hub-hint">
              <kbd>←</kbd>{' '}
              <kbd>→</kbd>{' '}
              <kbd>↑</kbd>{' '}
              <kbd>↓</kbd> pan
            </span>
          )}
          <span className="dibs-hub-hint">
            <kbd>⎋</kbd> back
          </span>
        </span>
      </div>
    </div>
  );
}
