/**
 * The hub's scopes, and the chords that switch them.
 *
 * ## From four apps to one list
 *
 * "we should move to the SINGLE tab approach discussed. it's a much better idea, also it's
 * the better growth future."
 *
 * The strip used to be **Clips · Apps · Ask · Notes** — four tabs named after four nouns,
 * which is what made the window read as four apps sharing a frame. Three of those are lists
 * of things you have; the fourth, Ask, is a **verb**. Presenting a verb as a peer of three
 * nouns is where the incoherence came from, and no amount of visual polish fixes a wrong
 * category.
 *
 * Now: **All · Clips · Launcher · Notes**. `all` is the default and shows one mixed,
 * sectioned list (`rows.ts`); the other three narrow it to one type. They are *filters over
 * one surface*, not four destinations — which is what Spotlight's scope bar is, and this
 * codebase's own comments already pointed at it.
 *
 * ## Ask is the fifth tab, after a divider
 *
 * For a while Ask was only `ai.ask`, a verb in the → list, and the strip held the four
 * scopes. The verb grammar was right and the verb is still there — asking about a clip from
 * its row is strictly more useful than switching tab and pasting it in. What was wrong was
 * the *door*: with no tab, Ask was reached by ⌥Space, ⌘⇧A or the verb, and while it was open
 * the strip was swapped for a breadcrumb, so the rest of Dibs vanished. "cmd+5 should be
 * where we put the AI pane, as right now it seems very disconnected from the rest of Dibs."
 *
 * So the strip is [`TABS`]: the four scopes, a divider (`ModeTabs`), and Ask at ⌘5. The
 * divider keeps the distinction this file was built on — four filters over one list, then a
 * pane that is not a filter — visible rather than flattened: `ask` is a [`Mode`] and a tab,
 * never a [`Scope`], and `scopeFilter` never sees it.
 *
 * The tab is drawn whether or not Ask AI (`ai.enabled`) is on, because "otherwise users don't
 * know it's an option". With it off, the tab shows a card that says what Ask does and turns
 * it on; nothing behind the card contacts a provider, the network or the Keychain.
 *
 * ## Why the growth argument is the strongest one
 *
 * "that way when we start looking into extensions that the community can build out, then it
 * would get even more powerful?" — exactly. An extension cannot add a tab; four hardcoded
 * tabs is a dead end. It can contribute **rows** to one list and **verbs** to one → menu.
 * The single list is what makes extensions possible at all, so this is not a tidy-up ahead
 * of the feature, it is the feature's precondition.
 *
 * ## ⌘1–⌘5 cost the numeric paste chords
 *
 * ⌘1–⌘9 paste the Nth clip — Maccy parity (§7.4), switchable off via
 * `behavior.numericShortcutsEnabled` because those chords collide with the frontmost app's
 * own (#1392). Five tabs take five of the nine, and the tab chords win unconditionally:
 * a chord that means "narrow to Notes" in one place and "paste the fourth clip" in another
 * is the ambiguity this codebase refuses elsewhere, and a double-tapped ⌘1 falling through
 * to a paste would type into the frontmost app and hide the window.
 *
 * Numeric pasting therefore starts at [`NUMERIC_PASTE_FIRST_INDEX`], and the row hints are
 * drawn from the same constant — a row shows a ⌘<digit> only if that chord really pastes it.
 * A hint that lies is worse than no hint.
 */
import { numericShortcutIndex, type KeyEventLike } from './accelerator';

/**
 * The scopes, in tab order: the four filters over one list.
 *
 * `all` first because it is the surface and the others are filters on it.
 */
export const SCOPES = ['all', 'clips', 'apps', 'notes'] as const;

export type Scope = (typeof SCOPES)[number];

/**
 * The strip, in tab order, which is also chord order: ⌘1 to ⌘5.
 *
 * The scopes and then Ask. Ask is last, after the divider `ModeTabs` draws, because it is
 * the one tab that is not a filter over the list.
 */
