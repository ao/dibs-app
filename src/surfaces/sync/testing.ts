/**
 * The sync components' test double for `../../ipc/client`: `invoke` answers from `mockSync`, and
 * `onEvent`/`emitMock` are one small bus, so a component sees the `sync:status` events the mock
 * emits exactly as it would see Rust's.
 */
type Handler = (payload: unknown) => void;
const listeners = new Map<string, Set<Handler>>();
export const calls: Array<[string, Record<string, unknown>]> = [];

export const isTauri = false;

/** Commands whose answer waits until the test lets it go (`hold`). */
const held = new Map<string, Promise<void>>();

/** Hold the answer to every `cmd` sent from now until the returned function is called. */
export function hold(cmd: string): () => void {
  let release = () => {};
  held.set(cmd, new Promise<void>((resolve) => (release = resolve)));
  return () => {
    held.delete(cmd);
    release();
  };
}

/**
 * Forget every hold: between tests, so one a failed test left does not hold the next test's
 * commands. What it held stays unanswered — never answered into the next test's mock state.
 */
export function forgetHolds(): void {
  held.clear();
}

/** Commands Rust refuses from now, with the words it refuses them in (`refuse`). */
const refused = new Map<string, string>();

/** Make every `cmd` sent from now reject with `why`, as Rust's `Err` does, until the returned
 * function is called. */
export function refuse(cmd: string, why: string): () => void {
  refused.set(cmd, why);
  return () => refused.delete(cmd);
}

export async function invoke<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  calls.push([cmd, args]);
  await held.get(cmd);
  const why = refused.get(cmd);
  // A string, as Tauri rejects with a command's `Err(String)`.
  if (why !== undefined) throw why;
  // Imported at call time, not at the top: `mockSync` imports the client this file stands in for,
  // and a top-level import would make the two modules wait on each other while loading.
  const { mockSync } = await import('../../ipc/mockSync');
  return mockSync<T>(cmd, args);
}

export async function onEvent(name: string, handler: Handler): Promise<() => void> {
  const set = listeners.get(name) ?? new Set<Handler>();
  set.add(handler);
  listeners.set(name, set);
  return () => set.delete(handler);
}

export function emitMock(name: string, payload: unknown): void {
  listeners.get(name)?.forEach((h) => h(payload));
}
