/**
 * Calendar and Reminders' calls into the core (`src-tauri/src/agenda/commands.rs`).
 *
 * **Every call sends the field's text, never a reminder's fields** — the title and the moment are
 * read out of the text in Rust when ↵ is pressed (`agenda`'s module docs), at the instant the row
 * was drawn: ↵ hands back the row's `stamp`, which Rust made and checks. The locale and the
 * clock style go with it, as they do for the answers row (`useAnswer.clockAndLocale`): they decide
 * whether a bare `5` is five in the afternoon or five in the morning.
 */
import type { AgendaAccess } from '@dibs/api/generated/AgendaAccess';
import type { AgendaAccessReport } from '@dibs/api/generated/AgendaAccessReport';
import type { AgendaAnswer } from '@dibs/api/generated/AgendaAnswer';
import type { AgendaEntity } from '@dibs/api/generated/AgendaEntity';
import type { AgendaEventRow } from '@dibs/api/generated/AgendaEventRow';
import type { AgendaPreview } from '@dibs/api/generated/AgendaPreview';
import { invoke } from '../../../ipc/client';
import { clockAndLocale } from '../useAnswer';

export type { AgendaAccess, AgendaAccessReport, AgendaAnswer, AgendaEntity, AgendaEventRow, AgendaPreview };

/** The row for `text`, or `null`. No EventKit: the grammar and the clock. */
export function agendaPreview(text: string): Promise<AgendaPreview | null> {
  return invoke<AgendaPreview | null>('agenda_preview', { text, ...clockAndLocale() }).then((row) => row ?? null);
}

/**
 * ↵ on a row: Rust reads the row's text as the row read it — at the instant in its `stamp` — asks
 * macOS the first time, and reads or writes. So ↵ acts on the moment the row said, even when the
 * clock has passed midnight or the hour since (`agenda::Agenda::run_previewed`).
 */
export function agendaRun(row: AgendaPreview): Promise<AgendaAnswer> {
  return invoke<AgendaAnswer>('agenda_run', { text: row.query, stamp: row.stamp, ...clockAndLocale() });
}

/** A read as you type — `null` unless `agenda.readAsYouType` is on and access was granted. */
export function agendaPeek(text: string): Promise<AgendaAnswer | null> {
  return invoke<AgendaAnswer | null>('agenda_peek', { text, ...clockAndLocale() }).then((answer) => answer ?? null);
}

/** ⌘Z on a reminder just added. */
export function agendaUndo(token: string): Promise<void> {
  return invoke<void>('agenda_undo', { token });
}

/** What macOS says about Calendars and Reminders, for the Permissions pane. Never asks. */
export function agendaAccess(): Promise<AgendaAccessReport> {
  return invoke<AgendaAccessReport>('agenda_access');
}

/** System Settings › Privacy & Security, at Calendars or Reminders — `open_privacy_pane`'s enum. */
export function openAgendaPrivacy(entity: AgendaEntity): Promise<void> {
  return invoke<void>('open_privacy_pane', { pane: entity === 'events' ? 'calendars' : 'reminders' });
}
