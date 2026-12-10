/**
 * The single list: clips, notes and applications in one sequence, grouped by type.
 *
 * What ⌘1 shows, and what the window is *for* now. See `rows.ts` for why it groups rather
 * than blending, and `modes.ts` for why there are four scopes over one surface rather than
 * four tabs beside each other.
 *
 * ## Windowed only when it is long
 *
 * `VirtualList` exists because the history is up to a million rows. All's own list is capped —
 * eight clips, five notes, five applications with a query; pinned plus a screenful without
 * one — and there windowing would buy nothing and cost the thing that matters here, which is
 * **sticky section headers positioned by normal flow**. A windowed list has to compute
 * header offsets itself, and that arithmetic is exactly where an off-by-one shows up as a
 * header floating over the wrong group.
 *
 * But two scopes drawn here are not capped: a board holds up to 1,000 clips and `;` up to 1,000
 * snippets, and every one of them was a mounted row, every ↓ re-rendering them all (bug hunt 040
 * #7). So past [`WINDOW_FROM`] rows a list draws the rows near what is on screen and near the
 * cursor, and stands an empty block of the same height in for each run of the rest — **in normal
 * flow, inside its group**, so the headers stay sticky by the browser's own arithmetic and the
 * scroll height is the list's. Every row is one `rowHeight` tall except the answer row, which is
 * never stood in for. Under [`WINDOW_FROM`] nothing changes: every row is drawn.
 *
 * ## One `listbox`, several groups
 *
 * `role="listbox"` on the whole thing with `role="group"` per section, rather than a listbox
 * per section. That is what tells a screen reader the truth: there is one selection and ↓
 * crosses the boundaries, which is the claim the flat index makes. Several listboxes would
 * announce several independent selections, only one of which exists.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { Clip } from '@dibs/api';
import type { ConversationSummary } from '../ask/types';
import type { CommandEntry } from './launcherIpc';
import { AnswerRowBody, answerRowHeight } from './AnswerRow';
import { AppRowBody } from './AppList';
import { AskRowBody } from './AskRow';
import { FileRowBody, DibsRowBody, PrefixHelpRowBody, ScopeEmptyRowBody, ScopeRowBody } from './FieldRows';
import { AgendaRowBody } from './agenda/AgendaViews';
import { ShortcutRowBody } from './shortcuts/ShortcutViews';
import { BoardRowBody } from './boards/BoardViews';
import { SnippetRowBody } from './snippets/SnippetViews';
import { SettingsPaneRowBody } from './settingsPanes/SettingsPaneRowBody';
import { NoteRowBody } from './NoteList';
import { rowTypeLabel, type Row, type Section } from './rows';
import { SelectionRowBody } from './SelectionRow';
import { VaultRowBody } from './VaultRow';

export interface UnifiedListProps {
  readonly sections: readonly Section[];
  /** Index into the *flat* sequence, so one number spans every section. */
  readonly selectedIndex: number;
  readonly rowHeight: number;
  readonly onSelect: (index: number) => void;
  readonly onActivate: (index: number) => void;
  /** Pointer moved over a row — `useHoverPreview`'s input. */
  readonly onHover?: (row: Row, x: number, y: number) => void;
  readonly onHoverEnd?: () => void;
  /** Draw a clip row. Owned by the surface, which holds the highlight settings. */
  readonly renderClip: (clip: Clip, row: Row) => React.ReactNode;
  /** Something after a section's header — the vault's conflicts badge. */
  readonly headerExtra?: (section: Section) => React.ReactNode;
  /** The listbox's name, when the list is not the whole window's (Notes mode). */
  readonly label?: string;
}

/** A list this long or longer is windowed (see the header); a shorter one draws every row. */
export const WINDOW_FROM = 150;
/** Rows drawn beyond the visible ones on each side, and around the cursor. */
const OVERSCAN = 12;
/** The viewport assumed before it can be measured (jsdom measures nothing): a tall panel's worth. */
const FALLBACK_VIEWPORT = 900;

/** The flat indices drawn for what is on screen, overscan included: `first` to `last`. */
export interface DrawnRange {
  readonly first: number;
  readonly last: number;
}

/**
 * The rows a viewport `height` tall, scrolled `top` down, draws: the rows its top and bottom pixels
 * are in, and [`OVERSCAN`] on each side. Rows, not pixels — so a scroll that moves neither edge
 * into another row gives the same range, and the list is not drawn again (re-check of #7).
 */
