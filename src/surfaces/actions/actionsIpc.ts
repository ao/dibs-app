/**
 * The ⌘K panel's calls into the core.
 *
 * Everything goes through `src/ipc/client`'s `invoke`, never `@tauri-apps/api`
 * — enforced by `cargo test --test architecture`, and the reason this surface can
 * be developed in a browser tab at all.
 *
 * ## The one command `npm run dev:web` answers differently
 *
 * Every command below is real — `list_actions`, `run_action`, `get_clip` and the five
 * `stack_*` in `src-tauri/src/ipc/commands.rs` — and in a browser tab every one of them
 * is answered by the shared mock (`src/ipc/mock.ts`), the same as for every other
 * surface. In particular the list the panel shows is the mock's
 * `src/fixtures/actions.json`, which is generated from the shipped registry, so the
 * demo cannot show a verb the app does not have. (It did: this file once routed
 * `list_actions` to a hand-written roster in `./devBackend`, and the website's
 * screenshot of the panel offered *Save to file…* and *Append to Obsidian*, both
 * deferred in Rust.)
 *
 * The exception is `run_action`, and only in `npm run dev:web`. `./devBackend` runs
 * the handful of verbs a browser can genuinely compute, as Rust computes them, so
 * `→ "pretty" ↵` on a JSON clip really reformats it; every other verb fails there and
 * says that it runs in Rust. Never under Tauri, never in a production bundle, never in
 * tests.
 *
 * `list_action_usage` and `record_action_use` are not commands at all — frecency is
 * read and written inside `list_actions` and `run_action` (`ipc::commands` says why) —
 * so both reject in the app and in the browser alike, and both callers below treat
 * that as an empty table.
 */
import { invoke, isTauri } from '../../ipc/client';
import { settingsView } from '../clipboard/settings';
import type { ActionDescriptor, ActionResult, ActionUsage, Clip, ClipKind, RunActionArgs, StackApplied, StackState } from './types';
import { IDLE_STACK } from './types';

/**
 * Commands the browser dev backend answers. Deliberately explicit, and deliberately one.
 *
 * Exported for `devBackend.test.ts`, which fails if `list_actions` is ever routed
 * here again: a list from anywhere but the generated catalogue is a list that drifts.
 */
export const ACTION_DEV_COMMANDS: ReadonlySet<string> = new Set(['run_action']);

/**
 * `import.meta.env.DEV` is statically replaced, so the dynamic import below is
 * dead-code-eliminated from `vite build` — the browser's verbs can never reach a
 * shipped bundle. `TEST` keeps it out of the test run too: a test that stubs
 * `invoke` must see its stub, not a fallback that quietly answers for it.
 */
const DEV_BACKEND_ACTIVE = import.meta.env.DEV && !import.meta.env.TEST && !isTauri;

async function call<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  if (DEV_BACKEND_ACTIVE && ACTION_DEV_COMMANDS.has(cmd)) {
    const { devInvoke } = await import('./devBackend');
    return devInvoke<T>(cmd, args);
  }
  return invoke<T>(cmd, args);
}

/**
 * Turn a rejection into a message worth showing a human.
 *
 * Tauri rejects with a plain string, `Error`s carry `.message`, and a thrown
 * object carries neither — all three happen, and `[object Object]` in the UI is
 * exactly the generic failure spec §10 forbids.
 */
export function errorMessage(err: unknown): string {
  if (typeof err === 'string') return err;
  if (err instanceof Error) return err.message;
  if (err && typeof err === 'object' && 'message' in err) return String((err as { message: unknown }).message);
  return String(err);
}

/** The whole registry: built-ins, extensions and AI transforms alike (§5.2). */
export async function listActions(): Promise<ActionDescriptor[]> {
  return (await call<ActionDescriptor[]>('list_actions')) ?? [];
}

/**
 * The verbs that apply to one clip, as Rust's own `applies_to` decides — `list_actions` asked
 * with the clip and no filter, which ranks the registry against the real predicate.
 *
 * The catalogue above cannot say this: `applies_to` is arbitrary Rust, and a descriptor carries
 * only the kinds a verb *prefers*, which is a hint. Narrowed by those alone, the panel offered
 * "Base64 encode" on an image (it prefers no kind, so it "might apply") and "Sort lines" on a
 * one-line clip — and Rust refused each when it was chosen.
 */
export async function listActionsFor(clipId: string): Promise<ActionDescriptor[]> {
  return (await call<ActionDescriptor[]>('list_actions', { clipId })) ?? [];
}

/**
 * The verbs that apply to one file or folder — `list_actions` with `filePath`, which Rust checks
 * (`FileNoun::from_wire`) and ranks against each verb's `applies_to_file`. Off the main thread
 * in Rust, because the check walks the folders above the path.
 */
