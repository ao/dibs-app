/**
 * The clipboard panel's clip-scoped calls into the core.
 *
 * Same shape and the same reasons as `actions/actionsIpc.ts`: everything goes
 * through `src/ipc/client`'s `invoke` (never `@tauri-apps/api` — enforced by
 * `cargo test --test architecture`), and a command the running binary has never
 * heard of degrades to a message a human can read rather than to a crash.
 *
 * ## Why this file exists at all
 *
 * `toggle_pin` and `delete_clip` were called by this surface from day one, and
 * neither was in `lib.rs`'s `generate_handler!` — so on the native app every pin
 * rejected with Tauri's "not found", which is exactly the user's "i can't
 * favourite items". Both are real in `src/ipc/mock.ts`, the `dev:web` harness,
 * which is why it was invisible during development. Having one module own the
 * boundary means the next such divergence has one place to be fixed.
 *
 * ## The argument-name trap
 *
 * Tauri v2 deserializes command arguments from **camelCase**, so a Rust
 * `clip_id` parameter is `clipId` on the wire. The landed commands
 * (`src-tauri/src/ipc/commands.rs`) take `clip_id`; `src/ipc/mock.ts` still reads
 * `args.id`; and `paste_clip` genuinely takes `id`. Rather than pick one and
 * break the other, `clipRef` sends both keys — serde ignores the field a command
 * does not declare, so one payload satisfies every one of them. It is two
 * characters of redundancy that keeps the browser harness and the native app on
 * the same code path; see the stream report for the one-line `mock.ts` change
 * that retires it.
 */
import type { Clip, DeleteOutcome, DeletedItems, UndoOutcome } from '@dibs/api';
import { invoke } from '../../ipc/client';
import { errorMessage } from '../actions/actionsIpc';
import { commandQueue } from './inTurn';
import type { ClipSort, SearchMode } from './search';

export { errorMessage };

/**
 * The edits to a clip row — pin, name, hide — in turn (`inTurn.ts`; final hunt 040 #3).
 *
 * The three run off the main thread since 0.4.0, where two in flight finish in either order. They
 * are one family, not three, because they are not independent: naming pins and hiding pins
 * (`store::clips::set_label`, `set_secret`), so ⌥P then a name could land as name-then-unpin — a
 * named clip the next copies evict. Each waits for the one before it to answer, answered or
 * refused; the toggle itself is one statement in Rust (`clips::toggle_pinned`).
 */
const clipEdits = commandQueue();

/**
 * One page of the history, searched in `mode`.
 *
 * **The mode is an argument, and a required one.** `list_clips` used to take only
 * `query` and `limit` and read `clipboard.searchMode` off the settings store on the
 * Rust side, so the request did not describe itself — and the two sides could
 * disagree about which mode a query had been run in. That is not theoretical: the
 * in-panel mode chip writes the setting through `useSettings.setSetting`, which is
 * optimistic and fire-and-forget. Local state flips immediately, `useClips`
 * refetches 60 ms later, and if the write had not committed the backend answered in
 * the **old** mode — after which Rust's `settings:changed` carried a value the
 * renderer already held, so no state changed and nothing refetched again. The user
 * was left on stale results with no further event coming.
 *
 * Sending it makes the race structurally impossible rather than unlikely: whatever
 * mode the panel is in when it asks is the mode the answer comes back in, whether or
 * not the preference has landed on disk yet. The preference still decides what the
 * panel *starts* in; it no longer decides what a search means.
 *
 * Both mode and sort travel with the request. The settings still decide what the panel opens with;
 * the request decides what this page means, so an optimistic setting write cannot leave stale rows.
 * Both values are closed unions here and closed tables in `store::search`.
 */
export function listClips(query: string, mode: SearchMode, sort: ClipSort, limit: number): Promise<Clip[]> {
  return invoke<Clip[]>('list_clips', { query, mode, sort, limit });
}

/**
 * One clip, named the way every backend in the tree currently expects.
 *
 * `clipId` for the landed Rust commands (`clip_id`, camelCased by Tauri), `id`
 * for `paste_clip` and for `src/ipc/mock.ts`.
 */
