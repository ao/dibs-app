/**
 * A windowed listbox.
 *
 * `src/ui/List` renders every item, which is correct for a handful of results
 * and fatal for a clipboard history: the cap is 1,000,000 rows (§15.5.1), and
 * Maccy's #1 complaint (#310, 60 👍) exists precisely because `NSMenu` could
 * not draw a large history. Only the visible slice plus a small overscan is
 * mounted, so scrolling cost is independent of `count`.
 *
 * This lives in the surface rather than in the design system because the design
 * system is orchestrator-owned. It is deliberately shaped as a drop-in
 * replacement for `List` and should be promoted into `src/ui/List.tsx` — see the
 * stream report.
 *
 * Keyboard handling is *not* here. The clipboard panel owns one document-level
 * keymap (search field, pins, list, and preview all share it), and a second
 * listener inside the list would fight it.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';

export interface VirtualListProps {
  count: number;
  /** Fixed row height in px. The caller also applies it, so nothing can drift. */
  rowHeight: number;
  /** Index within this list, or -1 when the selection lives elsewhere. */
  selectedIndex: number;
  renderRow: (index: number) => ReactNode;
  getKey: (index: number) => string;
  onSelect: (index: number) => void;
  onActivate: (index: number) => void;
  ariaLabel: string;
  /**
   * Pointer movement over a row, with its client coordinates.
   *
   * Deliberately *not* `onSelect`. Hover used to move the selection, which meant
   * a mouse resting over a row silently retargeted ↵ and the delete chord;
   * `useHoverPreview` turns this into a preview-only cursor and needs the
   * coordinates to tell real travel from the `mousemove` a browser re-dispatches
   * when the list scrolls under a stationary pointer.
   */
  onHover?: (index: number, clientX: number, clientY: number) => void;
  /** The pointer left the list entirely — on the container, not per row, so
   * moving between two rows does not blink the hover off and on. */
  onHoverEnd?: () => void;
  /** Rows drawn beyond each edge, so a fast scroll never shows blank space. */
  overscan?: number;
  /**
   * Added to `aria-posinset`, and `aria-setsize` for the whole navigable
   * sequence — the pinned section and this list read as one list to assistive
   * technology even though they are two scroll areas.
   */
  posinsetOffset?: number;
  setSize?: number;
  /**
   * The rendered window has come within [`REACH_END_ROWS`] of the last row, or the
   * list is empty — the moment a paged list asks for its next page, early enough
   * that a scroll does not meet the end first. Called again as the window moves; the
   * caller decides whether a page is due.
   */
  onReachEnd?: () => void;
  /**
   * The listbox's DOM `id`, which also names every option: option `i` is
   * `<id>-opt-<i>`, indexed by the row's position in the whole navigable
   * sequence (so it survives the window scrolling past it).
   *
   * It exists for `aria-activedescendant`, which is the only way a combobox can
   * say which row is live without moving DOM focus into the list — and it *has*
   * to be an id, because that attribute takes an IDREF and nothing else.
   *
   * Optional, and deliberately not auto-generated. A caller that does not wire
   * a combobox has nothing to point at these ids, and an id nobody references is
   * machinery with no consumer (`AGENTS.md` §1.8). Today's one caller is the
   * clip history list in `ClipboardSurface`; `AppList` and `NoteList` pass none,
   * so Apps and Notes announce no live row — see the stream report for T-05.4.
   */
  id?: string;
}

/** The `id` of option `index`, given the listbox's own id. One definition, so the
 *  attribute and the thing that references it cannot drift. */
export function optionId(listId: string, index: number): string {
  return `${listId}-opt-${index}`;
}

/**
 * Viewport height assumed before the container has been measured — and under
 * jsdom, where `clientHeight` is always 0 and `ResizeObserver` does not exist.
 * Twenty 44px rows: roughly a real panel, so tests exercise a real window
 * rather than an empty one.
 */
const UNMEASURED_VIEWPORT_PX = 880;

/** How near the end the rendered window comes before [`VirtualListProps.onReachEnd`]: about a screen. */
export const REACH_END_ROWS = 20;