export function drawnRange(top: number, height: number, rowHeight: number): DrawnRange {
  if (rowHeight <= 0) return { first: 0, last: Number.MAX_SAFE_INTEGER };
  const first = Math.max(0, Math.floor(top / rowHeight) - OVERSCAN);
  const last = Math.floor((top + Math.max(1, height) - 1) / rowHeight) + OVERSCAN;
  return { first, last };
}

/**
 * Which flat indices a windowed list draws: those in the scrolled-to range, and those around the
 * cursor — so the row ↓ lands on is always mounted, to be scrolled to. Pure, for the test.
 */
export function drawnRows(total: number, range: DrawnRange, selected: number): (index: number) => boolean {
  if (total < WINDOW_FROM) return () => true;
  return (index) => (index >= range.first && index <= range.last) || Math.abs(index - selected) <= OVERSCAN;
}

export function UnifiedList({
  sections,
  selectedIndex,
  rowHeight,
  onSelect,
  onActivate,
  onHover,
  onHoverEnd,
  renderClip,
  headerExtra,
  label,
}: UnifiedListProps) {
  // The flat index, advanced as the sections are drawn. This is the only place the
  // section-relative and sequence-wide views of the list meet, which is why it is one
  // counter here rather than an offset computed per section — an offset is a second
  // expression of the same fact, and the two can disagree.
  let flatIndex = -1;
  const total = sections.reduce((n, section) => n + section.rows.length, 0);

  /**
   * What is on screen, for a windowed list — as the rows it draws, not the pixels: a scroll is
   * many events a second, and one that leaves the range as it was renders nothing.
   */
  const listRef = useRef<HTMLDivElement>(null);
  const [range, setRange] = useState(() => drawnRange(0, FALLBACK_VIEWPORT, rowHeight));
  const measure = useCallback(() => {
    const el = listRef.current;
    if (el === null) return;
    const height = el.clientHeight > 0 ? el.clientHeight : FALLBACK_VIEWPORT;
    const next = drawnRange(el.scrollTop, height, rowHeight);
    setRange((was) => (was.first === next.first && was.last === next.last ? was : next));
  }, [rowHeight]);
  const windowed = total >= WINDOW_FROM;
  useLayoutEffect(() => {
    if (windowed) measure();
  }, [measure, windowed, total]);
  // And whenever the listbox changes size — the panel resized, a card above the list closed — or
  // what a taller list shows would stay blank stand-ins until the next scroll (`VirtualList`'s
  // rule). jsdom has no `ResizeObserver`.
  useEffect(() => {
    const el = listRef.current;
    if (!windowed || el === null || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => measure());
    observer.observe(el);
    return () => observer.disconnect();
  }, [measure, windowed]);
  const drawn = drawnRows(total, range, selectedIndex);

  /**
   * The row elements, by flat index, so the selection can be scrolled to.
   *
   * Reported: "if i press up or down to move to the next or last item in the list, then when
   * i get to the bottom/or_top, then the list should scroll with it, otherwise i can't see the
   * next items." This list had **no** scroll-following at all — the cursor walked off the
   * visible area and kept going, so ↵ acted on a row the user could not see. `ui/List` and
   * `VirtualList` both do this already; the mixed list was the one that never got it, which is
   * why it only showed up in All.
   */
  const rowRefs = useRef<(HTMLDivElement | null)[]>([]);


  useEffect(() => {
    // `block: 'nearest'` scrolls the least that works: it does nothing while the row is
    // already visible, and moves by exactly one row at an edge. Centring instead would jump
    // the whole list on every arrow press, which reads as the list fighting the user.
    //
    // Optional-called, not just optional-chained on the element: jsdom does not implement
    // `scrollIntoView` at all, so `el.scrollIntoView(…)` throws there. Same guard as
    // `ui/List`.
    rowRefs.current[selectedIndex]?.scrollIntoView?.({ block: 'nearest' });
  }, [selectedIndex]);

  return (
    <div
      ref={listRef}
      className="dibs-hub-unified"
      role="listbox"
      aria-label={label ?? 'Everything Dibs has kept'}
      onMouseLeave={onHoverEnd}
      // A scroll moves the rows under the pointer (see `VirtualList`) — and, windowed, which rows
      // are drawn.
      onScroll={() => {
        onHoverEnd?.();
        if (windowed) measure();
      }}
    >
      {sections.map((section) => (
        <div key={section.id} className="dibs-hub-group" role="group" aria-label={section.title || undefined}>
          {section.title !== '' && (
            <div className="dibs-hub-groupheader">
              {section.title}
              {headerExtra?.(section)}
            </div>
          )}

          {standIns(section.rows, (row) => {
            flatIndex += 1;
            const index = flatIndex;
            // A row that is not drawn is stood in for, with its neighbours, by one block of their
            // height (`standIns`). The answer row is two lines tall, and is always drawn.
            if (row.type !== 'calc' && !drawn(index)) return null;
            const selected = index === selectedIndex;
            return (
              <div
                key={`${row.type}:${row.id}`}
                ref={(el) => {
                  rowRefs.current[index] = el;
                }}
                className="dibs-row dibs-hub-row"
                role="option"
                aria-selected={selected}
                aria-posinset={index + 1}
                aria-setsize={total}
                data-type={row.type}
                // The answer row is two lines (`AnswerRow.tsx`); every other row is one.
                style={{ height: `${row.type === 'calc' ? answerRowHeight(rowHeight) : rowHeight}px` }}
                // `onMouseMove`, not `onMouseEnter`: a list that reorders under a stationary
                // pointer would otherwise never fire, and the preview would keep describing
                // a row that has moved away. Same rule as `VirtualList`.
                onMouseMove={(event) => onHover?.(row, event.clientX, event.clientY)}
                // **One activation per double-click**, on every row. A double-click is two clicks
                // and a `dblclick`, and each used to activate: a shortcut ran three times, a
                // reminder could be added twice — and a card opening above the list moves the rows,
                // so the second click landed on whatever slid under the pointer, a clip, pasted
                // (bug hunt 030, mini #3; the Ask row had the rule alone). So only a click that is
                // the first of its run (`detail` 1) selects or activates; the rest of the run is
                // ignored wherever it lands, and `dblclick` does nothing.
                onMouseDown={(event) => {
                  if (event.detail > 1) return;
                  onSelect(index);
                }}
                // Single click activates, matching every other list in the app — this is a
                // launcher, and requiring a double click to open the thing you searched for
                // would be a second gesture for no information.
                onClick={(event) => {
                  if (event.detail > 1) return;
                  onSelect(index);
                  onActivate(index);
                }}
              >
                <RowBody row={row} renderClip={renderClip} />
              </div>
            );
          }, rowHeight)}
        </div>
      ))}
    </div>
  );
}