export const TABS = [...SCOPES, 'ask'] as const;

/** What the window can be showing: one of the tabs. */
export type Mode = (typeof TABS)[number];

/** Every mode, for validating a mode name from outside (`requestedMode`). */
export const MODES: readonly Mode[] = TABS;

export const SCOPE_LABELS: Record<Scope, string> = {
  all: 'All',
  clips: 'Clips',
  // `apps` is labelled **Launcher**: "i also think the 'Apps' section should be 'Launcher'
  // or something, which would also show other things not only Apps." The id stays `apps`
  // because it is the wire vocabulary Rust sends in `surface:shown`, and renaming a
  // user-visible string must never be a protocol change.
  apps: 'Launcher',
  notes: 'Notes',
};

/** What each scope narrows to, one line, for the tab's tooltip. */
export const SCOPE_HINTS: Record<Scope, string> = {
  all: 'Everything you have kept, and everything you type finds',
  clips: 'Clipboard history only',
  apps: 'Applications and commands only',
  notes: 'Your notes only',
};

/** Every tab's label. The scopes' are `SCOPE_LABELS`, so the Tour and the strip agree. */
export const TAB_LABELS: Record<Mode, string> = { ...SCOPE_LABELS, ask: 'Ask' };

/** Every tab's tooltip line. */
export const TAB_HINTS: Record<Mode, string> = {
  ...SCOPE_HINTS,
  ask: 'Ask an AI anything, or about a clip, using your own key',
};

/**
 * The scope's own row type, or `null` for the mixed list.
 *
 * The bridge to `rows.ts`: a scope is a filter, and this is the filter's value. `all`
 * answering `null` rather than `'all'` is what lets `buildSections` treat "no filter" as a
 * different *shape* of answer rather than as a fourth case.
 */
export function scopeFilter(scope: Scope): 'clips' | 'notes' | 'apps' | null {
  return scope === 'all' ? null : scope;
}

/**
 * The first ⌘<digit> index that still pastes a clip.
 *
 * Derived from `TABS.length` rather than written as `5`, so adding a tab moves the
 * boundary and the row hints with it instead of leaving one digit meaning two things.
 */
export const NUMERIC_PASTE_FIRST_INDEX = TABS.length;

/** `⌘1` — the chord label a tab shows. Positional, so it cannot drift. */
export function tabChordLabel(mode: Mode): string {
  return `⌘${TABS.indexOf(mode) + 1}`;
}

/**
 * The tab a keystroke asks for, or `null`.
 *
 * Built on `numericShortcutIndex` rather than parsing the event again, so the tab chords
 * and the numeric paste chords cannot disagree about which modifiers count: ⇧⌘2 and ⌥⌘2 are
 * neither, and both features learn that from one place.
 */
export function modeForChord(event: KeyEventLike): Mode | null {
  const index = numericShortcutIndex(event);
  if (index === null) return null;
  return TABS[index] ?? null;
}

/**
 * The mode a `surface:shown` payload asks for, or `null` for "leave it alone".
 *
 * ⌥Space asks for Ask and ⌘⇧M asks for nothing, and a payload without a `mode` must not
 * reset the scope the user is in — pressing the clipboard's own hotkey should not throw away
 * a ⌘3 they just pressed.
 *
 * Takes `unknown` and validates rather than trusting the generated `SurfaceVisibilityPayload`:
 * its `mode` is an optional **`string`** (ts-rs cannot narrow a Rust `Option<String>`
 * further), so a backend one version ahead can name a mode this build cannot render.
 * Treating that as absent is what keeps such a payload from blanking the window. It also
 * means `main.tsx` can hand the `?mode=` query parameter to the same validator, so a dev
 * route and a hotkey agree about what a mode name is.
 */
export function requestedMode(payload: unknown): Mode | null {
  const mode = (payload as { readonly mode?: unknown } | null | undefined)?.mode;
  if (typeof mode !== 'string') return null;
  return MODES.includes(mode as Mode) ? (mode as Mode) : null;
}
