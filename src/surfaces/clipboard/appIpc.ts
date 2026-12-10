/**
 * The clipboard panel's *app-scoped* calls into the core — the four commands
 * behind the footer action bar.
 *
 * Same shape and the same reasons as `clipboardIpc.ts` and
 * `actions/actionsIpc.ts`: everything goes through `src/ipc/client`'s `invoke`
 * (never `@tauri-apps/api` — enforced by `cargo test --test architecture`), and
 * one module owns the boundary so a divergence between the harness and the
 * binary has a single place to be found and fixed.
 *
 * Separate from `clipboardIpc.ts` because every call in that file is *about one
 * clip* and takes a `clipRef`. None of these do: they are about the application.
 *
 * ## Why none of these degrade to a no-op
 *
 * `clipImage` can return `null` when `get_clip_image` is missing, because the
 * caller draws the same placeholder either way. None of these four have a
 * sensible "same thing, quietly" — a Preferences button that does nothing, a
 * Quit button that does nothing, and above all a Clear that reports success
 * without clearing are each worse than an error (§10). So they reject with the
 * backend's own message and the panel toasts it.
 *
 * That matters more than usual here: `src/ipc/mock.ts` (the `dev:web` harness,
 * orchestrator-owned) does not fake these yet, so in a browser tab each raises a
 * visible toast naming the missing command. It is the same trap `toggle_pin` fell
 * into for weeks — real in the mock, absent from `generate_handler!`, so the
 * harness pinned happily while the app could not pin at all — pointed the other
 * way round, and loudly.
 */
import type { DeleteOutcome, HistoryTrimmedPayload } from '@dibs/api';
import { invoke } from '../../ipc/client';

/**
 * What the About panel knows about the running build.
 *
 * Not from `@dibs/api`: `AppInfo` is declared in
 * `src-tauri/src/ipc/commands.rs`, not in the frozen `contracts.rs`, so ts-rs
 * does not generate it. `#[serde(rename_all = "camelCase")]` there is what makes
 * `clip_count` arrive as `clipCount`.
 */
export interface AppInfo {
  /** The bundle's product name — "Dibs", read from the build, not assumed. */
  readonly name: string;
  /**
   * e.g. `"0.1.0"`. Shown verbatim: a user reads it back in a bug report.
   *
   * **It is the same in every build ever made** — the Tauri package version from
   * `tauri.conf.json` — so it names the *release*, not the build. `buildLabel` is
   * what tells two builds of `0.1.0` apart, and its absence is why the user rebuilt
   * twice and said *"i dont see the new version running"*.
   */
  readonly version: string;
  /**
   * The build identity as one line: `build 00042 · 9f3c1ab · uncommitted`.
   *
   * **Composed in Rust** (`ipc::commands::build_label`) from four facts `build.rs`
   * emits, and displayed verbatim. Nothing on this side may assemble, reformat or
   * supplement it: two stamps that can disagree is the defect this field exists to
   * remove, not to duplicate.
   *
   * Read it as possibly-empty at runtime even though the type says `string`:
   * `src/ipc/mock.ts` (the `dev:web` harness, orchestrator-owned) does not answer
   * with it yet, and a backend one version behind would not either. Both callers
   * treat an empty value as *"this build has no identity"* and keep it distinct from
   * *"the call failed"*.
   */
  readonly buildLabel: string;
  /** `"2026-10-06 14:23"`, local, to the minute. Empty when the clock could not be read. */
  readonly builtAt: string;
  /** Clips currently stored. The one number about *this user*, not the build. */
  readonly clipCount: number;
  /**
   * The live log file — `~/Library/Logs/Dibs/dibs.log` — or empty when this session
   * has no file log. Empty means **draw no reveal control**: one that reveals nothing is
   * AGENTS.md §1.1. Read it as possibly-absent at runtime, as with `buildLabel`:
   * `src/ipc/mock.ts` does not answer with it.
   */
  readonly logPath: string;
  /**
   * About what the history occupies on disk — `store::clips::total_bytes`, the sum of
   * its clips' costs (`store::cost`), the number `clipboard.maxTotalBytes` is enforced
   * against. The title row shows this rather
   * than a sum over the clips it holds, which was a page's flavours: a different
   * number from the budget's, and once the history outgrew a page, a different
   * population.
   */
  readonly totalBytes: number;
}

/**
 * Open the Settings window.
 *
 * The mouse half of ⌘, — and the third route to Settings overall, after ⌘, and
 * the menu bar item. Three, because a status item can be invisible for reasons
 * the app cannot detect (under the notch, hidden by a menu-bar manager, or
 * switched off in `general.showInStatusBar`), and each of those used to leave the
 * user unable to reach the setting that would fix it.
 *
 * Rejects rather than shrugging: an unreachable Settings window is the exact
 * failure the extra routes exist to prevent, so it has to be visible.
 */
