/**
 * A Tauri `Channel` — an ordered stream of messages for one command call — behind the IPC
 * boundary like everything else here.
 *
 * `shell_run` streams a command's output through one, rather than through app-wide events,
 * because a channel belongs to the call that made it: two commands running at once cannot
 * interleave in one listener, and a listener cannot be left subscribed after its run is gone.
 *
 * In the browser harness (`npm run dev:web`) and under vitest there is no Tauri: the mock is
 * handed a plain object with the same `onmessage`, and calls it (`src/ipc/mock.ts`'s
 * `shell_run`). Components get the channel from here and never import `@tauri-apps/api`
 * themselves (`tests/architecture.rs`).
 */
import { isTauri } from './client';

/** What the mock receives in a channel's place, and calls. */
export interface MockChannel<T> {
  readonly onmessage: (message: T) => void;
}

/** A channel that calls `onMessage` with each message, ready to be passed as a command argument. */
export async function openChannel<T>(onMessage: (message: T) => void): Promise<unknown> {
  if (!isTauri) {
    const mock: MockChannel<T> = { onmessage: onMessage };
    return mock;
  }
  const { Channel } = await import('@tauri-apps/api/core');
  const channel = new Channel<T>();
  channel.onmessage = onMessage;
  return channel;
}