export function VirtualList({
  count,
  rowHeight,
  selectedIndex,
  renderRow,
  getKey,
  onSelect,
  onActivate,
  ariaLabel,
  onHover,
  onHoverEnd,
  overscan = 4,
  posinsetOffset = 0,
  setSize,
  onReachEnd,
  id,
}: VirtualListProps) {
  const ref = useRef<HTMLDivElement>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewport, setViewport] = useState(UNMEASURED_VIEWPORT_PX);

  useEffect(() => {
    const el = ref.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => {
      // A collapsed container (display:none, or an unmeasured first paint) must
      // not shrink the window to zero rows.
      if (el.clientHeight > 0) setViewport(el.clientHeight);
    });
    observer.observe(el);
    if (el.clientHeight > 0) setViewport(el.clientHeight);
    return () => observer.disconnect();
  }, []);

  /**
   * Keep the selected row on screen.
   *
   * The scroll offset is computed rather than delegated to `scrollIntoView`:
   * the render window is derived from `scrollTop`, so it has to be a value this
   * component knows, and `scrollIntoView` is unimplemented in jsdom — which
   * would make every keyboard-navigation test a false pass.
   */
  useLayoutEffect(() => {
    if (selectedIndex < 0 || count === 0) return;
    const top = selectedIndex * rowHeight;
    const bottom = top + rowHeight;

    setScrollTop((current) => {
      const next =
        top < current ? top : bottom > current + viewport ? Math.max(0, bottom - viewport) : current;
      if (next !== current && ref.current) ref.current.scrollTop = next;
      return next;
    });
  }, [selectedIndex, rowHeight, viewport, count]);

  const onScroll = useCallback(() => {
    const el = ref.current;
    if (el) setScrollTop(el.scrollTop);
    // The rows moved under the pointer, so the row it was hovering is no longer the one under
    // it — and the `mousemove` the browser re-dispatches at the same coordinates is deliberately
    // not travel (`useHoverPreview`), so nothing else would say so. Left alone, ⌥P pinned a clip
    // that had scrolled out from under the pointer.
    onHoverEnd?.();
  }, [onHoverEnd]);

  const first = Math.max(0, Math.floor(scrollTop / rowHeight) - overscan);
  const last = Math.min(count - 1, Math.ceil((scrollTop + viewport) / rowHeight) + overscan);

  // Including an EMPTY list, which is at its end before it starts. The history list
  // is empty whenever a page came back all pins — a page's worth of pins, or a search
  // matching that many — and a `count > 0` guard here meant it never asked for the
  // page that holds the history (the verifier, round 3). The caller's `loadMore` asks
  // only after a full page, so an empty list that really is empty asks for nothing.
  const nearEnd = last >= count - 1 - REACH_END_ROWS;
  useEffect(() => {
    if (nearEnd) onReachEnd?.();
  }, [nearEnd, count, onReachEnd]);

  const rows: ReactNode[] = [];
  for (let i = first; i <= last; i++) {
    const selected = i === selectedIndex;
    rows.push(
      <div
        key={getKey(i)}
        // Indexed by position in the whole navigable sequence, not by position in
        // the mounted window: the window moves under the selection, and an
        // `aria-activedescendant` that changed every time the list scrolled would
        // announce a new row for a selection that had not moved.
        id={id === undefined ? undefined : optionId(id, i + posinsetOffset)}
        className="dibs-row dibs-hub-vrow"
        role="option"
        aria-selected={selected}
        aria-posinset={i + 1 + posinsetOffset}
        aria-setsize={setSize ?? count}
        style={{ top: i * rowHeight, height: rowHeight }}
        onMouseMove={(event) => onHover?.(i, event.clientX, event.clientY)}
        onClick={() => {
          // Selection follows the click, then the paste runs: if the paste
          // fails, the toast is about the row the user is looking at.
          onSelect(i);
          onActivate(i);
        }}
      >
        {renderRow(i)}
      </div>,
    );
  }

  return (
    <div
      ref={ref}
      id={id}
      className="dibs-hub-vlist"
      role="listbox"
      aria-label={ariaLabel}
      onScroll={onScroll}
      onMouseLeave={onHoverEnd}
      tabIndex={-1}
    >
      <div className="dibs-hub-vsizer" style={{ height: count * rowHeight }}>
        {rows}
      </div>
    </div>
  );
}
