/**
 * The UI half of stacks.
 *
 * Every rule about *what a stack does* lives in `src-tauri/src/stacks.rs`, which
 * is the only implementation and the only tested one. This hook does three
 * things and nothing else: it reads the state, it forwards the three bindings,
 * and it re-reads when a clip is deleted out from under the stack.
 *
 * That last one matters. A marked clip can be deleted from the clipboard panel,
 * from the tray, or by eviction while the stack is open — and a stack bar still
 * counting a clip that no longer exists would produce a `⌘⇧V` that fails with an
 * error the user cannot connect to anything they did.
 */
import { useCallback, useEffect, useMemo, useState } from 'react';
import { onDibsEvent } from '../../ipc/events';
import { stackClear, stackDrainNext, stackJoin, stackMark, stackState } from './actionsIpc';
import { IDLE_STACK, type StackApplied, type StackState } from './types';

export interface UseStack {
  readonly state: StackState;
  /** `⇥` — toggle a clip's mark. */
  readonly mark: (clipId: string) => Promise<StackApplied>;
  /** `⌘⇧V` — paste the next item. */
  readonly drainNext: () => Promise<StackApplied>;
  /** `⌥⌘V` — join the pending items with `separator`. */
  readonly join: (separator: string) => Promise<StackApplied>;
  readonly clear: () => Promise<StackApplied>;
}

export function useStack(): UseStack {
  const [state, setState] = useState<StackState>(IDLE_STACK);

  useEffect(() => {
    let live = true;
    void stackState().then((loaded) => {
      if (live) setState(loaded);
    });
    return () => {
      live = false;
    };
  }, []);

  useEffect(() => {
    let live = true;
    let unlisten: (() => void) | undefined;

    // Re-read rather than adjust locally: Rust's `Forget` transition already
    // knows how to move the drain cursor when a *drained* item disappears, and
    // reimplementing that here is exactly the drift this split exists to avoid.
    void onDibsEvent('clip:removed', () => {
      void stackState().then((loaded) => {
        if (live) setState(loaded);
      });
    }).then((off) => {
      if (live) unlisten = off;
      else off();
    });

    return () => {
      live = false;
      unlisten?.();
    };
  }, []);

  /**
   * Send one event and adopt the state that came back with it.
   *
   * The reply carries both the state and the effect, so the bar and the toast
   * beside it can never describe different moments.
   */
  const send = useCallback(async (pending: Promise<StackApplied>): Promise<StackApplied> => {
    const applied = await pending;
    setState(applied.state);
    return applied;
  }, []);

  const mark = useCallback((clipId: string) => send(stackMark(clipId)), [send]);
  const drainNext = useCallback(() => send(stackDrainNext()), [send]);
  const join = useCallback((separator: string) => send(stackJoin(separator)), [send]);
  const clear = useCallback(() => send(stackClear()), [send]);

  // Memoised as one object: the panel's document-level keymap depends on these
  // callbacks, and a fresh object every render would tear down and re-add the
  // `keydown` listener on every keystroke.
  return useMemo(
    () => ({ state, mark, drainNext, join, clear }),
    [clear, drainNext, join, mark, state],
  );
}
