/**
 * The only route from UI to backend.
 *
 * Under Tauri this forwards to the real IPC; in a plain browser (`npm run
 * dev:web`) it forwards to the mock in `./mock`. Components must never import
 * `@tauri-apps/api` directly — that is what makes the dev harness possible,
 * and it is what lets every UI stream work before any native code exists, no
 * Rust build, no macOS permissions, no native code at all.
 */
/**
 * True when running inside a Tauri webview. `@tauri-apps/api` injects this
 * global; a plain browser tab never has it.
 */
export const isTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

/**
 * The mock — and therefore the 999 fixture clips it imports — must never reach
 * a production bundle.
 *
 * `import.meta.env.DEV` is statically replaced at build time, so this whole
 * branch (and its transitive `clips.json`) is dead-code-eliminated from
 * `vite build`. A static `import { mockInvoke } from './mock'` shipped roughly
 * a megabyte of test fixtures inside the app, which is how this was found.
 */
async function callMock<T>(cmd: string, args: Record<string, unknown>): Promise<T> {
  if (!import.meta.env.DEV) {
    throw new Error(
      `IPC command '${cmd}' was called outside Tauri in a production build. ` +
        'The mock backend is only bundled in development.',
    );
  }
  const { mockInvoke } = await import('./mock');
  return mockInvoke<T>(cmd, args);
}

/** Invoke a backend command. Resolves to whatever the command returns. */
export async function invoke<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  if (!isTauri) return callMock<T>(cmd, args);
  const { invoke: tauriInvoke } = await import('@tauri-apps/api/core');
  return tauriInvoke<T>(cmd, args);
}

type Handler = (payload: unknown) => void;

/** Browser-mode event bus. Unused (and untouched) when running under Tauri. */
const mockListeners = new Map<string, Set<Handler>>();

/**
 * Subscribe to a backend event by name. Under Tauri this wraps the real
 * `@tauri-apps/api/event` listener; in the browser it wraps an in-memory
 * pub/sub that `emitMock` (below) drives. Returns an unsubscribe function in
 * both cases.
 */
export async function onEvent(name: string, handler: Handler): Promise<() => void> {
  if (!isTauri) {
    const listeners = mockListeners.get(name) ?? new Set<Handler>();
    listeners.add(handler);
    mockListeners.set(name, listeners);
    return () => listeners.delete(handler);
  }
  const { listen } = await import('@tauri-apps/api/event');
  const unlisten = await listen(name, (e) => handler(e.payload));
  return unlisten;
}

/**
 * Dev/test escape hatch: fire an event at the mock listeners, so dev tooling
 * and tests can simulate backend pushes (`clip:added`, `settings:changed`,
 * ...) without a real backend. A no-op under Tauri — real events only ever
 * come from the backend there, and there is no mock listener set to drive.
 */
export function emitMock(name: string, payload: unknown): void {
  mockListeners.get(name)?.forEach((handler) => handler(payload));
}
