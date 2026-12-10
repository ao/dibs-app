/**
 * The Selection row's body: what was selected in the frontmost app, as one line, and how much of
 * it would be sent. The section above it names the app ("Selected in Safari", `selection.ts`), so
 * the row itself is only the text — and the count, because the count is what tells a user that a
 * paragraph is not the 30-page document they also had open.
 *
 * Nothing on it is sent by drawing it: ↵ attaches it to a question as a chip, and ⌘↵ asks or
 * attaches (`useFieldAsk`). Both are said in the footer's hints while it is the live row.
 */
import type { AskSelection } from '../ask/types';
import { selectionCount, selectionPreview } from './selection';
import './fieldAsk.css';

export function SelectionRowBody({ selection }: { readonly selection: AskSelection }) {
  return (
    <div className="dibs-hub-selectionrow">
      <span className="dibs-hub-selectionglyph dibs-row-kind" aria-hidden>
        ❝
      </span>
      <span className="dibs-hub-selectiontext" dir="auto">
        {selectionPreview(selection)}
      </span>
      <span className="dibs-hub-selectioncount">{selectionCount(selection)}</span>
    </div>
  );
}
