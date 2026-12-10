/**
 * The wire shapes the ⌘K panel exchanges with the core.
 *
 * ## What is generated and what is not
 *
 * `ActionKind`, `ActionResult`, `Permission`, `Clip` and `ClipKind` come from
 * `@dibs/api` — generated from `src-tauri/src/contracts.rs` by ts-rs. They are
 * imported, never re-declared: a contract written down twice drifts the first
 * time one side is edited, and the drift surfaces as a runtime `undefined` in
 * whichever surface happened to read the field that moved.
 *
 * Everything else below is hand-written **because there is nothing to import
 * yet**:
 *
 * - `Action` in spec §5.2 carries `appliesTo?(clip): boolean` and
 *   `run(ctx): Promise<ActionResult>` — two closures. Functions cannot cross an
 *   IPC boundary, so the registry (Rust, stream F) cannot send an `Action`; it
 *   has to send a *description* of one and keep the behaviour on its side.
 *   [`ActionDescriptor`] is that description, and `appliesToKinds` is the
 *   declarative stand-in for the `appliesTo` predicate. **This shape needs
 *   stream F's agreement** — see the stream report.
 * - `StackState` / `StackEffect` mirror `src-tauri/src/stacks.rs`. They are not
 *   §5 frozen contracts, so ts-rs does not export them; the Rust side pins the
 *   exact JSON in `the_serialized_state_is_the_shape_the_ui_reads`, which is
 *   what keeps this file honest.
 */
import type { ActionKind, ActionResult, Clip, ClipKind, Permission, ToastVariant } from '@dibs/api';

export type { ActionKind, ActionResult, Clip, ClipKind, Permission, ToastVariant };

/**
 * One entry in the ⌘K registry, as it arrives over IPC.
 *
 * Built-ins, extensions and declarative AI transforms all arrive as this one
 * shape (spec §5.2) — the panel cannot tell them apart and must not try to.
 */
export interface ActionDescriptor {
  /** `'json.pretty'` — namespaced, stable, and the frecency key. */
  readonly id: string;
  readonly title: string;
  /** One line of explanation for the row, e.g. `'2 spaces, sorted keys'`. */
  readonly subtitle?: string | null;
  /** A short glyph. Not an image: the panel must render before any asset loads. */
  readonly icon?: string | null;
  readonly kind: ActionKind;
  /**
   * Permissions the action needs (spec §5.2). Shown on the row so "search the
   * web" is visibly a network call; the *enforcement* is Rust's, at run time.
   */
  readonly needs?: Permission[] | null;
  /**
   * The clip kinds this action applies to. `null` or empty means "any clip".
   *
   * This is the serialized form of §5.2's `appliesTo(clip)` — "smart type
   * detection is nothing more than this". A `kind: 'clip'` action whose list
   * does not include the context clip's kind is **not offered at all**, because
   * `appliesTo` is a predicate and not a ranking hint: offering *Pretty-print
   * JSON* for a PNG is worse than hiding it.
   */
  readonly appliesToKinds?: ClipKind[] | null;
  /** Extra words the search should match — `'minify'` finding *Compact JSON*. */
  readonly keywords?: string[] | null;
  /**
   * Whether running this verb takes something away — Rust's `Action::destructive`.
   *
   * The panel turns this into a confirmation step. It is a *property* rather than a list
   * of ids in the front end, so a new destructive verb added in Rust is confirmed here
   * without anyone remembering to add it — the failure mode a hardcoded list has.
   *
   * Optional because a backend one version behind simply omits it, and the safe reading
   * of a missing value is "not destructive": every verb that shipped before this field
   * existed was harmless, and treating `undefined` as destructive would put a
   * confirmation in front of *Uppercase*.
   */
  readonly destructive?: boolean | null;
}

/** How often, and how recently, one action has been used for one clip kind. */
export interface ActionUsage {
  readonly actionId: string;
  /**
   * The clip kind the action was run against, or `null` for query and global
   * actions. Frecency is per `(action, clipKind)` — spec §9 — because
   * *Pretty-print JSON* being your most-used action on JSON says nothing about
   * what you want for an image.
   */
  readonly clipKind: ClipKind | null;
  readonly uses: number;
  /** ISO 8601 UTC, or `null` when it has never been run. */
  readonly lastUsedAt: string | null;
}