function clipRef(id: string): Record<string, unknown> {
  return { clipId: id, id };
}

/**
 * Did this rejection mean "no such command", as opposed to "the command ran and
 * failed"?
 *
 * The distinction decides whether it is safe to fall back or to shrug. Getting it
 * wrong in the permissive direction would turn a genuine store error into a
 * second, differently-shaped write, so the patterns are deliberately narrow:
 * Tauri's own wording for an unregistered command, the capability denial, and the
 * `unhandled command '…'` that both `src/ipc/mock.ts` and `clipboard/testing.ts`
 * throw. A bare "not found" is *not* enough — a store may legitimately report
 * that a row was not found, and that must not trigger a retry.
 */
const MISSING_COMMAND = [
  /command\s+\S+\s+not\s+found/i,
  /not\s+allowed/i,
  /unhandled command/i,
  /unknown command/i,
];

export function isMissingCommand(err: unknown): boolean {
  const message = errorMessage(err);
  return MISSING_COMMAND.some((pattern) => pattern.test(message));
}

/**
 * The pin each clip's pin edits still with Rust ask for — so a second ⌥P while the first is in
 * flight asks for the other state, as a toggle does, rather than for the opposite of a ★ the row
 * has not redrawn yet.
 */
const pinWanted = new Map<string, boolean>();

/**
 * Pin or unpin a clip, resolving to the clip as the store now holds it.
 *
 * Sends the state meant (`toggle_pin`'s `pinned`; `clips::pin_to`), worked out here: the other
 * one from the last pin edit still in flight for this clip, else from the clip as drawn. Not a
 * flip, since the UI re-check (#9): a press repeated because the first "may still finish"
 * (`inTurn.ts`) is the same request again, which lands as one pin — a flip sent twice was a pin
 * and an unpin. Two quick presses are still a pin and an unpin. The returned clip is the one Rust
 * left, so the row, the ★ and the toast show what happened rather than what was asked for.
 *
 * Rejects with the backend's real message when the write itself failed — spec
 * §10: a clipboard manager that fails quietly is indistinguishable from one that
 * is not running, and this is the failure the user actually hit.
 */
export function togglePinned(clip: Clip): Promise<Clip> {
  const pinned = !(pinWanted.get(clip.id) ?? clip.pinned);
  pinWanted.set(clip.id, pinned);
  return clipEdits(() => invoke<Clip>('toggle_pin', { ...clipRef(clip.id), pinned })).finally(() => {
    // Answered, refused or given up on: the next press starts again from the clip as it is drawn.
    if (pinWanted.get(clip.id) === pinned) pinWanted.delete(clip.id);
  });
}

/**
 * Name a clip, or clear its name with `null`.
 *
 * Note that naming **pins**: `store::clips::set_label` sets `pinned` as part of
 * the same transaction, because every eviction budget selects `WHERE pinned = 0`
 * and a name on a clip that gets evicted after 999 copies is not a feature. The
 * resolved clip carries that, so the panel follows it into the pinned section
 * rather than having to know the rule.
 *
 * No fallback: there has never been an older command for this, so a rejection is
 * the honest answer. A name that looks saved and is gone on the next reload is
 * worse than one that visibly could not be saved.
 */
export function setClipLabel(id: string, label: string | null): Promise<Clip> {
  const trimmed = label?.trim() ?? '';
  return clipEdits(() =>
    invoke<Clip>('set_clip_label', {
      ...clipRef(id),
      label: trimmed === '' ? null : trimmed,
    }),
  );
}

/**
 * Hide a clip's contents, or show them again.
 *
 * Like naming, hiding **pins**: `store::clips::set_secret` sets `pinned` in the same
 * transaction, because a clip the user deliberately hid and then lost to eviction is the
 * same bug as a lost pin arriving through a new door. The resolved clip carries it.
 *
 * The boolean is explicit rather than a toggle, so a list one event behind cannot flip a
 * clip the wrong way — the caller can see which state the row is in and says so.
 */
export function setClipSecret(id: string, secret: boolean): Promise<Clip> {
  return clipEdits(() => invoke<Clip>('set_clip_secret', { ...clipRef(id), secret }));
}

