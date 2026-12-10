/**
 * The one way any surface reports what just happened.
 *
 * Two variants and they are not degrees of the same thing. An `info` toast
 * confirms an action the user took and leaves on a timer. An `error` toast is the
 * *only* explanation the user is going to get, so it does **not** leave on a timer
 * — design §10 is "never a silent no-op" and "never swallow", and a message that
 * disappears while it is being read is how a user misses the one sentence that
 * would have told them what to do.
 *
 * ## Why there is a close button
 *
 * Because without one, "errors persist until dismissed" had no dismissal. This
 * component rendered a bare `<div>` with the message and nothing else: no close
 * button, no `onClick`, no key handler. The effect returns early for `error`, so no
 * timeout was set, and the timeout was the only thing that ever called
 * `onDismiss` — which made the prop **unreachable for the one variant whose doc
 * comment promised it**. A user reported the consequence from the running app:
 *
 * > "this text in red is showing at the bottom of the modal the whole time —
 * > 'Paste failed: accessibility permission not granted' — and i can't get rid of
 * > it."
 *
 * A state whose only remedy does not exist. The repair is a way out, not a timer:
 * making errors auto-dismiss would have fixed the complaint by re-opening the
 * defect the stickiness exists to prevent.
 *
 * ## The pointer route is not the whole route
 *
 * This button is reachable with the pointer and, once focused, with `↵`/`Space`.
 * It is **not** reachable with `⇥` from inside the clipboard panel: `DIBS-M75`
 * measures that panel's reach under plain `⇥` as a closed set of two islands,
 * because all four of its `case 'Tab':` arms cancel the key. So a surface that
 * renders an error toast owes it a `panel` route — a document-level chord — and
 * `ClipboardSurface`'s `onHubKeyDown` layers `⎋` for exactly that. A primitive must
 * not claim the document keymap for itself, which is why the chord is not here.
 *
 * ## `aria-live`, and the `role` change that was deliberately NOT made
 *
 * An error gets `aria-live="assertive"`; info keeps `polite`. A polite live region
 * is queued behind whatever is already being spoken, which is the wrong urgency for
 * a message that stays on screen until the user acts. A pixel diff cannot tell
 * these apart, so it is asserted in `Toast.test.tsx` or nowhere.
 *
 * `role` stays `status` for **both** variants, and that is a scope decision rather
 * than a judgement that `alert` is wrong — it is the better role for a persistent
 * error, and it should land. It is not landing here because `role` is the part of
 * this that reaches outside the primitive: four surfaces render a `Toast`, and
 * `role="alert"` on the error variant breaks assertions that query the error toast
 * as a status (`AskSurface.test.tsx` ×3, `SettingsSurface.test.tsx` ×1) and risks
 * colliding with the *inline* `role="alert"` elements that `AskSurface`,
 * `SettingsSurface`, `SettingControl` and `PermissionsPane` already render, where a
 * `getByRole('alert')` matching two nodes throws. Those are five test files in other
 * streams' leases. The exact list is in the hand-back as a follow-up; a cross-
 * surface role rename is its own change with its own blast radius, and smuggling it
 * in behind a dismiss button is how a round goes red for an unrelated reason.
 *
 * The live region is the whole capsule rather than the message alone, so the
 * announcement ends with the button's name: "…permission not granted, Dismiss".
 * That is deliberate — a persistent message whose remedy is not announced is the
 * same defect for a screen-reader user that the missing button was for everyone
 * else.
 *
 * ## An action, for a report the user can take back
 *
 * `action` draws one button after the message — "Undo" after a delete (`DIBS-M55`). Info toasts
 * only, and deliberately: an error's button is its dismissal, and a capsule offering two
 * buttons is a dialog that has lost its frame. The action never replaces a keyboard route —
 * this button is pointer-reachable for the reason above, so whoever passes one owes the panel a
 * chord that does the same thing and a message that names it ("⌘Z puts it back"). Activating it
 * also dismisses the toast, because a report about an undone action is no longer true.
 *
 * ## One rule that needs `tokens.css`, which this file cannot reach
 *
 * `.dibs-toast-close` has no rule yet: `src/ui/tokens.css` was outside the lease
 * that repaired this component, so the exact block is in the hand-back for the
 * orchestrator to apply. Until it lands the control works and is legible, but it
 * draws as a platform default button inside the capsule — the same finding the
 * focus-floor audit in `tokens.css` recorded about `.dibs-hub-back`.
 */
import { useEffect, useRef } from 'react';
import type { ToastVariant } from '@dibs/api';

export const INFO_TOAST_DURATION_MS = 2500;

