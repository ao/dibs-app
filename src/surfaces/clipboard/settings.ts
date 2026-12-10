/**
 * The settings this surface reads, and the fallbacks it uses when the backend
 * has not answered yet.
 *
 * Nothing here is a *product* default: every value below mirrors an entry in
 * `src-tauri/src/settings/schema.rs`, which is the single source of truth
 * (AGENTS rule 7 — "adding a preference means appending to schema.rs, never
 * hardcoding a value in a component"). The map exists because `get_settings`
 * is async and because a key the running backend has never heard of must
 * degrade to something sane rather than to `undefined` halfway down a render.
 *
 * The keys marked ✗ below are **read but not yet declared** in schema.rs.
 * They are the parity-matrix rows this surface implements that the schema has
 * not caught up with; the orchestrator has to append them (see the stream
 * report). Reading them defensively means they light up the moment they land,
 * with no change here.
 */
import { isClipSort, isSearchMode, type ClipSort, type SearchMode } from './search';

export const CLIPBOARD_SETTING_FALLBACKS = {
  // ✔ declared in schema.rs
  'clipboard.searchMode': 'fuzzy',
  'clipboard.sortBy': 'firstCopiedAt',
  /** Unlimited, matching `schema.rs` — `useClips` reads 0 as "fetch `MAX_FETCH`". */
  'clipboard.historySize': 0,
  'appearance.previewWidth': 400,
  /** One dial for text size; the row height follows it. See `textMetrics`. */
  'appearance.textSize': 15,
  'appearance.showApplicationIcons': false,
  'appearance.showFooter': true,
  'appearance.highlightMatches': true,
  'appearance.highlightColor': '',
  'behavior.numericShortcutsEnabled': true,
  'behavior.pasteAutomatically': true,
  'hotkey.pin': 'Alt+P',
  'hotkey.delete': 'Alt+Backspace',
  // ⌘Y, matching `schema.rs`. It was ⌃Space, which macOS claims for switching input
  // sources — so the panel never saw the key and the preview looked like a missing feature.
  'hotkey.togglePreview': 'CmdOrCtrl+Y',
  /** DIBS-M55: how long ⌘Z can put a deleted clip back. The Clear sheet states it. */
  'clipboard.keepDeletedForDays': 7,
  /** Currency and weather answers, off as shipped; the answer row offers to turn them on. */
  'answers.live': false,
  /** The tab strip, off as shipped: the field's chip names the scope (`prefix.ts`). */
  'ui.showTabs': false,
  /** `!` commands, off as shipped; the `!` chip offers to turn them on (`shell/useShell.ts`). */
  'shell.enabled': false,
  /** How long a command may run before it is stopped; the running row counts down to it. */
  'shell.timeoutSecs': 120,

  // ✗ not in schema.rs yet — §7.4 names all four as shipped defaults.
  /** "Show search field": always / during search in Maccy; a bool here. */
  'appearance.showSearch': true,
  /** "Show title before search field". */
  'appearance.showTitle': true,
  /** Parity: highlight matches bold / italic / underline / colour. */
  'appearance.highlightStyle': 'bold',
  /** Parity: show special symbols (⏎ ⇥) in list rows. */
  'appearance.showSpecialSymbols': true,
  /** Maccy #307 — the pinned section's own height budget, in rows. */
  'appearance.pinnedSectionMaxRows': 6,
  /**
   * The preview pane opens by itself.
   *
   * **true**, matching `schema.rs`. It read `false` here, which was a divergence rather than
   * a preference: this table is the fallback for a key the running backend has not answered
   * for, so a value disagreeing with the schema makes the app behave one way against the real
   * backend and another in the browser harness.
   *
   * It matters more now that `All` is the default view: the pane is how you tell two similar
   * clips apart without pasting either, and a pane nobody knows to press a chord for is a
   * pane that does not exist.
   */
  'appearance.previewAutoOpen': true,
  /**
   * Name (or rename) the selected clip.
   *
   * A sibling of `hotkey.pin`, and bound in the same ⌥<letter> space for the
   * same reason: pin and name are the two things you do *to* a clip rather than
   * with it. It costs ⌥N as a pin alias exactly as `hotkey.pin` costs ⌥P, and
   * rebinding it gets the alias back — the panel checks configured chords before
   * the alias scan, so whichever letter this holds is the one that is spent.
   */
  // ⌥R, not ⌥N. ⌥N is the tilde **dead key** on the US macOS layout: the input method
  // takes the press to await the character it will combine with, and the webview may never
  // receive a `keydown` at all — so the shortcut simply did nothing. ⌥P (π) is not a dead
  // key, which is why pinning worked beside it and the difference looked arbitrary.
  'hotkey.rename': 'Alt+R',
  /**
   * Hide the selected clip's contents, or show them again.
   *
   * The third thing you do *to* a clip rather than with it, so it sits in the same
   * ⌥<letter> space as pin and name and costs ⌥S as a pin alias on the same terms.
   *
   * ⌥S rather than ⌥H: H is a likelier alias letter, and ⌥H is macOS's own
   * Hide-Application chord in enough apps to be a surprise. S is also not one of the five
   * dead keys (⌥E ⌥I ⌥U ⌥N ⌥`) — it produces ß, which the panel never sees because it
   * matches on `event.code`.
   */
  'hotkey.secret': 'Alt+S',
  /**
   * Open Ask from inside the window.
   *
   * ⌥Space is the *global* hotkey and stays global. This is the in-window door, which the
   * single-surface redesign removed along with Ask's tab and never replaced: "there should
   * be a shortcut/hotkey shown to 'Ask AI' directly from the main Dibs Window.. right now
   * you can only get to it from the alt+space hotkey."
   *
   * A second door to the Ask tab, which ⌘5 is the first: ⌘1–⌘5 are the tabs and ⌘6 onwards
   * pastes the nth clip. Kept because it predates the tab and someone may rely on it.
   */
  'hotkey.ask': 'CmdOrCtrl+Shift+A',
  /**
   * ✔ declared in schema.rs — ⌥↵ opens "Paste table as…" on the selected clip: ↵ pastes, ⌘⇧↵
   * pastes plain, ⌥↵ pastes as something else.
   */
  'hotkey.pasteAs': 'Alt+Enter',
  /**
   * ✔ declared in schema.rs — the Ask AI master switch, **off**. The fallback matters more
   * here than anywhere else in this table: it is what the panel believes before
   * `get_settings` answers, and a `true` would draw "⌘⇧A ask AI" for a frame on an install
   * that never turned AI on. `settingsFallbacks.test.ts` pins it to the schema's default.
   */
  'ai.enabled': false,
  /** ✔ declared in schema.rs — the "by meaning" group in All (`useMeaning`). On, as shipped. */
  'recall.semantic': true,
  /** ✔ declared in schema.rs — ⌘O, *Open where I copied this* (`recall/back.rs`). */
  'hotkey.openSource': 'CmdOrCtrl+O',
  /** ✔ declared in schema.rs — Apple Shortcuts in the field (`shortcuts/`). On, as shipped. */
  'shortcuts.enabled': true,
  /** ✔ declared in schema.rs — the calendar's rows (`agenda/`). On, as shipped: nothing is read until ↵. */
  'agenda.enabled': true,
  /** ✔ declared in schema.rs — read the calendar as you type, once allowed. Off, as shipped. */
  'agenda.readAsYouType': false,
  /** ✔ declared in schema.rs — a clip's "Add to board…" without → or ⌘K (`boards/`). Unbound, as shipped. */
  'hotkey.addToBoard': '',
  /** ✔ declared in schema.rs — System Settings' panes in the field (`settingsPanes/`). On, as shipped. */
  'launcher.systemSettings': true,
  /** ✔ declared in schema.rs — apps in All, ⌘3 and ⌘K, and in the field's placeholder. On, as shipped. */
  'launcher.enabled': true,
  /** ✔ declared in schema.rs — `/` and `~` find files (`prefix.ts`'s `routeField`). On, as shipped. */
  'files.enabled': true,
  /** ✔ declared in schema.rs — every door that makes a sticky (`stickies/`). On, as shipped. */
  'stickies.enabled': true,
} as const satisfies Record<string, string | number | boolean>;