/**
 * Put text on the system clipboard.
 *
 * What ↵ does on the calculator's answer row: there is no clip to paste — the result has
 * never been on the pasteboard — so "copy" is the only honest verb.
 *
 * Its own wrapper rather than a call into `ask/askIpc`'s `copyToClipboard`, which routes
 * through Ask's dev backend and carries a `navigator.clipboard` fallback for the browser
 * harness. Rust owns the pasteboard here (spec §5.4); a webview fallback would be a second
 * write path with different UTIs.
 */
export function copyText(text: string): Promise<void> {
  return invoke<void>('copy_text', { text });
}

/**
 * Delete one clip — ⌥⌫.
 *
 * Resolves to what the store did, because what the toast may promise depends on it: an
 * ordinary clip is held for `keepDays` and ⌘Z puts it back, a hidden one is erased at once
 * (`store::trash`). The renderer does not guess which from its own copy of the flag.
 */
export const HIDDEN_DELETE_CONFIRMATION_REQUIRED = 'hidden clip deletion requires confirmation';

export function hiddenDeleteConfirmationRequired(error: unknown): boolean {
  return String(error instanceof Error ? error.message : error) === HIDDEN_DELETE_CONFIRMATION_REQUIRED;
}

export function deleteClip(id: string, hiddenConfirmed = false): Promise<DeleteOutcome> {
  const reference = clipRef(id);
  return invoke<DeleteOutcome>(
    'delete_clip',
    hiddenConfirmed ? { ...reference, hiddenConfirmed: true } : reference,
  );
}

/**
 * Put back the most recent delete or clear — ⌘Z — as far as the history's limits have room.
 *
 * Resolves to the restored clips (empty when there is nothing in the window), so the panel can
 * put the rows back in place without refetching, and to how many of that batch stayed deleted
 * because they did not fit, so the toast can say so rather than letting the next copy's
 * eviction erase them unannounced (`store::trash::fitting`).
 */
export function undoDelete(): Promise<UndoOutcome> {
  return invoke<UndoOutcome>('undo_delete');
}

/** The read the callers of this task share, until it is sent ([`deletedItems`]). */
let sharedRead: Promise<DeletedItems> | null = null;

/**
 * How much the delete window holds — for the footer's ⌘Z hint, and for what ⌘Z in `@boards` and
 * `;` reaches.
 *
 * **Reads asked in the same task share one.** Each sums the cost of every clip the window holds
 * under the store's lock (`trash::held`; `cost` is the clips row's last column, so each held row
 * is read to its end), and after a Clear of a long history that is all of it. A show asked three
 * times at once — the footer, the boards and the snippets each hear `surface:shown`, and Tauri
 * calls a webview's listeners of one event in one script. The read is sent a microtask later, once
 * the code that asked has run, and the share ends there: a read asked after that — after a delete
 * or a ⌘Z has answered — is a read of its own.
 */
export function deletedItems(): Promise<DeletedItems> {
  if (sharedRead !== null) return sharedRead;
  const read = Promise.resolve().then(() => {
    sharedRead = null;
    return invoke<DeletedItems>('deleted_items');
  });
  sharedRead = read;
  return read;
}

/**
 * The full-resolution image for the preview pane, as a data URL, or `null`.
 *
 * Separate from `meta.thumbnail` on purpose, and asked for one clip at a time:
 * the thumbnail is small enough to ride along in `meta_json` for every row of
 * every `list_clips`, and the preview wants real pixels that the list must not
 * pay for.
 *
 * Never fatal. `null` covers all three of "this clip has no image flavour", "the
 * blob is gone" and "this build has no `get_clip_image`", and the caller draws
 * the same thing for all three: the thumbnail if there is one, and a placeholder
 * if there is not. An image preview that threw would take the whole pane down
 * over a picture.
 */
export async function clipImage(id: string): Promise<string | null> {
  try {
    return (await invoke<string | null>('get_clip_image', clipRef(id))) ?? null;
  } catch (err) {
    console.debug('[clipboard] get_clip_image unavailable', errorMessage(err));
    return null;
  }
}