/**
 * A section's rows, drawn by `draw` — and each run of rows it drew as `null` stood in for by one
 * empty block of the run's height, in normal flow, so the scroll height and the sticky header
 * stay what they are with every row drawn.
 */
function standIns(rows: readonly Row[], draw: (row: Row) => React.ReactNode, rowHeight: number): React.ReactNode[] {
  const out: React.ReactNode[] = [];
  let run = 0;
  let runStart = 0;
  const flush = (at: number) => {
    if (run === 0) return;
    out.push(<div key={`standin:${runStart}`} className="dibs-hub-standin" aria-hidden style={{ height: `${run * rowHeight}px` }} />);
    run = 0;
    runStart = at;
  };
  rows.forEach((row, i) => {
    const node = draw(row);
    if (node === null) {
      if (run === 0) runStart = i;
      run += 1;
      return;
    }
    flush(i);
    out.push(node);
  });
  flush(rows.length);
  return out;
}

/**
 * One row's contents, by type.
 *
 * The clip case delegates upward because a clip row needs the highlight styles, the
 * numeric hint, the pin control and the stack badge — all of which live in the surface. The
 * other two are simple enough to share the row bodies their dedicated lists already use, so
 * a note looks identical whether it is here or in the Notes scope.
 */
function RowBody({
  row,
  renderClip,
}: {
  readonly row: Row;
  readonly renderClip: (clip: Clip, row: Row) => React.ReactNode;
}) {
  switch (row.type) {
    case 'clip':
      return <>{renderClip(row.ranked.clip, row)}</>;
    case 'note':
      return <NoteRowBody note={row.note} />;
    case 'app':
      return <AppRowBody app={row.app} />;
    case 'chat':
      return <ChatRowBody chat={row.chat} />;
    case 'calc':
      return <AnswerRowBody answer={row.calc} />;
    case 'command':
      return <CommandRowBody command={row.command} />;
    case 'ask':
      return <AskRowBody ask={row.ask} />;
    case 'vault':
      return <VaultRowBody hit={row.hit} />;
    case 'file':
      return <FileRowBody file={row.file} />;
    case 'dibs':
      return <DibsRowBody command={row.dibs} />;
    case 'prefixHelp':
      return <PrefixHelpRowBody help={row.help} />;
    case 'scope':
      return <ScopeRowBody scope={row.scope} />;
    case 'scopeEmpty':
      return <ScopeEmptyRowBody empty={row.empty} />;
    case 'selection':
      return <SelectionRowBody selection={row.selection} />;
    case 'shortcut':
      return <ShortcutRowBody shortcut={row.shortcut} />;
    case 'agenda':
      return <AgendaRowBody agenda={row.agenda} />;
    case 'board':
      return <BoardRowBody board={row.board} />;
    case 'snippet':
      return <SnippetRowBody snippet={row.snippet} />;
    case 'settingsPane':
      return <SettingsPaneRowBody pane={row.pane} />;
  }
}

