import { useCallback, useEffect, useLayoutEffect, useRef, type ReactNode } from 'react';
// The composition rule's one home, beside this primitive rather than in a surface: a
// second copy of a keyboard rule is the thing that drifts — `ActionsPanel` had already
// grown its own, and it was wrong (`TKT-063`).
import { destructiveActivation, type DestructiveActivation } from './DestructiveConfirmation';
import { isImeKeystroke } from './ime';

export interface ListProps<T> {
  items: T[];
  selectedIndex: number;
  onSelectionChange: (index: number) => void;
  /**
   * Pointer activation includes when the press began. A destructive surface can then reject
   * a click that was already queued before its confirmation became visible.
   */
  onActivate?: (index: number, activation?: DestructiveActivation) => void;
  /**
   * Keyboard activation includes when the keydown began. A destructive surface can then
   * reject an event that was already in flight before its confirmation became visible.
   */
  onKeyActivate?: (index: number, activation: DestructiveActivation) => void;
  renderItem: (item: T, index: number, selected: boolean) => ReactNode;
  getKey: (item: T, index: number) => string;
  ariaLabel?: string;
  /**
   * Rows that label the options after them rather than being options — ⌘M's provider
   * headers. ↑ ↓ step over them, ↵ and a click never activate one, and "option 3 of 12"
   * counts only options. A header may hold buttons of its own, and those keep their ↵.
   */
  isHeader?: (item: T) => boolean;
}

/**
 * Keyboard-first listbox. Selection is clamped rather than wrapped: in a
 * clipboard history, wrapping from the newest item to the oldest is
 * disorienting, and it makes "hold ArrowDown" unusable.
 *
 * Rows are compact (see `--dibs-row-height` in tokens.css), not large tiles —
 * showing many items at once is a deliberate density choice, not an
 * oversight (spec §15.4).
 */
