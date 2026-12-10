/**
 * Which clip the preview pane is describing when the pointer is involved.
 *
 * ## The rule: the pointer proposes, the keyboard decides
 *
 * Hover drives the *preview* and nothing else. It never moves `selected`, so
 * ↵, `hotkey.pin`, `hotkey.delete` and `→` always act on the row the user
 * deliberately chose — never on the row the cursor happens to be resting over.
 * Before this hook the rows called `onSelect` from `onMouseMove`, which meant a
 * mouse parked over row 14 silently retargeted the *delete* chord. Two cursors
 * that look different (selection: filled tint plus accent ring; hover: a bare
 * tint) is a much smaller cost than one cursor that two devices fight over.
 *
 * Two failure modes this exists to prevent, both of which a naive
 * `onMouseMove → setHovered` has:
 *
 * 1. **Flicker on travel.** Moving the pointer from the search field to row 14
 *    crosses thirteen rows. Swapping a full-content preview thirteen times on
 *    the way somewhere is a strobe, not a preview. So a row only becomes the
 *    hover target once the pointer has *stayed* on it for `settleMs`; passing
 *    through costs nothing.
 *
 * 2. **Hover fighting the arrow keys.** The list scrolls under a stationary
 *    pointer as the user arrows down, and browsers re-dispatch `mousemove` at
 *    the unchanged coordinates so hover state can be recomputed. Honouring
 *    those would drag the preview back to the mouse on every ↓. A `mousemove`
 *    whose client coordinates equal the last ones we saw is therefore not
 *    travel and is ignored — and any keyboard navigation calls `clear()`, which
 *    hands the preview back to the selection immediately rather than after a
 *    timeout.
 *
 * Ignoring that re-dispatch has a cost the panel pays: when the rows move under a
 * still pointer, nothing the pointer does says so. So the panel calls `clear()`
 * itself whenever they do — a scroll, a rebuilt list, another tab, the window
 * hidden. Without that, ⌥P ⌥R ⌥S acted on a hovered clip that was no longer under
 * the pointer at all.
 *
 * ## Why an id and not an index
 *
 * The list reorders while the panel is open — a new clip arrives, a search
 * narrows, a pin jumps a row into the pinned section. A remembered *index*
 * would then name a different clip and the preview would change content with
 * the pointer completely still. A remembered id either still exists (correct
 * preview) or does not (fall back to the selection), and both are right.
 */
import { useCallback, useEffect, useRef, useState } from 'react';

/**
 * How long the pointer must rest on a row before it owns the preview.
 *
 * Short enough to feel like hover rather than a menu delay (Maccy's own
 * `previewDelay` ships at 1.5s and is a standing complaint), long enough that
 * crossing a row on the way past never registers. A 44px row at any ordinary
 * pointer speed is crossed in well under this.
 */
export const HOVER_SETTLE_MS = 120;

export interface HoverPreview {
  /** The clip id the pointer has settled on, or `null`. */
  readonly hoveredId: string | null;
  /**
   * Report pointer movement over a row. Coordinates are `clientX`/`clientY`;
   * they are what distinguishes real travel from a scroll-induced re-dispatch.
   */
  readonly onRowMove: (id: string, clientX: number, clientY: number) => void;
  /**
   * Give the preview back to the selection now.
   *
   * Called from several places with one meaning — "the pointer is no longer
   * pointing at what it was": the list's `onMouseLeave`, every keyboard
   * navigation in the panel's keymap, and everything that moves the rows under
   * a still pointer (see the header).
   */
  readonly clear: () => void;
}

export function useHoverPreview(settleMs: number = HOVER_SETTLE_MS): HoverPreview {
  const [hoveredId, setHoveredId] = useState<string | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  /**
   * The committed value, mirrored in a ref.
   *
   * Read inside `onRowMove`, which fires far more often than the panel
   * re-renders; a `useState` updater would have to run the comparison as a side
   * effect during the render phase, which StrictMode double-invokes.
   */
  const settled = useRef<string | null>(null);
  /** The row a pending timer will promote, so re-entrant moves do not restart it. */
  const pending = useRef<string | null>(null);
  /** Where the pointer last actually was. `null` until it has moved once. */
  const at = useRef<{ x: number; y: number } | null>(null);

  const cancel = useCallback(() => {
    if (timer.current !== null) {
      clearTimeout(timer.current);
      timer.current = null;
    }
    pending.current = null;
  }, []);

  // A timer that outlives the panel would call `setHoveredId` on an unmounted
  // component every time the window is hidden with the pointer over a row.
  useEffect(() => cancel, [cancel]);

  const onRowMove = useCallback(
    (id: string, clientX: number, clientY: number) => {
      const last = at.current;
      // Not travel: the browser re-hovering after the list scrolled beneath a
      // pointer that never moved. See the header, failure mode 2.
      if (last !== null && last.x === clientX && last.y === clientY) return;
      at.current = { x: clientX, y: clientY };

      // Moving *within* the row that already owns the preview: nothing to
      // commit, but a timer aiming anywhere else is now stale.
      if (settled.current === id) {
        cancel();
        return;
      }
      if (pending.current === id) return;

      cancel();
      pending.current = id;
      timer.current = setTimeout(() => {
        timer.current = null;
        pending.current = null;
        settled.current = id;
        setHoveredId(id);
      }, settleMs);
    },
    [cancel, settleMs],
  );

  const clear = useCallback(() => {
    cancel();
    settled.current = null;
    setHoveredId(null);
  }, [cancel]);

  return { hoveredId, onRowMove, clear };
}
