/**
 * The confirmation in front of `answers.live`.
 *
 * Live answers ship off: nothing leaves the Mac without the user's say. The offer row (`100 USD
 * to AED` with them off) used to turn them on with a plain ↵ — the key that pastes a clip — so a
 * press meant for something else could start two hosts being contacted (the re-check,
 * 2026-10-27). Now ↵ on the offer opens this, inline above the list, and only an explicit yes —
 * the "Turn on" button, or ⌘↵ — turns them on; ⎋ or "Not now" leaves them off. A plain ↵ while
 * it is open does nothing.
 *
 * What is fetched is said in Rust's words (`answers::WHAT_LIVE_ANSWERS_FETCH`), carried here as
 * the offer's subtitle, so there is one copy of the sentence.
 */
import { formatAccelerator } from './accelerator';

export interface LiveAnswersConfirmProps {
  /** What turning them on fetches, from both hosts. */
  readonly disclosure: string;
  readonly onTurnOn: () => void;
  readonly onDismiss: () => void;
}

/** The chord that says yes here. Not plain ↵, which is what this exists to keep from consenting. */
export const CONFIRM_LIVE_CHORD = 'CmdOrCtrl+Enter';

export function LiveAnswersConfirm({ disclosure, onTurnOn, onDismiss }: LiveAnswersConfirmProps) {
  return (
    <div className="dibs-hub-liveconfirm" role="group" aria-label="Turn on live answers?">
      <p className="dibs-hub-liveconfirm-title">Turn on live answers?</p>
      <p className="dibs-hub-liveconfirm-text">{disclosure}</p>
      <div className="dibs-hub-liveconfirm-buttons">
        <button type="button" className="dibs-hub-sheet-btn" data-default onClick={onTurnOn}>
          Turn on
        </button>
        <button type="button" className="dibs-hub-sheet-btn" onClick={onDismiss}>
          Not now
        </button>
        <span className="dibs-hub-hint">
          <kbd>{formatAccelerator(CONFIRM_LIVE_CHORD)}</kbd> turn on · <kbd>⎋</kbd> not now
        </span>
      </div>
    </div>
  );
}
