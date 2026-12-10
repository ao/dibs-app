import {
  forwardRef,
  useCallback,
  useLayoutEffect,
  useRef,
  type ButtonHTMLAttributes,
  type MouseEvent as ReactMouseEvent,
} from 'react';

export interface DestructiveActivation {
  /** The physical pointer/key press, on the performance clock. */
  readonly startedAt: number;
  readonly repeat: boolean;
  readonly source: 'pointer' | 'keyboard' | 'assistive';
}

/**
 * An autofocused warning must be readable before a second Enter can answer it. The same interval
 * governs every destructive confirmation and the shell's second-press safety boundary.
 */
export const DESTRUCTIVE_CONFIRMATION_MIN_AGE_MS = 300;

export function destructiveKeyboardDecisionIsFresh(startedAt: number, shownAt: number): boolean {
  return startedAt - shownAt >= DESTRUCTIVE_CONFIRMATION_MIN_AGE_MS;
}

/** Browser events use the performance clock; jsdom still supplies epoch milliseconds. */
function onPerformanceClock(timeStamp: number): number {
  return timeStamp >= performance.timeOrigin ? timeStamp - performance.timeOrigin : timeStamp;
}

export function destructiveActivation(
  event: Pick<Event, 'timeStamp'> & { readonly repeat?: boolean },
  source: DestructiveActivation['source'],
): DestructiveActivation {
  return {
    startedAt: onPerformanceClock(event.timeStamp),
    repeat: event.repeat === true,
    source,
  };
}

/**
 * The one consent boundary for destructive controls.
 *
 * `close` runs before a prompt is armed. The layout effect opens the boundary only after that
 * prompt has committed. `accept` then admits one non-repeated press that physically began after
 * the boundary. Keeping the physical start, rather than `click.timeStamp`, is what rejects the
 * second press of a double-click already queued while the prompt was being drawn.
 */
export function useDestructiveConfirmation(active: string | boolean | null) {
  const shownAt = useRef(Number.POSITIVE_INFINITY);
  const claimed = useRef(false);

  useLayoutEffect(() => {
    shownAt.current = active === null || active === false ? Number.POSITIVE_INFINITY : performance.now();
    claimed.current = false;
  }, [active]);

  const close = useCallback(() => {
    shownAt.current = Number.POSITIVE_INFINITY;
    claimed.current = false;
  }, []);

  const accept = useCallback(
    (activation: DestructiveActivation | undefined): boolean => {
      if (
        active === null ||
        active === false ||
        activation === undefined ||
        activation.repeat ||
        activation.startedAt <= shownAt.current ||
        (activation.source === 'keyboard' &&
          !destructiveKeyboardDecisionIsFresh(activation.startedAt, shownAt.current)) ||
        claimed.current
      ) {
        return false;
      }
      claimed.current = true;
      return true;
    },
    [active],
  );

  /** Re-open only after an explicit asynchronous attempt settles and leaves the prompt visible. */
  const retry = useCallback(() => {
    claimed.current = false;
  }, []);

  return { accept, close, retry } as const;
}

type DestructiveConfirmButtonProps = Omit<
  ButtonHTMLAttributes<HTMLButtonElement>,
  | 'onClick'
  | 'onPointerDownCapture'
  | 'onPointerLeave'
  | 'onPointerCancelCapture'
  | 'onKeyDownCapture'
  | 'onKeyUpCapture'
> & {
  readonly onConfirm: (event: ReactMouseEvent<HTMLButtonElement>) => void | Promise<unknown>;
};

/** A final destructive button whose click must begin after this confirmation rendered. */
export const DestructiveConfirmButton = forwardRef<HTMLButtonElement, DestructiveConfirmButtonProps>(
  function DestructiveConfirmButton({ onConfirm, ...props }, ref) {
    const confirmation = useDestructiveConfirmation(true);
    const pointer = useRef<DestructiveActivation | undefined>(undefined);
    const keyboard = useRef<DestructiveActivation | undefined>(undefined);

    return (
      <button
        {...props}
        ref={ref}
        data-confirm
        data-fresh-confirmation
        onPointerDownCapture={(event) => {
          pointer.current = destructiveActivation(event.nativeEvent, 'pointer');
        }}
        onPointerLeave={() => {
          // A press dragged off the button produces no click. It must not be mistaken for a
          // later VoiceOver or Voice Control activation.
          pointer.current = undefined;
        }}
        onPointerCancelCapture={() => {
          pointer.current = undefined;
        }}
        onKeyDownCapture={(event) => {
          if (event.key !== 'Enter' && event.key !== ' ') return;
          // Space activates a button on keyup. Its repeat keydowns must not replace the physical
          // down that began the hold, or releasing a deliberately held key silently does nothing.
          if (event.repeat) {
            event.preventDefault();
            // A repeat with no original down is still not consent. Keep it only when there is no
            // fresh physical down to preserve for Space's keyup click.
            keyboard.current ??= destructiveActivation(event.nativeEvent, 'keyboard');
            return;
          }
          keyboard.current = destructiveActivation(event.nativeEvent, 'keyboard');
        }}
        onKeyUpCapture={(event) => {
          if (event.key === 'Enter') {
            // Enter clicks on keydown. If no click consumed this precursor, the key did not
            // activate the button and must not poison a later assistive click.
            keyboard.current = undefined;
          } else if (event.key === ' ') {
            // Space clicks after keyup. Leave its physical down available through that click,
            // then clear it if the browser produced none (for example after focus moved).
            const pending = keyboard.current;
            setTimeout(() => {
              if (keyboard.current === pending) keyboard.current = undefined;
            }, 0);
          }
        }}
        onClick={(event) => {
          // Pointerdown wins even when a test/browser reports click.detail as zero. A click with
          // neither precursor is an assistive activation and begins at its own trusted event.
          const activation =
            pointer.current ?? keyboard.current ?? destructiveActivation(event.nativeEvent, 'assistive');
          pointer.current = undefined;
          keyboard.current = undefined;
          if (!confirmation.accept(activation)) return;

          const result = onConfirm(event);
          if (result instanceof Promise) {
            void result.then(confirmation.retry, confirmation.retry);
          }
        }}
      />
    );
  },
);
