/**
 * "Erase ;pw?" — asked before a hidden snippet is deleted (bug hunt 040 #3).
 *
 * A hidden snippet is erased at once and is not kept for ⌘Z (`store::snippets::delete`, design
 * §4.3), so ⌥⌫ on one is a delete with no way back: it asks first, says so, and opens on Cancel, so
 * a second ⌥⌫ or a stray ↵ erases nothing. An ordinary snippet is deleted at once, as before — ⌘Z
 * brings it back.
 */
import { DestructiveConfirmButton } from '../../../ui/DestructiveConfirmation';
import { PanelSheet } from '../PanelSheet';
import './snippets.css';

export interface EraseSnippetProps {
  readonly name: string;
  readonly onErase: () => void | Promise<unknown>;
  readonly onDismiss: () => void;
}

export function EraseSnippet({ name, onErase, onDismiss }: EraseSnippetProps) {
  return (
    <PanelSheet title={`Erase ;${name}?`} onDismiss={onDismiss}>
      <p className="dibs-hub-snippetsheet-hidden">
        <bdi>;{name}</bdi> is hidden, so it is erased at once — ⌘Z cannot bring it back.
      </p>
      <div className="dibs-hub-sheet-buttons">
        <button type="button" className="dibs-hub-sheet-btn" data-default onClick={onDismiss}>
          Cancel
        </button>
        <DestructiveConfirmButton type="button" className="dibs-hub-sheet-btn" data-danger onConfirm={onErase}>
          Erase
        </DestructiveConfirmButton>
      </div>
    </PanelSheet>
  );
}
