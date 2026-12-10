/**
 * The pinned section.
 *
 * Pins are the most-complained-about subsystem in Maccy's tracker — six issues,
 * 30+ 👍 combined (§15.1) — and #307 is specifically that they eat the list.
 * So this has its own height budget (`appearance.pinnedSectionMaxRows`) and its
 * own scroll area, and it collapses: the pinned set can grow without ever
 * costing the history more than a fixed number of rows.
 *
 * Not windowed. The budget caps how many rows are drawn, so the DOM is bounded
 * by construction and windowing would only add machinery.
 */
import { useEffect, useRef, type ReactNode } from 'react';
import type { Clip } from '@dibs/api';

export interface PinnedSectionProps {
  clips: readonly Clip[];
  /** Index within `clips`, or -1 when the selection is in the main list. */
  selectedIndex: number;
  collapsed: boolean;
  onToggleCollapsed: () => void;
  rowHeight: number;
  maxRows: number;
  renderRow: (clip: Clip, index: number) => ReactNode;
  onSelect: (index: number) => void;
  onActivate: (index: number) => void;
  /** Pointer travel over a row — a preview cursor, never the selection. See
   * `useHoverPreview` and the note on `VirtualListProps.onHover`. */
  onHover?: (index: number, clientX: number, clientY: number) => void;
  onHoverEnd?: () => void;
  /** Total navigable rows, for `aria-setsize`. */
  setSize: number;
}

export function PinnedSection({
  clips,
  selectedIndex,
  collapsed,
  onToggleCollapsed,
  rowHeight,
  maxRows,
  renderRow,
  onSelect,
  onActivate,
  onHover,
  onHoverEnd,
  setSize,
}: PinnedSectionProps) {
  const rowRefs = useRef<(HTMLDivElement | null)[]>([]);

  useEffect(() => {
    if (collapsed || selectedIndex < 0) return;
    // Guarded: jsdom does not implement scrollIntoView.
    rowRefs.current[selectedIndex]?.scrollIntoView?.({ block: 'nearest' });
  }, [selectedIndex, collapsed]);

  if (clips.length === 0) return null;

  return (
    <section className="dibs-hub-pins" aria-label="Pinned clips">
      {/* A real <button>, so Tab reaches it and Space toggles it without the
          panel having to invent another global chord. */}
      <button
        type="button"
        className="dibs-hub-pins-header"
        aria-expanded={!collapsed}
        onClick={onToggleCollapsed}
      >
        <span className="dibs-hub-disclosure" aria-hidden>
          {collapsed ? '▸' : '▾'}
        </span>
        Pinned
        <span className="dibs-hub-pins-count">{clips.length}</span>
      </button>

      {!collapsed && (
        <div
          className="dibs-hub-pins-list"
          role="listbox"
          aria-label="Pinned clips"
          style={{ maxHeight: Math.min(clips.length, maxRows) * rowHeight }}
          onMouseLeave={onHoverEnd}
          // Its own scroll area: a scroll moves the rows under the pointer (see `VirtualList`).
          onScroll={onHoverEnd}
        >
          {clips.map((clip, i) => {
            const selected = i === selectedIndex;
            return (
              <div
                key={clip.id}
                ref={(el) => {
                  rowRefs.current[i] = el;
                }}
                className="dibs-row"
                role="option"
                aria-selected={selected}
                aria-posinset={i + 1}
                aria-setsize={setSize}
                style={{ height: rowHeight }}
                onMouseMove={(event) => onHover?.(i, event.clientX, event.clientY)}
                onClick={() => {
                  onSelect(i);
                  onActivate(i);
                }}
              >
                {renderRow(clip, i)}
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
}
