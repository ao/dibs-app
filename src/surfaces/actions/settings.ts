/**
 * The settings the ⌘K panel and the stack bindings read.
 *
 * AGENTS.md rule 7: a preference is an entry in
 * `src-tauri/src/settings/schema.rs`, never a constant in a component. None of
 * the stack keys exist there yet — P3 is the first stream to need them — so they
 * are named here in one place, read defensively, and listed in the stream report
 * for the orchestrator to append. When they land, this file needs no edit: the
 * fallback simply stops being used.
 *
 * The bindings themselves are deliberate (spec §9) and the *defaults* are the
 * part that matters:
 *
 * - `⇥` marks. One key, on the home row of the panel, because marking happens
 *   many times per stack.
 * - `⌥⌘V` joins with a separator.
 * - `⌘⇧V` pastes the next item — **not `⌘V`**. Grabbing the system paste key
 *   app-wide is invasive and fails in ways users blame on the OS; one extra
 *   modifier buys never being the reason someone's `⌘V` feels broken.
 * - `⌘K` opens (and closes) this panel. In-panel rather than a global hotkey,
 *   for exactly the same reason: `⌘K` is already Slack's quick switcher, VS
 *   Code's chord prefix and every browser's search bar. Taking it globally would
 *   break all three. A user who wants it globally binds
 *   `hotkey.surface.actions`, which ships empty.
 */

/** Keys, so a rename is one edit and a grep finds every reader. */
export const ACTION_SETTINGS = {
  /** Hotkey. Opens the panel from a surface, and closes it from inside. */
  toggle: 'hotkey.actions',
  /** Hotkey. `⇥` — mark the selected clip. */
  mark: 'hotkey.stack.mark',
  /** Hotkey. `⌥⌘V` — join the stack with the separator. */
  join: 'hotkey.stack.join',
  /** Hotkey. `⌘⇧V` — paste the next item in the stack. */
  pasteNext: 'hotkey.stack.pasteNext',
  /** Text. Escapes are interpreted — see `stacks.rs::unescape_separator`. */
  joinSeparator: 'stacks.joinSeparator',
  /** Bool. Shared with the clipboard panel. */
  showFooter: 'appearance.showFooter',
  /** Bool. Shared with the clipboard panel. */
  highlightMatches: 'appearance.highlightMatches',
  /** Colour. Shared with the clipboard panel. */
  highlightColor: 'appearance.highlightColor',
  /** Bool. When off, running an action copies instead of pasting. */
  pasteAutomatically: 'behavior.pasteAutomatically',
} as const;

/**
 * Values used until `get_settings` answers, and for keys the running backend has
 * never heard of.
 *
 * Nothing here is a product decision that lives only here: the four `hotkey.*`
 * entries and `stacks.joinSeparator` are the schema entries being requested,
 * with these exact defaults.
 */
export const ACTION_SETTING_FALLBACKS: Record<string, string | boolean> = {
  [ACTION_SETTINGS.toggle]: 'CmdOrCtrl+K',
  [ACTION_SETTINGS.mark]: 'Tab',
  [ACTION_SETTINGS.join]: 'Alt+CmdOrCtrl+V',
  [ACTION_SETTINGS.pasteNext]: 'CmdOrCtrl+Shift+V',
  // Two characters, `\` and `n`: a single-line text field cannot hold a real
  // newline, so the separator is unescaped on read.
  [ACTION_SETTINGS.joinSeparator]: '\\n',
  [ACTION_SETTINGS.showFooter]: true,
  [ACTION_SETTINGS.highlightMatches]: true,
  [ACTION_SETTINGS.highlightColor]: '',
  [ACTION_SETTINGS.pasteAutomatically]: true,
};

/**
 * Read a string setting.
 *
 * Coerces rather than casts: settings round-trip through JSON and a hand-edited
 * `settings.json` can hold a number where an accelerator belongs. A mistyped
 * preference must not blank a keybinding.
 */
export function stringSetting(raw: Readonly<Record<string, unknown>>, key: string): string {
  const value = raw[key];
  if (typeof value === 'string') return value;
  const fallback = ACTION_SETTING_FALLBACKS[key];
  return typeof fallback === 'string' ? fallback : '';
}

export function boolSetting(raw: Readonly<Record<string, unknown>>, key: string): boolean {
  const value = raw[key];
  if (typeof value === 'boolean') return value;
  if (value === 'true') return true;
  if (value === 'false') return false;
  return Boolean(ACTION_SETTING_FALLBACKS[key]);
}

/** Every fallback, as the state to render before the backend answers. */
export function defaultActionSettings(): Record<string, unknown> {
  return { ...ACTION_SETTING_FALLBACKS };
}

/**
 * The join separator, with escapes interpreted.
 *
 * Mirrors `unescape_separator` in `src-tauri/src/stacks.rs` — the same reason
 * that function exists: a `SettingKind::Text` field is single-line, so "one
 * item per line" can only be typed as `\n`. An unrecognised escape keeps its
 * backslash rather than silently vanishing.
 */
export function joinSeparator(raw: Readonly<Record<string, unknown>>): string {
  const configured = stringSetting(raw, ACTION_SETTINGS.joinSeparator);
  let out = '';
  for (let i = 0; i < configured.length; i += 1) {
    const ch = configured[i];
    if (ch !== '\\') {
      out += ch;
      continue;
    }
    const next = configured[i + 1];
    i += 1;
    switch (next) {
      case 'n':
        out += '\n';
        break;
      case 't':
        out += '\t';
        break;
      case 'r':
        out += '\r';
        break;
      case '\\':
        out += '\\';
        break;
      case undefined:
        // Trailing lone backslash: keep it rather than eat it.
        out += '\\';
        break;
      default:
        out += `\\${next}`;
    }
  }
  return out;
}