export interface ToastProps {
  message: string;
  variant?: ToastVariant;
  /**
   * Called when the toast should go away: the timer for `info`, the close button
   * for `error`. Callers may also clear a toast themselves — `ClipboardSurface`
   * drops a live one on `surface:shown` and when paste readiness changes, because
   * a report about an action is stale once the panel is reopened or the state it
   * described has moved on.
   */
  onDismiss: () => void;
  /**
   * How long an `info` toast stays. **Ignored for `error`**, which has no timer at
   * all and leaves only when something calls `onDismiss`.
   */
  durationMs?: number;
  /**
   * One button after the message, for an info toast — see "An action" above. Ignored on an
   * error, whose one button is its dismissal.
   */
  action?: { readonly label: string; readonly onActivate: () => void };
}

export function Toast({
  message,
  variant = 'info',
  onDismiss,
  durationMs = INFO_TOAST_DURATION_MS,
  action,
}: ToastProps) {
  const isError = variant === 'error';

  /**
   * The timer reads `onDismiss` through a ref so that a new callback identity does
   * not restart it.
   *
   * Every caller writes `onDismiss={() => setToast(null)}` inline, so the prop is a
   * fresh function on every parent render — and with `onDismiss` in the dependency
   * array the 2.5s countdown restarted from zero each time. In `ClipboardSurface`
   * the parent re-renders on every keystroke, so an info toast could outlive its
   * duration for as long as the user kept typing: the same complaint — a message
   * that will not go away — arriving by the other variant's door.
   *
   * Written in an effect rather than during render: a ref write in the render body is
   * a side effect in a function React is allowed to call twice and to throw away, and
   * the reason it is safe here — the timer cannot fire for another 2.5 seconds — is a
   * fact about this component rather than about the rule. No dependency array, so it
   * runs after *every* render and the ref is never a render behind.
   */
  const onDismissRef = useRef(onDismiss);
  useEffect(() => {
    onDismissRef.current = onDismiss;
  });

  /**
   * `message` rather than `onDismiss`, and **what that does and does not buy**.
   *
   * It buys the restart that was wanted: a toast whose text is replaced is a different
   * report and earns a full duration. It does **not** make every replacement a restart,
   * and an earlier version of this comment claimed it did. `notify('Pinned.')` twice in
   * a row — pin one clip, then another — leaves `message` identical, so the effect does
   * not re-run and the second confirmation inherits whatever is left of the first's
   * countdown. Two point four seconds in, it flashes.
   *
   * **The primitive cannot fix that on its own and must not pretend to.** From inside
   * here, "the parent re-rendered with the same props" and "the parent replaced the
   * toast with an identical one" are the same observation; only the caller knows which
   * happened. React's signal for it is `key`, so **a caller that can show the same
   * message twice in a row must give this element a fresh `key` per report** —
   * `ClipboardSurface` stamps a `seq` onto its toast state and keys on that. A new key
   * is a new instance, and a new instance starts a new timer, unconditionally.
   */
  useEffect(() => {
    if (isError) return;
    const t = setTimeout(() => onDismissRef.current(), durationMs);
    return () => clearTimeout(t);
  }, [durationMs, isError, message]);

  return (
    <div
      className="dibs-toast"
      data-variant={variant}
      // `status` for both, on purpose — see the `role` note above. The urgency moves;
      // the role does not, because the role is what reaches other surfaces' tests.
      role="status"
      aria-live={isError ? 'assertive' : 'polite'}
    >
      {/*
        No space between these two, and no newline-separated TEXT segment near them.
        JSX collapses a newline between two text segments into a space but STRIPS one
        between an element and the text after it — the asymmetry that shipped a banner
        reading "press ⌘Vyourself", which a user found after five rounds of
        verification. Both of these are expression containers, so the newline between
        them is removed and nothing is being relied on: the gap is `margin-left` on
        `.dibs-toast-close`, which is in the hand-back for `tokens.css`. If a literal
        label is ever added here, give it an explicit `{' '}`.
      */}
      {message}
      {!isError && action && (
        <button
          type="button"
          className="dibs-toast-action"
          onClick={() => {
            action.onActivate();
            onDismiss();
          }}
        >
          {action.label}
        </button>
      )}
      {isError && (
        <button
          type="button"
          className="dibs-toast-close"
          // The name is the word, not the glyph: a screen reader reading "✕" out of
          // a live region says nothing a user can act on.
          aria-label="Dismiss"
          onClick={onDismiss}
        >
          <span aria-hidden="true">✕</span>
        </button>
      )}
    </div>
  );
}
