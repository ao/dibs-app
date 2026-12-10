/**
 * Where Shortcuts and the calendar go in All's list — pure, so the order is a test.
 *
 * `rows.ts` builds All's sections from what the searches found and `scopes.ts` arranges them for
 * the field's prefix and chip; these two features add their sections to *that* answer rather than
 * to `buildSections`, so the order every other section keeps — and its tests — stay as they are.
 *
 * - **The calendar row goes under the answer**, or first when there is none. It is a statement
 *   of what the text means (`remind me at 5 to call Sam` *is* a reminder), like the answer, and a
 *   row that says the moment it resolved to is worth seeing before the clips that mention it.
 *   **It does not always take the cursor** ([`agendaTakesTheCursor`]): first in the list is where
 *   it is seen, not where ↵ goes.
 * - **Shortcuts go beside the Mac's commands**: after the commands or System Settings (whichever
 *   comes last) when there are some, else after the applications, else just before the Ask row —
 *   which stays last, as everywhere in All.
 * - **Never on the Help sheet** (`?`), which lists prefixes and nothing else.
 */
import type { AgendaPreview } from '../agenda/agendaIpc';
import type { ShortcutRow, ShortcutsStatus } from './shortcutsIpc';

/** A shortcut, as a row of All's list. */
export interface ShortcutRowItem {
  readonly type: 'shortcut';
  readonly id: string;
  readonly shortcut: ShortcutRow;
}

/** The calendar's row: what ↵ will read or write, and when. */
export interface AgendaRowItem {
  readonly type: 'agenda';
  readonly id: string;
  readonly agenda: AgendaPreview;
}

/**
 * A row's id is unique across the whole flattened list (`rows.ts`), so each feature's ids carry
 * its own prefix: a shortcut's identifier and a clip's id never meet.
 */
export function shortcutRowItem(shortcut: ShortcutRow): ShortcutRowItem {
  return { type: 'shortcut', id: `shortcut:${shortcut.id}`, shortcut };
}

/** Keyed by the text it reads as well as its kind: `@calendar` lists today's and tomorrow's agenda together. */
export function agendaRowItem(agenda: AgendaPreview): AgendaRowItem {
  return { type: 'agenda', id: `agenda:${agenda.kind}:${agenda.query}`, agenda };
}

/** The least a section needs to be placed. */
export interface Placeable {
  readonly id: string;
}

/** All's Shortcuts section, or `null` for no rows. */
export function shortcutsSection(rows: readonly ShortcutRow[]) {
  return rows.length === 0 ? null : { id: 'shortcuts' as const, title: 'Shortcuts', rows: rows.map(shortcutRowItem) };
}

/** All's calendar section, or `null` when the text is not a calendar question. */
export function agendaSection(preview: AgendaPreview | null) {
  if (preview === null) return null;
  return { id: 'agenda' as const, title: preview.kind === 'remind' ? 'Reminders' : 'Calendar', rows: [agendaRowItem(preview)] };
}

/**
 * Why `@shortcuts` shows no rows, when it is not that nothing matched — or `null` for the plain
 * "Nothing in Shortcuts". The chip is offered whatever the state (`prefix.ts`'s
 * `REGISTERED_SCOPES`), so what it shows has to be the truth about it (§1.1):
 *
 * - switched off: where to switch it on;
 * - no listing has worked yet and the last one failed: the tool's own words (`ShortcutsStatus.error`);
 * - the first listing still running: that it is.
 *
 * A failure *after* a listing that worked keeps the library it had (`catalog.rs`), so an empty
 * answer then is the query's, and says so plainly.
 */
export function shortcutsScopeNote(enabled: boolean, status: ShortcutsStatus | null): string | null {
  if (!enabled) return 'Shortcuts are switched off in Settings › Shortcuts';
  if (status === null || status.count > 0) return null;
  if (status.unlisted && status.error !== null) return status.error;
  if (status.unlisted) return 'Listing your shortcuts…';
  return null;
}

/** Why `@calendar` shows no rows: switched off, or `null` for the plain line. */
export function calendarScopeNote(enabled: boolean): string | null {
  return enabled ? null : 'Calendar & Reminders are switched off in Settings › Calendar & Reminders';
}

/** `sections`, with the calendar's and the Shortcuts' sections where they belong. */
export function placeMiniApps<S extends Placeable>(sections: readonly S[], calendar: S | null, shortcuts: S | null): S[] {
  const out = [...sections];
  if (out.some((section) => section.id === 'help')) return out;
  if (calendar !== null) {
    const answer = out.findIndex((section) => section.id === 'calc');
    out.splice(answer + 1, 0, calendar);
  }
  if (shortcuts !== null) {
    const after = (id: string) => out.findIndex((section) => section.id === id);
    // After the commands or System Settings, whichever comes last (`settingsPanes/`).
    const commands = Math.max(after('commands'), after('sysPanes'));
    const apps = after('apps');
    // Before the Ask row only when it is last — not when `? ` forced it first (`fieldIntent.ts`).
    const askLast = out.length > 0 && out[out.length - 1]!.id === 'ask';
    const at = commands >= 0 ? commands + 1 : apps >= 0 ? apps + 1 : askLast ? out.length - 1 : out.length;
    out.splice(at, 0, shortcuts);
  }
  return out;
}

/**
 * Whether the calendar's row, first in the list, is where a cursor nobody moved starts — or whether
 * that is the first clip below it, as the answer row gives way (`answerTakesTheCursor`).
 *
 * Copied "See you tomorrow", typed `tomorrow` and pressed ↵: that is a paste, and it read the
 * calendar instead — on a first use, behind macOS's permission prompt (bug hunt 030, I3). So the
 * row leads only for **a calendar command nobody types as a search**: `remind me …`, the next
 * meeting, `what's on …`, `add … to my calendar` — or anything under the `@calendar` chip, where
 * the user said which they meant. A bare `tomorrow` or `agenda` leads only when no clip matches.
 */
export function agendaTakesTheCursor(preview: AgendaPreview, underCalendarChip: boolean): boolean {
  if (underCalendarChip) return true;
  if (preview.kind === 'remind' || preview.kind === 'next') return true;
  const phrase = preview.query.trim().toLowerCase().replace(/[’']/g, '');
  return /^(whats|what is) on\b/u.test(phrase) || /^add .+ to my calendar$/u.test(phrase);
}