export function openSettings(): Promise<void> {
  return invoke<void>('open_settings');
}

/**
 * The pane Rust held for this window until it could listen — the first-run Tour — or `null`.
 *
 * Asked once, on mount. An event Rust emits during setup reaches no listener, because the page
 * has not subscribed to anything yet, so a request made then has to be collected rather than
 * heard (`surfaces::PendingPane`).
 */
export function takePendingPane(): Promise<string | null> {
  return invoke<string | null>('take_pending_pane');
}

/**
 * The first-run Tour is on screen: spend `general.showTourOnLaunch`.
 *
 * Sent once the Tour has mounted, not when the hub took the request, so a Tour that failed to
 * draw is offered again on the next launch rather than lost for good.
 */
export function tourShown(): Promise<void> {
  return invoke<void>('tour_shown');
}

/**
 * The byte budget's notice as it stands (`store::clips::TrimLedger`), or `null` —
 * read when the panel mounts, because a trim made while no window was open was only
 * ever an event, and an event nobody heard said nothing.
 */
export function historyTrim(): Promise<HistoryTrimmedPayload | null> {
  return invoke<HistoryTrimmedPayload | null>('history_trim');
}

/** The user read the notice; the next removal starts a new one. */
export function dismissHistoryTrim(): Promise<void> {
  return invoke<void>('dismiss_history_trim');
}

/** Name, version and stored-clip count, for the About panel. */
export function appInfo(): Promise<AppInfo> {
  return invoke<AppInfo>('app_info');
}

/**
 * Show the log file in Finder, selected, and hide the panel so Finder is not behind it.
 *
 * No argument on purpose: the webview asks for *the* log and Rust reveals the file it is
 * writing, so nothing this side can point Finder anywhere else. Rejects with the platform's
 * message — a reveal that silently did nothing is the bug `Reveal in Finder` was reported for.
 */
export function revealLog(): Promise<void> {
  return invoke<void>('reveal_log');
}

/**
 * Open an `http`, `https` or `mailto` URL in the default app — `open_url`, whose allowlist is
 * Rust's. For the About panel's licence link.
 */
export function openUrl(url: string): Promise<void> {
  return invoke<void>('open_url', { url });
}

/**
 * Clear the history, resolving to what the store did: how many clips left the list, how many
 * of those ⌘Z can put back, and for how many days (`store::trash` holds a cleared clip; a
 * hidden one is erased at once).
 *
 * `keepPinned` is a required argument with no default, mirroring the Rust
 * command (`clear_history`), and callers should pass `true` unless the user has
 * explicitly chosen otherwise. Naming a clip pins it — `store::clips::set_label`
 * sets `pinned` in the same transaction — so a pinned clip is usually a
 * credential the user deliberately saved and named. "Did you mean to destroy
 * those too?" is a question the *caller* must have already answered.
 *
 * Rejects with the store's real message. A clear that silently did nothing while
 * the panel said "Cleared." would leave the user believing a secret was gone
 * when it is still on disk.
 */
export function clearHistory(keepPinned: boolean): Promise<DeleteOutcome> {
  return invoke<DeleteOutcome>('clear_history', { keepPinned });
}

/**
 * Erase the whole history now — every clip, pins included, and everything in the delete
 * window — resolving to how many clips went. The Clear sheet's explicitly destructive choice:
 * the one route to a history that is gone at once, for a user handing over a Mac.
 */
export function eraseHistory(): Promise<number> {
  return invoke<number>('erase_history');
}

/**
 * Permanently remove every saved shell command and output, without changing clipboard clips.
 * The caller owns the separate destructive confirmation.
 */
export function resetShellHistory(): Promise<void> {
  return invoke<void>('reset_shell_history');
}

/**
 * How many clips this launch erased to finish a quit's "Clear history when Dibs quits" that
 * was cut short (`store::trash::finish_pending_forget`) — once, and `null` after that and on
 * every ordinary launch. Rust takes it as it answers, so the panel says it once.
 */
export function forgetNotice(): Promise<number | null> {
  return invoke<number | null>('forget_notice');
}

/**
 * How many clips this launch cleared to finish a Clear that was cut short
 * (`store::trash::finish_pending_clear`) — once, and `null` after that and on every ordinary
 * launch.
 */
export function clearNotice(): Promise<number | null> {
  return invoke<number | null>('clear_notice');
}

/**
 * Quit Dibs.
 *
 * Nothing is lost: the history is on disk. Dibs has no Dock icon
 * (`ActivationPolicy::Accessory`), so before the action bar the only way out was
 * the menu bar item — the same invisible-status-item problem as Settings, with a
 * worse symptom, because "I cannot quit this app" is a worse first impression
 * than any missing feature.
 */
export function quitApp(): Promise<void> {
  return invoke<void>('quit_app');
}
