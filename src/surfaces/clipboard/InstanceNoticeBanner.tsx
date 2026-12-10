/**
 * "This is not the build you asked for — and here is why."
 *
 * Two facts from `src-tauri/src/instance.rs`, both about which copy of Dibs is running:
 *
 * - **A handover that failed.** This build handed over to another — a newer build, the older
 *   copy *Switch anyway* chose, or an update — which never reported that it was capturing, so
 *   the waiter started this one again. Without this the user sees the old
 *   build come back with no idea that the new one is broken — and the log, which says why, is
 *   named here because it is the only place that does.
 * - **An older copy kept out.** Spotlight indexes every worktree bundle and the DMG on the
 *   Desktop, so opening an older copy of Dibs by mistake is easy, and an older build runs blind
 *   against a newer database. This build kept running; *Switch anyway* hands over if the older
 *   copy really was the intent.
 *
 * `role="alert"` for the failed handover — something the user asked for did not happen — and
 * `status` for the older copy, which describes a choice made on their behalf that they can
 * undo with one button.
 */
import type { InstanceNotice } from '@dibs/api';

export interface InstanceNoticeBannerProps {
  readonly notice: InstanceNotice | null;
  readonly onDismiss: () => void;
  /** The older-copy banner's *Switch anyway*. */
  readonly onSwitch: () => void;
  readonly onRevealLog: () => void;
}

export function InstanceNoticeBanner({ notice, onDismiss, onSwitch, onRevealLog }: InstanceNoticeBannerProps) {
  if (notice === null) return null;

  const dismiss = (
    <button type="button" className="dibs-hub-banner-action" onClick={onDismiss}>
      Dismiss
    </button>
  );

  if (notice.kind === 'handoverFailed') {
    return (
      <div className="dibs-hub-banner" role="alert">
        <span className="dibs-hub-banner-mark" aria-hidden>
          !
        </span>
        <span>
          {/* `{' '}` wherever an element ends a line: JSX strips the newline between an
              element and the text after it (see DegradedBanner). */}
          {/* "The other", not "the new": after *Switch anyway* the build that failed is the
              older copy, and after an update it is the update. */}
          {notice.previousVersion !== null ? (
            // An update that did not start: Applications now holds the update, and this is the
            // copy it moved aside — temporary, and not one that can update itself. The version
            // to reinstall is this one, by name: the latest release is the update that failed.
            <>
              <strong>The update did not start.</strong> Dibs at{' '}
              <code className="dibs-hub-banner-path">{notice.other}</code> never began capturing, so
              the previous version, running from a temporary copy, started again and is
              capturing. Reinstall Dibs {notice.previousVersion} — the install command in its
              README, with <code>DIBS_VERSION={notice.previousVersion}</code> — to put a working
              copy in Applications, or wait for a release that fixes the update.{' '}
            </>
          ) : (
            <>
              <strong>The other copy of Dibs did not start.</strong> The copy at{' '}
              <code className="dibs-hub-banner-path">{notice.other}</code> never began capturing, so
              this build started again and is capturing.{' '}
            </>
          )}
          {notice.logPath !== '' && (
            <>
              The log at <code className="dibs-hub-banner-path">{notice.logPath}</code> says why.{' '}
              <button type="button" className="dibs-hub-banner-action" onClick={onRevealLog}>
                Reveal log in Finder
              </button>{' '}
            </>
          )}
          {dismiss}
        </span>
      </div>
    );
  }

  return (
    <div className="dibs-hub-banner" role="status">
      <span className="dibs-hub-banner-mark" aria-hidden>
        !
      </span>
      <span>
        <strong>You opened an older copy of Dibs</strong> at{' '}
        <code className="dibs-hub-banner-path">{notice.other}</code>; this newer build kept running.{' '}
        <button type="button" className="dibs-hub-banner-action" onClick={onSwitch}>
          Switch anyway
        </button>{' '}
        {dismiss}
      </span>
    </div>
  );
}
