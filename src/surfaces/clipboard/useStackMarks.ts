/**
 * The clipboard list's half of stacks: which clips are marked, and marking one.
 *
 * ## Why this is not `actions/useStack`
 *
 * Stream G's `useStack` is the right shape for a component that owns the stack
 * for its whole lifetime. This surface does not. The ⌘K overlay mounts its
 * *own* `useStack`, marks and clears through it, and then unmounts — so the
 * moment the overlay closes, the host's copy of the state describes a moment
 * that has passed, and the badges on the rows are a lie. `UseStack` exposes no
 * way to re-read (`state`, `mark`, `drainNext`, `join`, `clear` — no
 * `refresh`), so the host reads the state itself and re-reads on the way out of
 * the overlay.
 *
 * **A `refresh()` on `UseStack` would delete this file.** It is in the stream
 * report as the one thing asked of `src/surfaces/actions/**`.
 *
 * Everything except the React glue is still Stream G's: the commands come from
 * `actions/actionsIpc`, the badge arithmetic from `actions/stackView`, and the
 * state machine itself lives in `src-tauri/src/stacks.rs`. Nothing here decides
 * a transition — if you want to, the rule belongs in Rust, where it is tested.
 */
import { useCallback, useEffect, useMemo, useState } from 'react';
import { onDibsEvent } from '../../ipc/events';
import { stackMark, stackState } from '../actions/actionsIpc';
import { stackBadge } from '../actions/stackView';
import { IDLE_STACK, type StackApplied, type StackState } from '../actions/types';

export interface UseStackMarks {
  readonly state: StackState;
  /** The 1-based badge a row draws, or `null`. Stream G's arithmetic. */
  readonly badge: (clipId: string) => number | null;
  /** `⇥` — toggle a clip's mark. Rejects with the backend's real message. */
  readonly mark: (clipId: string) => Promise<StackApplied>;
  /** Re-read what Rust holds. Cheap, and the only way back from staleness. */
  readonly refresh: () => void;
}

export function useStackMarks(): UseStackMarks {
  const [state, setState] = useState<StackState>(IDLE_STACK);
  const [epoch, setEpoch] = useState(0);

  const refresh = useCallback(() => setEpoch((n) => n + 1), []);

  useEffect(() => {
    let live = true;
    // `stackState` resolves to idle rather than rejecting when the command is
    // missing, which it is until the stack commands land in Rust. With no
    // backend the correct thing for a row to draw is no badge — not an error
    // the user cannot act on and did not ask for.
    void stackState().then((loaded) => {
      if (live) setState(loaded);
    });
    return () => {
      live = false;
    };
  }, [epoch]);

  useEffect(() => {
    let live = true;
    let unlisten: (() => void) | undefined;

    // A marked clip can be deleted from this very list, or evicted, while the
    // stack is armed. Re-read rather than adjust locally: Rust's `Forget`
    // transition already knows how to move the drain cursor, and reimplementing
    // it here is exactly the drift this split exists to avoid.
    void onDibsEvent('clip:removed', () => refresh()).then((off) => {
      if (live) unlisten = off;
      else off();
    });

    return () => {
      live = false;
      unlisten?.();
    };
  }, [refresh]);

  /**
   * Toggle a mark and adopt the state that came back with it.
   *
   * The reply carries both the state and the effect, so the badges and the
   * toast beside them can never describe different moments.
   */
  const mark = useCallback(async (clipId: string): Promise<StackApplied> => {
    const applied = await stackMark(clipId);
    setState(applied.state);
    return applied;
  }, []);

  const badge = useCallback((clipId: string) => stackBadge(state, clipId), [state]);

  return useMemo(() => ({ state, badge, mark, refresh }), [badge, mark, refresh, state]);
}
