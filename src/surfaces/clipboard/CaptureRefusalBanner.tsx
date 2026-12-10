/**
 * "That copy was too large to record, and here is the number that would keep it."
 *
 * ## Why a banner
 *
 * TKT-057: a copy larger than `clipboard.maxTotalBytes` used to be stored and then deleted by
 * the eviction pass its own capture triggered — after that pass had deleted every other
 * unpinned clip trying to make room. The row appeared and vanished, nothing was said, and the
 * only remedy left was to set the budget to 0. `capture/limits.rs` now refuses such a copy
 * before anything is touched, and that is only an improvement if the user hears about it: a
 * copy that is simply absent from the history is indistinguishable from a capture that never
 * happened. There is no row to attach the news to, so it goes above the list.
 *
 * ## Shape
 *
 * `role="status"`, like `HotkeyConflictBanner`: nothing is broken and the panel is fully usable.
 * It names the copy by **size, app and time** rather than "your last copy", because it is read
 * minutes later, after other copies may have landed. It carries the **number** that would have
 * kept it, and a route to the field. And it can be dismissed, because unlike a taken hotkey this
 * is an event, not a state: once read, it has nothing more to say.
 */
import type { CaptureRefusal } from '@dibs/api';
import { refusalText } from './sizeLimits';

export interface CaptureRefusalBannerProps {
  readonly refusal: CaptureRefusal | null;
  /** Open Settings at Storage, where both limits live. */
  readonly onFix: () => void;
  readonly onDismiss: (refusal: CaptureRefusal) => void;
}

export function CaptureRefusalBanner({ refusal, onFix, onDismiss }: CaptureRefusalBannerProps) {
  if (refusal === null) return null;
  const { title, reasons, remedy } = refusalText(refusal);

  return (
    <div className="dibs-hub-banner" role="status">
      <span className="dibs-hub-banner-mark" aria-hidden>
        !
      </span>
      <span>
        <strong>{title}</strong> {reasons.join(' ')} {remedy}{' '}
        <button type="button" className="dibs-hub-banner-action" onClick={onFix}>
          Storage settings
        </button>{' '}
        <button type="button" className="dibs-hub-banner-action" onClick={() => onDismiss(refusal)}>
          Dismiss
        </button>
      </span>
    </div>
  );
}