export type ClipboardSettingKey = keyof typeof CLIPBOARD_SETTING_FALLBACKS;

/** A settings map as `get_settings` returns it, plus typed readers. */
export interface SettingsView {
  readonly raw: Readonly<Record<string, unknown>>;
  bool(key: ClipboardSettingKey): boolean;
  int(key: ClipboardSettingKey): number;
  str(key: ClipboardSettingKey): string;
  /** `clipboard.searchMode`, validated — an unknown mode falls back to fuzzy. */
  searchMode(): SearchMode;
  /** `clipboard.sortBy`, validated — an unknown value falls back to the schema default. */
  sortBy(): ClipSort;
  /** Which text styles mark a match, from `appearance.highlightStyle`. */
  highlightStyles(): HighlightStyle[];
}

export type HighlightStyle = 'bold' | 'italic' | 'underline' | 'color';

const HIGHLIGHT_STYLES: readonly HighlightStyle[] = ['bold', 'italic', 'underline', 'color'];

function fallback(key: ClipboardSettingKey): string | number | boolean {
  return CLIPBOARD_SETTING_FALLBACKS[key];
}

/**
 * Wrap a raw settings map.
 *
 * Coercion is deliberate rather than a cast: the map is JSON, and a reader must
 * not blank the panel over a value of the wrong shape. Rust's `get_settings` no
 * longer sends one for a bool — `Settings::effective` reports a bool override
 * that is not a bool as its default, because that is what Rust honours — so the
 * string branches below matter only to a double that passes values through.
 */
