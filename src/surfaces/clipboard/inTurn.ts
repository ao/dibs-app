/**
 * Commands sent to Rust one at a time, in the order the panel asked for them.
 *
 * The board and snippet commands run off the main thread (bug hunt 040 #6): a synchronous command
 * ran inline on it, and a full board's read froze the panel. Off it, two commands in flight at once
 * are two tasks on the async runtime, and nothing makes the first one asked the first one done —
 * ⌥⌘↓ then ⌥⌘↑ at the top of a list could land as ↑ (nothing to do) then ↓. A lock in Rust would
 * serialise them without ordering them: the second task can take it first. The one place the
 * order is known is here, where the keys arrive, so each command waits for the one before it to
 * answer — answered or refused — before it is sent.
 *
 * One queue per family (`boardsIpc.ts`, `snippetsIpc.ts`): a board and a snippet share no row.
 *
 * ## A command that has not answered yet
 *
 * Waiting for an answer is only safe if one comes, and Tauri sends none for a command whose body
 * panicked (ff1's re-check): one panic held every later command of its family until Dibs was
 * quit. Rust answers those now (`ipc::answered`). What is left is a command that is slow — behind
 * the store's lock through a long erase, or a sync folder's check on a mount that has stopped
 * answering — and the queue does two things about it, which are not the same thing:
 *
 * - **The order is never broken.** The next command waits for this one's real answer, however long
 *   that takes. ff2's first version gave up on it after a minute and sent the next one, while Rust
 *   was still running the first: a retry then flipped a pin twice, made a second note, snippet or
 *   board, or ran an undo before the delete it undid (the UI re-check, #9).
 * - **The caller is not left waiting.** After [`UNANSWERED_AFTER_MS`] from when its command was sent,
 *   its promise is refused with [`StillRunning`] — "it may still finish" — so the failure reaches the
 *   screen through the caller's own error path instead of a spinner that never ends, and the user is
 *   told not to do it again yet.
 *
 * When that command does answer, nobody is waiting for its value any more, and it is not handed to
 * anyone: by then the view may hold a newer state than it describes. The family's views are told
 * instead ([`InTurn.onLate`]), and read the newest state again — which is the late answer's own
 * when nothing has moved on since, and the newer one when something has.
 */
export interface InTurn {
  <T>(send: () => Promise<T>): Promise<T>;
  /**
   * `listener` is called each time a command whose caller was refused with [`StillRunning`] has
   * answered after all, or been refused — so a view that shows this family's state reads it again.
   * Returns what unsubscribes it.
   */
  onLate(listener: () => void): () => void;
}

/**
 * How long a caller waits for its command's answer before it is told the command is still running:
 * a minute, from when the command was sent.
 *
 * Above anything a command waits for while it works, so a caller is told this only when something
 * is wrong. Not a bound any test waits out: they move a fake clock.
 */
export const UNANSWERED_AFTER_MS = 60_000;

/** What a caller is told when its command has run for [`UNANSWERED_AFTER_MS`] and is still running. */
export const STILL_RUNNING =
  'Dibs has not answered yet — it may still finish. Wait a moment before trying again; if nothing changes, quit Dibs and open it again.';

/** The refusal a caller hears after [`UNANSWERED_AFTER_MS`]. The command itself goes on. */
export class StillRunning extends Error {
  constructor() {
    super(STILL_RUNNING);
    this.name = 'StillRunning';
  }
}

export function commandQueue(unansweredAfterMs: number = UNANSWERED_AFTER_MS): InTurn {
  let tail: Promise<unknown> = Promise.resolve();
  const late = new Set<() => void>();
  const sayLate = () => {
    for (const listener of [...late]) listener();
  };
  const queue = <T>(send: () => Promise<T>): Promise<T> =>
    new Promise<T>((answer, refuse) => {
      let givenUp = false;
      let timer: ReturnType<typeof setTimeout> | undefined;
      // The real send, after the one before it has answered. `send` may throw rather than reject;
      // either is a refusal.
      const sent = tail.then(() => {
        // From when it is sent, not from when it was queued: the wait behind the commands before it
        // is theirs.
        timer = setTimeout(() => {
          givenUp = true;
          refuse(new StillRunning());
        }, unansweredAfterMs);
        return send();
      });
      // The next command waits for this one's own answer — never for the caller's give-up.
      tail = sent.then(
        () => undefined,
        () => undefined,
      );
      sent.then(
        (value) => {
          clearTimeout(timer);
          if (givenUp) sayLate();
          else answer(value);
        },
        (reason: unknown) => {
          clearTimeout(timer);
          if (givenUp) sayLate();
          else refuse(reason);
        },
      );
    });
  return Object.assign(queue, {
    onLate(listener: () => void): () => void {
      late.add(listener);
      return () => {
        late.delete(listener);
      };
    },
  });
}