/**
 * An application, as a verb's object.
 *
 * Mirrors Rust's `actions::AppNoun` minus the path, and the omission is the point: the
 * webview never sees or sends a filesystem path, so it cannot ask `app.trash` to move
 * something that is not an application. Rust resolves the id against its own catalogue.
 */
export interface AppNoun {
  /** `app.<slug>` — the id the launcher row already carries. */
  readonly id: string;
  readonly title: string;
}

/**
 * A file or folder, as a verb's object — Rust's `actions::FileNoun`.
 *
 * Unlike `AppNoun` this **is** a path, because there is no catalogue of every file for Rust to
 * resolve an id against. That is why Rust checks it at the boundary instead
 * (`FileNoun::from_wire`: absolute, no `..`, present, never one of Dibs's own files) and only
 * from the panel's page — so nothing here has to be trusted to have sent a good one.
 */
export interface FileNoun {
  /** The path the file row carries (`FileHit.path`). */
  readonly path: string;
  /** What the row calls it (`FileHit.name`). */
  readonly title: string;
}

/** What the ⌘K panel is about to act on. */
export type ActionTarget =
  /** A clip, reached with `→` from the clipboard list (verb-object, §9). */
  | { readonly type: 'clip'; readonly clip: Clip }
  /**
   * An application, reached with `→` from a launcher row.
   *
   * "for the applications in the list that appear, it would be great to have Actions for
   * them as well.. you could 'open in Finder', 'Delete them', 'view their filesize'."
   */
  | { readonly type: 'app'; readonly app: AppNoun }
  /** A file or folder from a `/…` or `~…` row — `actions::fileverbs`, Rust checking the path. */
  | { readonly type: 'file'; readonly file: FileNoun }
  /** No clip — only the typed string and whatever needs no noun at all. */
  | { readonly type: 'none' };

/** Arguments for `run_action`. */
export interface RunActionArgs {
  readonly id: string;
  /** The noun, when it is a clip. `null` for query and global actions. */
  readonly clipId: string | null;
  /**
   * The noun, when it is an application. `null` otherwise.
   *
   * A second optional noun rather than a tagged union, because Rust's `ActionContext` is
   * "a bag of nouns" for the same reason: one palette offers the clip's verbs, the
   * global verbs and the query verbs at once, and a union here would have to pick.
   */
  readonly appId?: string | null;
  /** The noun, when it is a file or folder: its path. `null` otherwise. Checked by Rust. */
  readonly filePath?: string | null;
  /**
   * The typed search string. Always sent, because for `kind: 'query'` this *is*
   * the noun and the panel has no way to know which actions read it.
   */
  readonly query: string;
}

// ── Stacks (mirrors src-tauri/src/stacks.rs) ────────────────────────────────

export type StackPhase = 'idle' | 'marking' | 'draining';

/**
 * `Idle → Marking → Draining` (spec §9).
 *
 * `items` is every id in mark order, drained ones included; `next` is the index
 * `⌘⇧V` will paste. Rust guarantees `marking` is never empty and that `next` is
 * always a valid index, so the UI never has to handle an empty stack bar.
 */
export type StackState =
  | { readonly phase: 'idle' }
  | { readonly phase: 'marking'; readonly items: readonly string[] }
  | { readonly phase: 'draining'; readonly items: readonly string[]; readonly next: number };

/** What a stack event asks the caller to do. */
export type StackEffect =
  | { readonly type: 'nothing' }
  | { readonly type: 'marked'; readonly id: string; readonly position: number }
  | { readonly type: 'unmarked'; readonly id: string }
  | { readonly type: 'paste'; readonly id: string; readonly remaining: number }
  | { readonly type: 'join'; readonly ids: readonly string[]; readonly separator: string }
  | { readonly type: 'cleared'; readonly was: number };

/** Every stack command replies with both, so the two can never disagree. */
export interface StackApplied {
  readonly state: StackState;
  readonly effect: StackEffect;
}

export const IDLE_STACK: StackState = { phase: 'idle' };