export async function listActionsForFile(filePath: string): Promise<ActionDescriptor[]> {
  return (await call<ActionDescriptor[]>('list_actions', { filePath })) ?? [];
}

/**
 * Run one action. Rejects with the backend's real message.
 *
 * Rust runs it, always. The webview holds no API keys, spawns no processes and
 * never writes the pasteboard itself (AGENTS.md rule 6, spec §5.4).
 */
export function runAction(args: RunActionArgs): Promise<ActionResult> {
  return call<ActionResult>('run_action', args as unknown as Record<string, unknown>);
}

/**
 * Frecency inputs, per `(action, clipKind)`.
 *
 * Never fatal: an empty table ranks on fuzzy match and type affinity alone,
 * which is exactly a first launch. A panel that refused to open because its
 * usage statistics were unavailable would be absurd.
 */
export async function listActionUsage(): Promise<ActionUsage[]> {
  try {
    return (await call<ActionUsage[]>('list_action_usage')) ?? [];
  } catch (err) {
    console.debug('[actions] list_action_usage unavailable', errorMessage(err));
    return [];
  }
}

/** Record a run, so the next open ranks it higher. Best-effort by design. */
export async function recordActionUse(actionId: string, clipKind: ClipKind | null): Promise<void> {
  try {
    await call<void>('record_action_use', { actionId, clipKind });
  } catch (err) {
    console.debug('[actions] record_action_use unavailable', errorMessage(err));
  }
}

/** One clip by id — spec §9.1's `get_clip`. Used to resolve the noun. */
export function getClip(id: string): Promise<Clip> {
  return call<Clip>('get_clip', { id });
}

/**
 * The clip at the top of the clipboard panel under the user's current sort, or `null`.
 *
 * `list_clips` no longer reads preferences out of band, so this standalone route reads the same
 * setting before it asks. Fixing the request to last-copied order gave ⌘K a different noun from
 * the hub whenever the user chose another sort.
 */
export async function newestClip(): Promise<Clip | null> {
  try {
    const sort = settingsView(await readSettings()).sortBy();
    // `mode` is a required argument of `list_clips` — a request describes itself, and
    // omitting it is a rejected command rather than a guessed mode. An empty query lists
    // everything, so which mode is named cannot change this answer; it still has to be named.
    const clips = await invoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort, limit: 1 });
    return clips[0] ?? null;
  } catch (err) {
    console.debug('[actions] list_clips unavailable', errorMessage(err));
    return null;
  }
}

/**
 * The current stack.
 *
 * Falls back to idle rather than rejecting: with no stack commands on the
 * backend, the correct thing for the panel to show is no stack bar.
 */
export async function stackState(): Promise<StackState> {
  try {
    return (await call<StackState>('stack_state')) ?? IDLE_STACK;
  } catch (err) {
    console.debug('[actions] stack_state unavailable', errorMessage(err));
    return IDLE_STACK;
  }
}

/** `⇥` — toggle a clip's mark. */
export function stackMark(clipId: string): Promise<StackApplied> {
  return call<StackApplied>('stack_mark', { clipId });
}

/** `⌘⇧V` — paste the next item. */
export function stackDrainNext(): Promise<StackApplied> {
  return call<StackApplied>('stack_drain_next');
}

/** `⌥⌘V` — join the pending items with `separator` and paste the result. */
export function stackJoin(separator: string): Promise<StackApplied> {
  return call<StackApplied>('stack_join', { separator });
}

/** Abandon the stack. */
export function stackClear(): Promise<StackApplied> {
  return call<StackApplied>('stack_clear');
}

/**
 * Read every setting.
 *
 * Straight through `invoke`, not `call`: settings are M0 and real, and routing
 * them through the dev backend would mean the panel exercised a fake where the
 * app exercises the store.
 */
export async function readSettings(): Promise<Record<string, unknown>> {
  try {
    return (await invoke<Record<string, unknown>>('get_settings')) ?? {};
  } catch (err) {
    console.debug('[actions] get_settings unavailable', errorMessage(err));
    return {};
  }
}

/**
 * Hide the panel.
 *
 * Takes the surface label because the ⌘K panel is an overlay *inside* whichever
 * panel raised it (see `ActionsPanel`), so the window to hide is the host's, not
 * one of its own.
 */
export async function hideHostSurface(surface: string): Promise<void> {
  try {
    await invoke<void>('hide_surface', { surface });
  } catch (err) {
    // No panel in a browser tab. Not worth a toast.
    console.debug('[actions] hide_surface unavailable', errorMessage(err));
  }
}