export function settingsView(raw: Readonly<Record<string, unknown>>): SettingsView {
  // Declared as closures rather than `this`-using methods so the view can be
  // destructured at a call site without silently losing its receiver.
  const bool = (key: ClipboardSettingKey): boolean => {
    const value = raw[key];
    if (typeof value === 'boolean') return value;
    if (value === 'true') return true;
    if (value === 'false') return false;
    return Boolean(fallback(key));
  };

  const int = (key: ClipboardSettingKey): number => {
    const value = raw[key];
    const n = typeof value === 'number' ? value : Number(value);
    return Number.isFinite(n) ? Math.trunc(n) : Number(fallback(key));
  };

  const str = (key: ClipboardSettingKey): string => {
    const value = raw[key];
    return typeof value === 'string' ? value : String(fallback(key));
  };

  const searchMode = (): SearchMode => {
    const value = raw['clipboard.searchMode'];
    return isSearchMode(value) ? value : 'fuzzy';
  };

  const sortBy = (): ClipSort => {
    const value = raw['clipboard.sortBy'];
    return isClipSort(value) ? value : 'firstCopiedAt';
  };

  const highlightStyles = (): HighlightStyle[] => {
    if (!bool('appearance.highlightMatches')) return [];
    const configured = raw['appearance.highlightStyle'];
    // Tolerates both shapes the schema might land as: an Enum ("bold") and a
    // StringList (["bold", "underline"]), since more than one style at once is
    // what Maccy actually allows.
    const tokens = Array.isArray(configured)
      ? configured.map(String)
      : String(configured ?? fallback('appearance.highlightStyle')).split(/[\s,+]+/);
    const styles = tokens
      .map((t) => t.trim().toLowerCase())
      .filter((t): t is HighlightStyle => (HIGHLIGHT_STYLES as readonly string[]).includes(t));
    return styles.length > 0 ? styles : ['bold'];
  };

  return { raw, bool, int, str, searchMode, sortBy, highlightStyles };
}

/** Every fallback, as the starting state before `get_settings` resolves. */
export function defaultSettingsMap(): Record<string, unknown> {
  return { ...CLIPBOARD_SETTING_FALLBACKS };
}
