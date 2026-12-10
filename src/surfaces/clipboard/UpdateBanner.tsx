/**
 * "Dibs 0.2.0 is available — Restart to update."
 *
 * Non-modal and in the user's hands: it sits in the hub's banner stack, under the ones that
 * describe something already broken, and it never moves focus or blocks a keystroke. "Later"
 * hides it for this version until the next launch.
 *
 * What it will **not** do is appear for a failed automatic check. Today every check fails —
 * the releases repository does not exist yet, so the server answers 404 — and a banner for
 * that would greet every tester on every launch with an error they cannot fix. That is the
 * error storm this feature was asked not to produce; `bannerFor` returns `null` for it, and
 * the failure is one line in About instead.
 *
 * Self-contained (it owns its hook) so `ClipboardSurface.tsx`, which several streams edit at
 * once, gains one import and one element and nothing else.
 */
import { ACTION_LABEL, bannerFor, type BannerAction } from './updateCopy';
import { useUpdateStatus } from './useUpdateStatus';

export function UpdateBanner() {
  const { status, install, dismiss } = useUpdateStatus();
  if (status === null) return null;
  const banner = bannerFor(status);
  if (banner === null) return null;

  const run: Record<BannerAction, () => void> = { install, retry: install, later: dismiss };

  return (
    // `status`, not `alert`, even for a failed install: the user is looking at the banner
    // they just clicked, so a screen reader announcing it politely is enough.
    <div className="dibs-hub-banner" role="status" data-tone={banner.tone} aria-label="Update">
      <span className="dibs-hub-banner-mark" aria-hidden>
        {banner.tone === 'error' ? '!' : '↑'}
      </span>
      <span>
        {banner.text}
        {banner.actions.map((action) => (
          // A literal space before each, as `DatabaseRecoveryBanner` does: JSX drops the
          // newline between an expression and the next element, and `available.Restart`
          // with no gap is the defect class AboutPanel's tests were written against.
          <span key={action}>
            {' '}
            {/* Disabled, not hidden, while a check runs — the text says why — so the button
                neither does nothing when pressed nor jumps away (`BannerModel.disabled`). */}
            <button
              type="button"
              className="dibs-hub-banner-action"
              onClick={run[action]}
              disabled={banner.disabled.includes(action)}
            >
              {ACTION_LABEL[action]}
            </button>
          </span>
        ))}
      </span>
    </div>
  );
}
