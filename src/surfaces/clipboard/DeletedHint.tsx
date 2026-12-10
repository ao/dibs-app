/**
 * "⌘Z put back 3 deleted" — the footer's reminder that the delete window holds something
 * (`DIBS-M55` criterion 11). Not drawn when it holds nothing: a hint for a chord that would
 * only answer "nothing to put back" is the hint §1.1 says not to draw.
 *
 * Never `data-optional`: the narrow panel drops optional hints, and this is the one route to the
 * window once the delete's toast has gone.
 */
import { deletedHint } from './undoDelete';

export function DeletedHint({ count }: { readonly count: number }) {
  if (count <= 0) return null;
  return (
    <span className="dibs-hub-hint" data-undo>
      <kbd>⌘Z</kbd> {deletedHint(count)}
    </span>
  );
}
