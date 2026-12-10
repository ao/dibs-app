/**
 * The shared toast primitive had **no test file at all** until this one, which is
 * its own finding: `Toast` is the only way any surface reports a failure, its
 * `onDismiss` prop was unreachable for the one variant that needs it, and its own
 * doc comment asserted the affordance that did not exist. A dead prop on a shared
 * primitive is invisible to a pixel diff and to every caller's tests, because the
 * callers all pass a correct `onDismiss` and none of them can tell that nothing
 * ever calls it.
 *
 * The rule these tests are written against is design §10: *"Never a silent
 * no-op"* for a real failure. So the pair of claims here is deliberately in
 * tension and both are asserted:
 *
 * 1. an error **does not** vanish on a timer — the user must not lose the only
 *    explanation they were given, and
 * 2. an error **can** be dismissed — a state whose only remedy does not exist is
 *    the project's worst recorded class.
 *
 * Deleting either one re-opens a defect a user reported from the running app:
 * *"this text in red is showing at the bottom of the modal the whole time … and i
 * can't get rid of it."*
 */
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { act } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Toast } from './Toast';

describe('Toast', () => {
  describe('an info toast', () => {
    beforeEach(() => vi.useFakeTimers());
    afterEach(() => vi.useRealTimers());

    it('auto-dismisses on its own timer', () => {
      const onDismiss = vi.fn();
      render(<Toast message="Pinned." onDismiss={onDismiss} durationMs={2500} />);
      expect(onDismiss).not.toHaveBeenCalled();
      act(() => void vi.advanceTimersByTime(2500));
      expect(onDismiss).toHaveBeenCalledTimes(1);
    });

    /**
     * The second way a toast could refuse to leave, and it is the *info* variant's.
     * Every caller writes `onDismiss={() => setToast(null)}` inline, so the prop is a
     * new function on every parent render; with `onDismiss` in the effect's
     * dependency array the countdown restarted from zero each time. In
     * `ClipboardSurface` the parent re-renders on every keystroke, so "Pinned."
     * could sit there for as long as the user kept typing.
     */
    it('is not kept alive by the parent re-rendering', () => {
      const dismissed = vi.fn();
      function Harness({ tick }: { tick: number }) {
        // A fresh closure every render, exactly as every real caller writes it.
        return <Toast message="Pinned." onDismiss={() => dismissed(tick)} durationMs={2500} />;
      }
      const { rerender } = render(<Harness tick={0} />);

      // Four re-renders inside one duration, each with a new callback identity.
      for (let tick = 1; tick <= 4; tick += 1) {
        act(() => void vi.advanceTimersByTime(500));
        rerender(<Harness tick={tick} />);
      }
      act(() => void vi.advanceTimersByTime(600));

      expect(dismissed).toHaveBeenCalledTimes(1);
    });

    /**
     * The other half of the one above, and **the limit of what the primitive can do.**
     *
     * The timer resets on `message`, which is the only identity the props carry. That
     * cannot tell a *second* `"Pinned."` from a re-render of the first, so a repeated
     * identical confirmation inherited whatever was left of the previous countdown —
     * at 2.4s in, it flashed. The comment on that effect used to claim the opposite.
     *
     * From inside this component the two cases are the same observation; only the
     * caller knows which happened, and React's signal for it is `key`. So this is a
     * **contract test, not a control**: it is green against the unfixed primitive too,
     * because the fix is the caller supplying the key (`ClipboardSurface` stamps a
     * `seq`). It is here so the obligation is written down somewhere a caller author
     * will look, and so that keying on something coarser than a per-report counter
     * fails something.
     */
    it('starts a fresh duration per report when the caller keys it as one', () => {
      const dismissed = vi.fn();
      function Harness({ seq }: { seq: number }) {
        return <Toast key={seq} message="Pinned." onDismiss={dismissed} durationMs={2500} />;
      }
      const { rerender } = render(<Harness seq={1} />);

      // 100ms short of the first toast's death, a second identical one arrives.
      act(() => void vi.advanceTimersByTime(2400));
      rerender(<Harness seq={2} />);

      // The first one's remaining 100ms must not carry the second one away.
      act(() => void vi.advanceTimersByTime(200));
      expect(dismissed).not.toHaveBeenCalled();

      act(() => void vi.advanceTimersByTime(2400));
      expect(dismissed).toHaveBeenCalledTimes(1);
    });

    it('is announced politely, because nothing has gone wrong', () => {
      render(<Toast message="Pinned." onDismiss={vi.fn()} />);
      const toast = screen.getByRole('status');
      expect(toast).toHaveAttribute('aria-live', 'polite');
    });

    /**
     * An info toast carries no remedy the user needs to keep, so it does not need
     * a control of its own — the timer is the dismissal. Asserted so that adding
     * one later is a deliberate decision rather than a side effect of the error
     * affordance below.
     */
    it('needs no dismiss control, because the timer is its dismissal', () => {
      render(<Toast message="Pinned." onDismiss={vi.fn()} />);
      expect(screen.queryByRole('button', { name: /dismiss/i })).not.toBeInTheDocument();
    });
  });

  describe('an error toast', () => {
    it('does NOT auto-dismiss — the only explanation must not vanish on a timer', () => {
      vi.useFakeTimers();
      try {
        const onDismiss = vi.fn();
        render(<Toast message="Delete failed: disk full" variant="error" onDismiss={onDismiss} />);
        act(() => void vi.advanceTimersByTime(60_000));
        expect(onDismiss).not.toHaveBeenCalled();
      } finally {
        vi.useRealTimers();
      }
    });

    /**
     * THE CONTROL for the user's report. Before this, `Toast` rendered a bare
     * `<div>` with the message and no close button, no `onClick` and no key
     * handler — so for `variant="error"` the `onDismiss` prop was **unreachable**,
     * while the prop's own doc comment read *"Errors persist until dismissed"*.
     */
    it('can be dismissed by the user', async () => {
      const user = userEvent.setup();
      const onDismiss = vi.fn();
      render(
        <Toast
          message="Paste failed: accessibility permission not granted"
          variant="error"
          onDismiss={onDismiss}
        />,
      );

      await user.click(screen.getByRole('button', { name: /dismiss/i }));
      expect(onDismiss).toHaveBeenCalledTimes(1);
    });

    /**
     * A `<button>` and not a `<div onClick>`, because the difference is the whole
     * accessibility story: a button is in the accessibility tree with a name, and
     * `↵`/`Space` activate it once it has focus. The panel's own `⇥` is cancelled
     * in all four keymaps (`DIBS-M75`), so this control is **pointer-reachable
     * only from inside the panel** — which is exactly why the keyboard route for
     * it lives in `ClipboardSurface`'s document-level keymap and is tested there.
     * This assertion exists so that route is never mistaken for a `focus` route.
     */
    it('is a real button, so it has an accessible name and a pointer route', () => {
      render(<Toast message="Delete failed" variant="error" onDismiss={vi.fn()} />);
      const control = screen.getByRole('button', { name: /dismiss/i });
      expect(control.tagName).toBe('BUTTON');
      expect(control).toHaveAttribute('type', 'button');
    });

    /**
     * A pixel diff cannot tell `polite` from `assertive`, so it has to be asserted
     * here or not at all. An error that persists is an interruption: a polite live
     * region is queued behind whatever the screen reader is already saying, which
     * for a message that stays on screen until it is dismissed is the wrong
     * urgency. Info keeps `polite`.
     */
    it('interrupts, because it persists until the user acts', () => {
      render(<Toast message="Delete failed" variant="error" onDismiss={vi.fn()} />);
      const toast = screen.getByRole('status');
      expect(toast).toHaveAttribute('aria-live', 'assertive');
      expect(toast).toHaveAttribute('data-variant', 'error');
    });

    /**
     * And `role` stays `status`, which is asserted rather than merely left alone.
     *
     * `role="alert"` is the better role for a message that persists until the user
     * acts, and it should land — but it is a **cross-surface** change: four
     * surfaces render a `Toast`, `AskSurface.test.tsx` and `SettingsSurface.test.tsx`
     * query the error toast as a `status` in four places, and `AskSurface`,
     * `SettingsSurface`, `SettingControl` and `PermissionsPane` all render inline
     * `role="alert"` elements that a second `alert` could collide with, since
     * `getByRole('alert')` throws when it matches two nodes. This assertion is here
     * so that the follow-up changes it deliberately, with those files in the same
     * lease, rather than a later stream discovering the breakage from a red suite.
     */
    it('keeps role=status until the cross-surface rename lands with its callers', () => {
      render(<Toast message="Delete failed" variant="error" onDismiss={vi.fn()} />);
      expect(screen.queryByRole('alert')).not.toBeInTheDocument();
    });

    it('still shows the real message — §10, never swallow', () => {
      render(
        <Toast
          message="Paste failed: accessibility permission not granted"
          variant="error"
          onDismiss={vi.fn()}
        />,
      );
      expect(
        screen.getByText(/Paste failed: accessibility permission not granted/),
      ).toBeInTheDocument();
    });

    /**
     * The dismiss control must not be read out as part of the message. A screen
     * reader announcing "Delete failed ✕" is the glyph leaking into the sentence;
     * the button carries the word "Dismiss" as its name instead.
     */
    it('does not let the dismiss glyph leak into the announced message', () => {
      render(<Toast message="Delete failed" variant="error" onDismiss={vi.fn()} />);
      const control = screen.getByRole('button', { name: /dismiss/i });
      expect(control.querySelector('[aria-hidden="true"]')).not.toBeNull();
    });
  });

  describe('an action', () => {
    it('draws one button on an info toast that acts and then dismisses', async () => {
      // DIBS-M55's Undo. Dismissing on activation is the point: a report about an action the
      // user has just undone is no longer true.
      const onActivate = vi.fn();
      const onDismiss = vi.fn();
      render(
        <Toast
          message="Deleted."
          onDismiss={onDismiss}
          action={{ label: 'Undo', onActivate }}
        />,
      );
      const user = userEvent.setup();
      await user.click(screen.getByRole('button', { name: 'Undo' }));
      expect(onActivate).toHaveBeenCalledTimes(1);
      expect(onDismiss).toHaveBeenCalledTimes(1);
      // The message is still the status's own text; the button is a sibling, not a suffix.
      expect(screen.getByText('Deleted.')).toHaveAttribute('role', 'status');
    });

    it('is never drawn on an error, whose one button is its dismissal', () => {
      render(
        <Toast
          message="Delete failed"
          variant="error"
          onDismiss={vi.fn()}
          action={{ label: 'Undo', onActivate: vi.fn() }}
        />,
      );
      expect(screen.queryByRole('button', { name: 'Undo' })).toBeNull();
    });
  });
});
