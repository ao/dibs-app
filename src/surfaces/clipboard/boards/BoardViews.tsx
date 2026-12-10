/**
 * How a board row looks: a command row's shape (`UnifiedList`'s `CommandRowBody`) — a glyph, the
 * name — with its count and its first clip's line trailing. Its first line is a clip's
 * `previewText`, which for a hidden clip is its name (`store::boards`, census row C3).
 */
import type { BoardRowData } from './sections';
import './boards.css';

/** The glyph board rows and the chip wear. */
export const BOARD_GLYPH = '▦';

export function BoardRowBody({ board }: { readonly board: BoardRowData }) {
  switch (board.kind) {
    case 'board': {
      const b = board.board;
      return (
        <div className="dibs-hub-commandrow dibs-hub-boardrow" data-kind="board">
          <span className="dibs-row-kind" aria-hidden>
            {BOARD_GLYPH}
          </span>
          <span className="dibs-hub-commandtitle">
            <bdi>{b.name}</bdi>
          </span>
          <span className="dibs-hub-boardcount">
            {b.clipCount} clip{b.clipCount === 1 ? '' : 's'}
          </span>
          {b.firstPreview !== null && (
            <span className="dibs-hub-boardpreview">
              <bdi>{b.firstPreview}</bdi>
            </span>
          )}
        </div>
      );
    }
    case 'new':
      return (
        <div className="dibs-hub-commandrow dibs-hub-boardrow" data-kind="new">
          <span className="dibs-row-kind" aria-hidden>
            +
          </span>
          <span className="dibs-hub-commandtitle">
            {board.name === '' ? (
              'New board…'
            ) : (
              <>
                New board{' '}
                <q>
                  <bdi>{board.name}</bdi>
                </q>
              </>
            )}
          </span>
        </div>
      );
    case 'empty':
      return (
        <div className="dibs-hub-commandrow dibs-hub-boardrow" data-kind="empty">
          <span className="dibs-row-kind" aria-hidden>
            {BOARD_GLYPH}
          </span>
          <span className="dibs-hub-commandtitle">
            <bdi>{board.board.name}</bdi> is empty — → or ⌘K on any clip, then “Add to board…”
          </span>
        </div>
      );
    case 'none':
      return (
        <div className="dibs-hub-commandrow dibs-hub-boardrow" data-kind="none">
          <span className="dibs-row-kind" aria-hidden>
            {BOARD_GLYPH}
          </span>
          <span className="dibs-hub-commandtitle">
            {board.error !== undefined ? (
              <>Incomplete regular expression — {board.error}</>
            ) : (
              <>
                Nothing on <bdi>{board.board.name}</bdi> for{' '}
                <q>
                  <bdi>{board.text}</bdi>
                </q>
              </>
            )}
          </span>
        </div>
      );
  }
}
