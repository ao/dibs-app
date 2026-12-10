import { DestructiveConfirmButton } from '../../ui/DestructiveConfirmation';
import { PanelSheet } from './PanelSheet';

export interface HiddenClipDeleteConfirmProps {
  readonly onConfirm: () => void | Promise<unknown>;
  readonly onCancel: () => void;
}

/** The question before deleting a hidden clip, which bypasses the undo window. */
export function HiddenClipDeleteConfirm({ onConfirm, onCancel }: HiddenClipDeleteConfirmProps) {
  return (
    <PanelSheet title="Delete hidden clip?" onDismiss={onCancel}>
      <p className="dibs-hub-sheet-body">
        This hidden clip is erased immediately. This cannot be undone.
      </p>
      <div className="dibs-hub-sheet-buttons">
        <DestructiveConfirmButton
          type="button"
          className="dibs-hub-sheet-btn"
          data-danger
          onConfirm={onConfirm}
        >
          Delete hidden clip for good
        </DestructiveConfirmButton>
        <button
          type="button"
          className="dibs-hub-sheet-btn"
          data-primary
          data-default
          onClick={onCancel}
        >
          Cancel
        </button>
      </div>
    </PanelSheet>
  );
}
