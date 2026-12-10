import { useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import { List } from '../../ui';

export interface PickerOverlayProps<T> {
  label: string;
  placeholder: string;
  query: string;
  onQueryChange: (query: string) => void;
  items: T[];
  getKey: (item: T, index: number) => string;
  renderItem: (item: T, index: number, selected: boolean) => ReactNode;
  onActivate: (item: T) => void;
  emptyMessage: ReactNode;
  footer: ReactNode;
  /**
   * Rendered between the filter field and the list.
   *
   * For things that are *about* the list rather than in it — ⌘M uses it to say
   * why a provider offers no models, which is a row that cannot exist because the
   * provider has nothing to list.
   */
  header?: ReactNode;
  /** Rows that label a group rather than being a choice — see `List`'s `isHeader`. */
  isHeader?: (item: T) => boolean;
  /**
   * A key pressed in the filter field, with the row selected as it was pressed — before `List`
   * hears it on the document. ⌘Y's delete chord is read here: on the field rather than on the
   * document, so it acts only while this sheet has the keyboard, with this render's rows.
   */
  onKeyDown?: (event: KeyboardEvent<HTMLInputElement>, selected: T | undefined) => void;
  /** The user moved the selection — an arrow, or the pointer. Not called when the list moves it. */
  onSelectionChange?: (selected: T | undefined) => void;
}

/**
 * The option to select in `items`, near `wanted`: `wanted` itself when it is an option, else
 * the next option after it, else the last one before it.
 *
 * Selection must never rest on a header: ↵ on one would do nothing, and in ⌘M the first row
 * is always a header, so a list that opened at index 0 would answer "type three letters, ↵"
 * with silence.
 */
export function settleSelection<T>(items: T[], wanted: number, isHeader?: (item: T) => boolean): number {
  const option = (i: number) => {
    const item = items[i];
    return item !== undefined && !(isHeader?.(item) ?? false);
  };
  const from = Math.max(0, Math.min(wanted, items.length - 1));
  for (let i = from; i < items.length; i += 1) if (option(i)) return i;
  for (let i = from - 1; i >= 0; i -= 1) if (option(i)) return i;
  return 0;
}

/**
 * The chrome shared by ⌘M (models) and ⌘Y (conversations): a filter field, a
 * keyboard-driven list, and a footer.
 *
 * A modal sheet inside the same window rather than a second window, because the
 * point of ⌘M is "without leaving the window" (spec §8.2) — and because a panel
 * spawning a second floating panel on macOS gets its own focus and z-order
 * problems, which is exactly what M0 spent its time proving out once already.
 *
 * `List` (the design-system primitive) owns arrows and ↵ via a document-level
 * listener, so the filter field can hold focus and still drive the selection.
 * That is also why the caller must stop handling ↵ while an overlay is open.
 */
export function PickerOverlay<T>({
  label,
  placeholder,
  query,
  onQueryChange,
  items,
  getKey,
  renderItem,
  onActivate,
  emptyMessage,
  footer,
  header,
  isHeader,
  onKeyDown,
  onSelectionChange,
}: PickerOverlayProps<T>) {
  const [selected, setSelected] = useState(() => settleSelection(items, 0, isHeader));
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  // A new filter starts from the top: the first option it matched.
  useEffect(() => {
    setSelected(settleSelection(items, 0, isHeader));
    // Keyed on the query alone — `items` changes with it, and a list that refreshed under
    // the cursor without the query changing keeps its place (below).
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [query]);

  // Filtering or a refresh changes the list under the cursor; keeping an index that now
  // points somewhere else — past the end, or at a header — is how you activate the wrong row.
  useEffect(() => {
    setSelected((current) => settleSelection(items, current, isHeader));
  }, [items, isHeader]);

  return (
    <div className="ask-overlay" role="dialog" aria-modal="true" aria-label={label}>
      <div className="ask-overlay-panel">
        <input
          ref={inputRef}
          className="dibs-search"
          value={query}
          onChange={(e) => onQueryChange(e.target.value)}
          onKeyDown={onKeyDown ? (e) => onKeyDown(e, items[selected]) : undefined}
          placeholder={placeholder}
          aria-label={placeholder}
          spellCheck={false}
        />
        {header}
        {items.length === 0 ? (
          <div className="dibs-empty">{emptyMessage}</div>
        ) : (
          <List
            items={items}
            selectedIndex={selected}
            onSelectionChange={(index) => {
              setSelected(index);
              onSelectionChange?.(items[index]);
            }}
            onActivate={(i) => {
              const item = items[i];
              if (item !== undefined) onActivate(item);
            }}
            getKey={getKey}
            renderItem={renderItem}
            ariaLabel={label}
            isHeader={isHeader}
          />
        )}
        <div className="dibs-footer ask-overlay-footer">{footer}</div>
      </div>
    </div>
  );
}
