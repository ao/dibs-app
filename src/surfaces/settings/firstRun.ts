/**
 * What a first run offers, as data: the clipboard, which is always on, and the switches for the
 * rest (spec 0.5.0 §6 item 5, "turn on what you use").
 *
 * A table, so adding a choice is one row and the card (`FirstRunChoices.tsx`) draws it with the
 * schema's own label and tooltip. The setter's type is [`FirstRunKey`], not `string`: the Tour must
 * never be able to write its own flag (`TourPane.tsx`'s NOTE — writing `general.showTourOnLaunch`
 * from the Tour disabled it twice), so the union is what stops the card being handed it.
 */
import { asInt, humanBytes, type SettingDef } from './schema';

/** The switches, in the order the card draws them. Each is a `bool` the schema ships. */
export const FIRST_RUN_KEYS = ['launcher.enabled', 'ai.enabled', 'files.enabled', 'stickies.enabled'] as const;

export type FirstRunKey = (typeof FIRST_RUN_KEYS)[number];

export function isFirstRunKey(key: string): key is FirstRunKey {
  return (FIRST_RUN_KEYS as readonly string[]).includes(key);
}

/** The defs to draw, in [`FIRST_RUN_KEYS`] order, skipping any the schema does not have. */
export function firstRunDefs(defs: readonly SettingDef[]): SettingDef[] {
  return FIRST_RUN_KEYS.flatMap((key) => defs.filter((def) => def.key === key));
}

/** The history's size cap — the one setting the clipboard's line states (spec §2: detail copy states the cap). */
const CAP_KEY = 'clipboard.maxTotalBytes';

/** Whether a password manager's copies are refused (`capture::secrecy`); on as shipped. */
const PASSWORD_MANAGERS_KEY = 'clipboard.ignorePasswordManagers';

/**
 * The clipboard's line: "Always on. Everything you copy, kept, except a password manager's
 * (Settings › Privacy › Never capture from password managers) — up to 2 GiB, then the oldest make
 * room, never one you pinned or put on a board." or "…, with no size limit." — from the cap's live
 * value, or the schema's default when it was never stored, so the figure is never one written here.
 * What makes room is the cap's own tooltip's rule (`clipboard.maxTotalBytes`).
 *
 * The caveat is the owner's (2026-11-05, the bug hunt's F4-4): "Everything you copy, kept" is not
 * true while a password manager's copies are refused, which they are as shipped. Drawn while that
 * switch is on, naming it by the schema's own section and label, as Ask's line names its switch;
 * left out once it is off, when those copies are kept like any other.
 *
 * `null` while the cap is not known — the Tour paints before Settings' schema answers, and stays if
 * it cannot be read — rather than "no size limit", which would be a claim about it; and `null`
 * while the switch is on but the schema does not say where it is, since the line would claim more
 * than Dibs keeps or name no place.
 */
export function clipboardLine(values: Readonly<Record<string, unknown>>, defs: readonly SettingDef[]): string | null {
  const shipped = defs.find((def) => def.key === CAP_KEY)?.default;
  const cap = asInt(values[CAP_KEY] ?? shipped, -1);
  if (cap < 0) return null;
  const managers = defs.find((def) => def.key === PASSWORD_MANAGERS_KEY);
  const refused = (values[PASSWORD_MANAGERS_KEY] ?? managers?.default) !== false;
  if (refused && managers === undefined) return null;
  const kept =
    refused && managers !== undefined
      ? `Everything you copy, kept, except a password manager's (Settings › ${managers.section} › ${managers.label})`
      : 'Everything you copy, kept';
  return cap > 0
    ? `Always on. ${kept} — up to ${humanBytes(cap)}, then the oldest make room, never one you pinned or put on a board.`
    : `Always on. ${kept}, with no size limit.`;
}

/** Whether Ask keeps its conversations (`ai::keep_history`): on as shipped. */
const KEEP_KEY = 'ai.keepConversationHistory';

/**
 * The line under Ask AI's switch: what Ask keeps, where, and the setting that stops it — "With Ask
 * on, each question, what you attached to it, and its answer are kept on this Mac, never synced, so
 * ⌘Y in Ask can find and resume them. To keep none, turn off Settings › Ask › Keep conversation
 * history." The attachments too, as `ai::kept` keeps them (the bug hunt), and "›" as the Ask
 * switch's own tooltip above it writes a place in Settings. The card names
 * what Dibs keeps (spec 0.5.0 §6 item 5), and a fresh install keeps these the moment Ask is on.
 * The section and label are the schema's, so the place named is the one the hub shows.
 *
 * `null` while keeping is off (the line would claim a keeping that does not happen), or for a
 * schema without the setting. The value is the stored one, or the schema's default.
 */
export function askKeepsLine(values: Readonly<Record<string, unknown>>, defs: readonly SettingDef[]): string | null {
  const def = defs.find((d) => d.key === KEEP_KEY);
  if (def === undefined || (values[KEEP_KEY] ?? def.default) !== true) return null;
  return (
    'With Ask on, each question, what you attached to it, and its answer are kept on this Mac, never ' +
    `synced, so ⌘Y in Ask can find and resume them. To keep none, turn off Settings › ${def.section} › ${def.label}.`
  );
}
