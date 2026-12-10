/**
 * Settings › Sync's verbs that must not run twice — Join, and Try again on an erase the other Macs
 * were not told of — kept OUTSIDE the pane (the re-check's #22).
 *
 * The pane's own state goes when ⎋ closes it, while Rust is still joining: reopened, a second Join
 * ran beside the first, and the first one's refusal was never shown. A module outlives the pane in
 * its webview, so one in flight is still in flight on reopening, its button says so ("Joining…"),
 * and its refusal is waiting there to be read.
 */
import { useSyncExternalStore } from 'react';

export interface FlightState {
  /** Sent, and not answered yet. */
  readonly busy: boolean;
  /** Why the last one was refused, until the next is sent or the user puts it away. */
  readonly error: string | null;
}

const IDLE: FlightState = { busy: false, error: null };

export interface Flight {
  readonly subscribe: (listener: () => void) => () => void;
  readonly snapshot: () => FlightState;
  /**
   * `send()`, unless one is in flight — this pane's or a closed one's — when nothing is sent and
   * the answer is `null`. Resolves to the answer, or to `null` when refused (the refusal is the
   * state's `error`).
   */
  readonly run: <T>(send: () => Promise<T>) => Promise<T | null>;
  readonly clearError: () => void;
  /** Back to nothing in flight: for tests, between them. */
  readonly reset: () => void;
}

function flight(): Flight {
  let state = IDLE;
  const listeners = new Set<() => void>();
  const set = (next: FlightState) => {
    state = next;
    listeners.forEach((listener) => listener());
  };
  return {
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    snapshot: () => state,
    run: (send) => {
      if (state.busy) return Promise.resolve(null);
      set({ busy: true, error: null });
      return send().then(
        (answer) => {
          set(IDLE);
          return answer;
        },
        (e: unknown) => {
          set({ busy: false, error: String(e) });
          return null;
        },
      );
    },
    clearError: () => {
      if (state.error !== null) set({ ...state, error: null });
    },
    reset: () => set(IDLE),
  };
}

/** "Join", with a recovery code. */
export const joinFlight = flight();
/** Settings' "Try again" on an erase the other Macs were not told of. */
export const retryEraseFlight = flight();

/** A flight's state, re-read whenever it changes. */
export function useFlight(f: Flight): FlightState {
  return useSyncExternalStore(f.subscribe, f.snapshot);
}