/**
 * A machine or window command.
 *
 * The verb's own `icon` in the leading slot and its title as the body — the same shape an
 * application row has, deliberately, because they are the same kind of thing to a user: a
 * named thing you run. Nothing trailing; a command has no second fact worth a column.
 */
function CommandRowBody({ command }: { readonly command: CommandEntry }) {
  return (
    <div className="dibs-hub-commandrow">
      <span className="dibs-row-kind" aria-hidden>
        {command.icon ?? '⚙'}
      </span>
      <span className="dibs-hub-commandtitle">{command.title}</span>
    </div>
  );
}

/**
 * A conversation row.
 *
 * The **title** leads, and the model and message count trail as one muted line — the same
 * two-line shape a note row uses, so the list reads as one list rather than four row
 * designs. The archive at ⌘Y shows the timestamp; here the query is the reason the row
 * appeared, so what matters is recognising the thread.
 *
 * `title || preview` because a conversation is titled from its first exchange and a
 * thread interrupted before the first reply has none — an empty row would be
 * indistinguishable from a broken one.
 */
function ChatRowBody({ chat }: { readonly chat: ConversationSummary }) {
  return (
    <div className="dibs-hub-chatrow">
      <span className="dibs-row-kind" aria-hidden>
        <svg viewBox="0 0 16 16">
          <path
            d="M2.5 3.5h11v7h-6l-3 2.5v-2.5h-2z"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.4"
            strokeLinejoin="round"
          />
        </svg>
      </span>
      <span className="dibs-hub-chattitle">{chat.title || chat.preview || 'Untitled conversation'}</span>
      <span className="dibs-hub-chatmeta">
        {chat.model} · {chat.messageCount} message{chat.messageCount === 1 ? '' : 's'}
      </span>
    </div>
  );
}

/**
 * What the footer says about a mixed list.
 *
 * Counted by type rather than as one number, because "18 items" over a list that is eight
 * clips, five notes and five applications tells the user less than they can already see. The
 * useful fact is *what kinds matched* — that is the answer to "is my note in here".
 */
export function describeSections(sections: readonly Section[]): string {
  const counts = new Map<Row['type'], number>();
  for (const section of sections) {
    for (const row of section.rows) {
      // The Selection row is no match: counted, a first run's empty history read as blank.
      if (row.type === 'selection') continue;
      counts.set(row.type, (counts.get(row.type) ?? 0) + 1);
    }
  }
  if (counts.size === 0) return 'Nothing yet';

  // `calc` is absent on purpose: "1 answer" alongside "8 clips · 5 notes" would count a
  // computed row as if it were a match, and the answer is already the first thing on screen.
  const order: Row['type'][] = ['clip', 'note', 'vault', 'app', 'command', 'chat'];
  return order
    .filter((type) => (counts.get(type) ?? 0) > 0)
    .map((type) => {
      const n = counts.get(type) ?? 0;
      const label = rowTypeLabel(type).toLowerCase();
      return `${n} ${label}${n === 1 ? '' : 's'}`;
    })
    .join(' · ');
}
