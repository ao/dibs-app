/**
 * The line under "Tap ⌘ twice to open Dibs": whether it is working right now, and if not,
 * why and what to do.
 *
 * The setting alone could not say, and the first person to turn it on found out the hard way:
 * it was on, the taps did nothing, and the only clue was a line in the log. The taps are watched
 * only once Accessibility is granted (`platform/macos/double_tap.rs` says why), and while any
 * app has secure keyboard entry on — a password field, a terminal's "Secure Keyboard Entry" —
 * macOS hides key presses from every observer. Each of those has its own sentence and its own
 * remedy, so Rust reports the facts and this picks the sentence (`commands::double_tap_status`).
 *
 * Polled, because two of the four facts change outside Dibs with no event to say so: the
 * grant is flipped in System Settings, and secure input follows whichever field has focus.
 */
import { useEffect, useState } from 'react';
import type { DoubleTapStatus as Status } from '@dibs/api';
import { invoke } from '../../ipc/client';
import { formatAccelerator } from './hotkey';

/** Often enough that granting Accessibility shows up while the user is still looking. */
const POLL_MS = 2000;

export interface DoubleTapStatusProps {
  /** The live settings map, for the chord the paused sentence names. */
  readonly values: Readonly<Record<string, unknown>>;
  readonly onShowPermissions: () => void;
}

/** The sentence for a status, or `null` when there is nothing to say (switched off). */
export function doubleTapSentence(
  status: Status,
  chord: string | null,
): { readonly text: string; readonly tone: 'ok' | 'waiting' | 'paused' } | null {
  if (!status.enabled) return null;
  if (!status.accessibility) {
    return {
      text: 'Waiting for Accessibility. Until Dibs has it, macOS hides the other keys, so a double-tap cannot be told from ⌘C then ⌘V.',
      tone: 'waiting',
    };
  }
  if (!status.watching) {
    return { text: 'Starting — this takes a few seconds after Accessibility is granted.', tone: 'waiting' };
  }
  if (status.keyboardProtected) {
    const fallback = chord ? `${chord} still works.` : 'Your shortcut still works.';
    return {
      text: `Paused while an app protects the keyboard, as a password field does. ${fallback}`,
      tone: 'paused',
    };
  }
  return { text: 'On. Tap either ⌘ key twice, quickly, from any app.', tone: 'ok' };
}

export function DoubleTapStatus({ values, onShowPermissions }: DoubleTapStatusProps) {
  const [status, setStatus] = useState<Status | null>(null);

  useEffect(() => {
    let live = true;
    const read = () => {
      invoke<Status>('double_tap_status')
        .then((next) => {
          if (live) setStatus(next);
        })
        // Nothing to show is better than a wrong sentence: the setting's own tooltip still
        // explains what the taps need.
        .catch(() => {
          if (live) setStatus(null);
        });
    };
    read();
    const timer = window.setInterval(read, POLL_MS);
    return () => {
      live = false;
      window.clearInterval(timer);
    };
  }, []);

  if (!status) return null;
  const accelerator = values['hotkey.surface.clipboard'];
  const chord =
    typeof accelerator === 'string' && accelerator.trim() !== '' ? formatAccelerator(accelerator) : null;
  const sentence = doubleTapSentence(status, chord);
  if (!sentence) return null;

  return (
    <div className="dibs-set-row" data-kind="doubleTapStatus">
      <div className="dibs-set-labelcell">
        <span className="dibs-set-label">Tap ⌘ twice</span>
      </div>
      <div className="dibs-set-controlcell">
        {sentence.tone === 'waiting' && !status.accessibility && (
          <button type="button" className="dibs-set-cancel" onClick={onShowPermissions}>
            Open Permissions
          </button>
        )}
      </div>
      <div className="dibs-set-detailcell">
        <p className={sentence.tone === 'ok' ? 'dibs-set-hint' : 'dibs-set-warning'} role="status">
          {sentence.text}
        </p>
      </div>
    </div>
  );
}