export function List<T>({
  items,
  selectedIndex,
  onSelectionChange,
  onActivate,
  onKeyActivate,
  renderItem,
  getKey,
  ariaLabel = 'Results',
  isHeader,
}: ListProps<T>) {
  const ref = useRef<HTMLDivElement>(null);
  const rowRefs = useRef<(HTMLDivElement | null)[]>([]);
  const pointerDown = useRef(new Map<number, DestructiveActivation>());

  const onKeyDown = useCallback(
    (e: KeyboardEvent) => {
      // ↑ ↓ ↵ are how a candidate is chosen and accepted in Japanese, Chinese and Korean
      // input, and this listener is on `document`, so it hears them while the filter
      // field's candidate window is open. Acting on them moved the selection under the
      // user and ran the verb on the ↵ that was meant to accept 日本 (`TKT-063`).
      if (isImeKeystroke(e)) return;
      const header = (i: number): boolean => {
        const item = items[i];
        return item !== undefined && isHeader !== undefined && isHeader(item);
      };
      // The nearest option in `step`'s direction, or — at either end — where selection is,
      // clamped: selection stops at the last option rather than wrapping or landing on a
      // header.
      const next = (step: 1 | -1): number => {
        for (let i = selectedIndex + step; i >= 0 && i < items.length; i += step) {
          if (!header(i)) return i;
        }
        return Math.max(0, Math.min(selectedIndex, items.length - 1));
      };
      if (e.key === 'ArrowDown') {
        e.preventDefault();
        onSelectionChange(next(1));
      } else if (e.key === 'ArrowUp') {
        e.preventDefault();
        onSelectionChange(next(-1));
      } else if (e.key === 'Enter' && !e.metaKey && !e.ctrlKey) {
        // ⌘↵ and ⌃↵ are not ↵: they are chords a surface may mean something else by (⌘↵ asks AI
        // in the hub), and running the selected row on one acted on a chord nobody meant as "run".
        // A button in a header row owns its own ↵. Taking it here would activate the
        // selected option and, by cancelling the keydown, swallow the button's click.
        if (e.target instanceof Element && e.target.closest('button') && ref.current?.contains(e.target)) {
          return;
        }
        e.preventDefault();
        // The browser emits repeat keydowns while one physical Enter remains held. Passing
        // those through lets one press arm and answer a destructive confirmation after React
        // draws it, so repeats are consumed but never activate a row.
        if (e.repeat) return;
        if (!header(selectedIndex)) {
          if (onKeyActivate !== undefined) onKeyActivate(selectedIndex, destructiveActivation(e, 'keyboard'));
          else onActivate?.(selectedIndex);
        }
      }
    },
    [isHeader, items, onActivate, onKeyActivate, onSelectionChange, selectedIndex],
  );

  // Listen on the document: the panel's search field owns DOM focus, so the
  // list itself never receives key events directly.
  //
  // In a layout effect, not a passive one: the handler closes over this render's rows, and React
  // runs a commit's passive effects in a later task than the commit (it yields to paint first).
  // Bound in `useEffect`, a key in between found no listener on a list that had just appeared,
  // the previous rows' on rows that had just changed, and — on a list that had just gone — a
  // listener still running its `onActivate`. A layout effect binds and unbinds inside the commit,
  // before anything can see the rows it is for.
  useLayoutEffect(() => {
    document.addEventListener('keydown', onKeyDown);
    return () => document.removeEventListener('keydown', onKeyDown);
  }, [onKeyDown]);

  useEffect(() => {
    // jsdom (used by the test suite) does not implement scrollIntoView, so
    // guard the call itself rather than just the element.
    rowRefs.current[selectedIndex]?.scrollIntoView?.({ block: 'nearest' });
  }, [selectedIndex]);

  // Positions among options only: a header is not one of the choices being counted.
  let options = 0;
  const position = items.map((item) => (isHeader?.(item) ? 0 : ++options));

  return (
    <div ref={ref} className="dibs-list" role="listbox" aria-label={ariaLabel} tabIndex={-1}>
      {items.map((item, i) => {
        if (isHeader?.(item)) {
          return (
            <div
              key={getKey(item, i)}
              ref={(el) => { rowRefs.current[i] = el; }}
              className="dibs-row-header"
              role="presentation"
            >
              {renderItem(item, i, false)}
            </div>
          );
        }
        const selected = i === selectedIndex;
        return (
          <div
            key={getKey(item, i)}
            ref={(el) => { rowRefs.current[i] = el; }}
            className="dibs-row"
            role="option"
            aria-selected={selected}
            // "option 3 of 12", not "option". This component was the fourth of
            // four list components and the only one announcing no position, so a
            // VoiceOver user in the ⌘K verb panel heard no count at all — and it
            // was the one component no test read, which is how it survived.
            // Counted here rather than taken as a prop: this list is never half of a
            // larger navigable sequence, which is the one thing `VirtualList`'s
            // `posinsetOffset` exists for. Headers are not counted (`isHeader`).
            aria-posinset={position[i]}
            aria-setsize={options}
            onMouseMove={() => { if (!selected) onSelectionChange(i); }}
            // `click.timeStamp` is when the click was dispatched, not when the physical press
            // began. Keep pointerdown so a queued double-click cannot answer a warning that was
            // drawn after the user had already started the second click.
            onPointerDown={(event) => pointerDown.current.set(i, destructiveActivation(event.nativeEvent, 'pointer'))}
            onPointerLeave={() => pointerDown.current.delete(i)}
            onPointerCancel={() => pointerDown.current.delete(i)}
            onClick={(event) => {
              const activation =
                pointerDown.current.get(i) ??
                (event.detail === 0 ? destructiveActivation(event.nativeEvent, 'assistive') : undefined);
              pointerDown.current.delete(i);
              onActivate?.(i, activation);
            }}
          >
            {renderItem(item, i, selected)}
          </div>
        );
      })}
    </div>
  );
}
