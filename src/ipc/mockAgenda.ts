/**
 * Calendar and Reminders for `npm run dev:web` and the tests (`src-tauri/src/agenda/`).
 *
 * A day in memory, on a clock stopped at **Tuesday 27 October 2026, 10:00** with a 12-hour clock —
 * the day the Rust corpora are written for — and a macOS that has never been asked. What the UI
 * can see of the Rust side, and what it refuses:
 *
 * - **The row is drawn from the text alone** (`agenda_preview`), and says the moment it resolved
 *   to. The phrases are the grammar's own; the harness reads the handful its scenarios type, and
 *   everything else is no row, as `meeting notes` and `remind me` are there. The Rust corpora are
 *   the specification.
 * - **↵ sends the text, never fields** (`agenda_run`): the reminder written is the one read out of
 *   the text here.
 * - **macOS is asked on the first ↵, once**; the answer is the test's to choose
 *   (`answerMockAgendaPrompt`). A no is said with the way to change it.
 * - **Reading as you type** (`agenda_peek`) answers only once access is granted, and never writes.
 * - **⌘Z** removes a new reminder within 30 seconds of the harness's own clock.
 */
import type { AgendaAccess } from '@dibs/api/generated/AgendaAccess';
import type { AgendaAccessReport } from '@dibs/api/generated/AgendaAccessReport';
import type { AgendaAnswer } from '@dibs/api/generated/AgendaAnswer';
import type { AgendaEntity } from '@dibs/api/generated/AgendaEntity';
import type { AgendaEventRow } from '@dibs/api/generated/AgendaEventRow';
import type { AgendaPreview } from '@dibs/api/generated/AgendaPreview';

/** Minutes since midnight on the stopped clock. */
const NOW = 10 * 60;
const TODAY = 'Tue 27 Oct';
const TOMORROW = 'Wed 28 Oct';
const UNDO_MS = 30_000;

interface MockEvent {
  readonly title: string;
  readonly day: 'today' | 'tomorrow';
  readonly start: number;
  readonly end: number;
  readonly calendar: string;
}

const EVENTS: readonly MockEvent[] = [
  { title: 'Standup', day: 'today', start: 11 * 60, end: 11 * 60 + 15, calendar: 'Work' },
  { title: 'Lunch with Sam', day: 'today', start: 12 * 60 + 30, end: 13 * 60 + 30, calendar: 'Home' },
  { title: '1:1 with Sam', day: 'today', start: 15 * 60, end: 15 * 60 + 30, calendar: 'Work' },
  { title: 'Planning', day: 'tomorrow', start: 9 * 60, end: 10 * 60, calendar: 'Work' },
];

interface State {
  access: Record<AgendaEntity, AgendaAccess>;
  answer: Record<AgendaEntity, boolean>;
  prompts: number;
  reminders: { id: string; title: string; when: string }[];
  undo: { token: string; id: string; at: number }[];
  sequence: number;
}

function fresh(): State {
  return {
    access: { events: 'notDetermined', reminders: 'notDetermined' },
    answer: { events: true, reminders: true },
    prompts: 0,
    reminders: [],
    undo: [],
    sequence: 0,
  };
}

let state: State = fresh();

/** For tests: never asked, nothing added. */
export function resetMockAgenda(): void {
  state = fresh();
}

/** For tests: what the user answers when macOS asks. */
export function answerMockAgendaPrompt(entity: AgendaEntity, yes: boolean): void {
  state.answer[entity] = yes;
}

/** For tests: access as System Settings has it now. */
export function setMockAgendaAccess(entity: AgendaEntity, access: AgendaAccess): void {
  state.access[entity] = access;
}

/** For tests: what the harness was asked and wrote. */
export function mockAgendaState(): { prompts: number; reminders: readonly { title: string; when: string }[] } {
  return { prompts: state.prompts, reminders: state.reminders.map(({ title, when }) => ({ title, when })) };
}

function clock(minutes: number): string {
  const h = Math.floor(minutes / 60) % 24;
  const m = minutes % 60;
  const shown = h % 12 === 0 ? 12 : h % 12;
  return `${shown}:${String(m).padStart(2, '0')} ${h < 12 ? 'AM' : 'PM'}`;
}

type Intent =
  | { kind: 'next' }
  | { kind: 'day'; day: 'today' | 'tomorrow' }
  | { kind: 'remind'; title: string; when: string };

const NEXT = ['next meeting', 'my next meeting', 'next event', 'next appointment', 'when is my next meeting', 'whens my next meeting', 'whats my next meeting'];
const TODAY_PHRASES = ['agenda', 'my agenda', 'todays agenda', 'agenda today', 'agenda for today', 'whats on today', 'todays schedule'];
const TOMORROW_PHRASES = ['tomorrow', 'tomorrows agenda', 'agenda tomorrow', 'agenda for tomorrow', 'whats on tomorrow', 'tomorrows schedule'];

/** The daytime reading of a bare hour on a 12-hour clock — the grammar's for a named day ahead. */
function hour24(hour: number, half: string | undefined): number | null {
  if (half === 'am') return hour >= 1 && hour <= 12 ? hour % 12 : null;
  if (half === 'pm') return hour >= 1 && hour <= 12 ? (hour % 12) + 12 : null;
  if (hour > 23) return null;
  if (hour === 0 || hour > 12) return hour;
  return hour >= 7 && hour <= 11 ? hour : hour === 12 ? 12 : hour + 12;
}

/** Every hour a clock can mean: a bare 1–12 is the morning's and the evening's (`grammar::readings`). */
function readings(hour: number, half: string | undefined): number[] {
  if (half === undefined && hour >= 1 && hour <= 12) return [hour % 12, (hour % 12) + 12];
  const one = hour24(hour, half);
  return one === null ? [] : [one];
}

/** `at …` as minutes since midnight: every reading, or the daytime one for a day named ahead. */
function at(text: string, ahead = false): number[] {
  const match = /^(\d{1,2})(?::(\d{2}))?\s?(am|pm)?$/.exec(text);
  if (!match) return [];
  const minute = Number(match[2] ?? '0');
  if (minute > 59) return [];
  const hours = ahead ? [hour24(Number(match[1]), match[3])].filter((h): h is number => h !== null) : readings(Number(match[1]), match[3]);
  return hours.map((hour) => hour * 60 + minute);
}

function within(text: string): number | null {
  const match = /^in (\d{1,4}) ?(m|min|mins|minute|minutes|h|hr|hrs|hour|hours)$/.exec(text);
  const minutes = match ? Number(match[1]) * (match[2]!.startsWith('h') ? 60 : 1) : text === 'in an hour' ? 60 : text === 'in half an hour' ? 30 : null;
  return minutes !== null && minutes >= 1 && minutes <= 7 * 24 * 60 ? minutes : null;
}

/** When, as the row says it — the subset of `agenda::grammar` the harness's scenarios type. A day
 * after today is its date, never "Tomorrow" (`agenda::on_day`). */
function when(text: string): string | null {
  const relative = within(text);
  if (relative !== null) {
    const moment = NOW + relative;
    const day = moment >= 24 * 60 ? `${TOMORROW}, ` : '';
    return relative <= 180 ? `In ${relative >= 60 && relative % 60 === 0 ? `${relative / 60} hour${relative === 60 ? '' : 's'}` : `${relative} minute${relative === 1 ? '' : 's'}`} · ${clock(moment % (24 * 60))}` : `${day || 'Today, '}${clock(moment % (24 * 60))}`;
  }
  if (text === 'today') return 'Today';
  if (text === 'tomorrow') return TOMORROW;
  const tomorrowAt = /^tomorrow at (.+)$/.exec(text);
  if (tomorrowAt) {
    const [minutes] = at(tomorrowAt[1]!, true);
    return minutes === undefined ? null : `${TOMORROW}, ${clock(minutes)}`;
  }
  const atOnly = /^at (.+)$/.exec(text);
  if (atOnly) {
    // The next time the clock reads it, today's or tomorrow's.
    const all = at(atOnly[1]!);
    const today = all.filter((minutes) => minutes > NOW).sort((a, b) => a - b)[0];
    if (today !== undefined) return `Today, ${clock(today)}`;
    const tomorrow = [...all].sort((a, b) => a - b)[0];
    return tomorrow === undefined ? null : `${TOMORROW}, ${clock(tomorrow)}`;
  }
  return null;
}

/** `agenda::grammar::parse`, for the phrases the harness's scenarios type. */
export function mockAgendaParse(text: string): Intent | null {
  const words = text.trim().split(/\s+/);
  const phrase = text.trim().toLowerCase().replace(/[’']/g, '').replace(/[?.!]+$/, '').replace(/\s+/g, ' ');
  if (NEXT.includes(phrase)) return { kind: 'next' };
  if (TODAY_PHRASES.includes(phrase)) return { kind: 'day', day: 'today' };
  if (TOMORROW_PHRASES.includes(phrase)) return { kind: 'day', day: 'tomorrow' };
  if (!phrase.startsWith('remind me ') || words.length < 4) return null;
  const rest = phrase.slice('remind me '.length);
  const typed = words.slice(2);
  if (rest.startsWith('to ')) {
    const body = typed.slice(1);
    for (let cut = 1; cut < body.length; cut += 1) {
      const said = when(body.slice(cut).join(' ').toLowerCase());
      if (said !== null) return { kind: 'remind', title: body.slice(0, cut).join(' '), when: said };
    }
    const title = body.join(' ');
    return /[\p{L}\p{N}]/u.test(title) ? { kind: 'remind', title, when: 'No date' } : null;
  }
  const to = typed.findIndex((w) => w.toLowerCase() === 'to');
  if (to < 1) return null;
  const said = when(typed.slice(0, to).join(' ').toLowerCase());
  const title = typed.slice(to + 1).join(' ');
  return said === null || !/[\p{L}\p{N}]/u.test(title) ? null : { kind: 'remind', title, when: said };
}

function entityOf(intent: Intent): AgendaEntity {
  return intent.kind === 'remind' ? 'reminders' : 'events';
}

function preview(text: string): AgendaPreview | null {
  const intent = mockAgendaParse(text);
  if (intent === null) return null;
  // The stamp Rust ties a row to (`PreviewStamp`); the mock reads the text again on ↵ either way.
  const base = { query: text.trim(), entity: entityOf(intent), writes: intent.kind === 'remind', stamp: { asOf: '2026-10-27T06:00:00Z', check: 'mock' } };
  switch (intent.kind) {
    case 'next':
      return { ...base, kind: 'next', title: 'Next meeting', when: `After ${clock(NOW)}` };
    case 'day':
      return { ...base, kind: 'day', title: intent.day === 'today' ? "Today's agenda" : "Tomorrow's agenda", when: intent.day === 'today' ? TODAY : TOMORROW };
    case 'remind':
      return { ...base, kind: 'remind', title: `Remind me: ${intent.title}`, when: intent.when };
  }
}

function row(event: MockEvent): AgendaEventRow {
  return {
    title: event.title,
    time: `${clock(event.start)} – ${clock(event.end)}`,
    calendar: event.calendar,
    location: null,
    now: event.day === 'today' && event.start <= NOW && event.end > NOW,
  };
}

function read(query: string, intent: Exclude<Intent, { kind: 'remind' }>): AgendaAnswer {
  if (intent.kind === 'next') {
    const today = EVENTS.filter((e) => e.day === 'today');
    const current = today.filter((e) => e.start <= NOW && e.end > NOW).map(row);
    const next = today.find((e) => e.start > NOW) ?? null;
    const minutes = next === null ? 0 : next.start - NOW;
    const when = next === null ? null : minutes <= 180 && minutes % 60 === 0 ? `In ${minutes / 60} hour${minutes === 60 ? '' : 's'} · ${clock(next.start)}` : minutes < 60 ? `In ${minutes} minutes · ${clock(next.start)}` : `Today, ${clock(next.start)}`;
    return { type: 'next', query, current, next: next === null ? null : row(next), when };
  }
  const events = EVENTS.filter((e) => e.day === intent.day).map(row);
  return { type: 'day', query, title: intent.day === 'today' ? `Today, ${TODAY}` : `Tomorrow, ${TOMORROW}`, events, more: 0 };
}

function needs(query: string, entity: AgendaEntity): AgendaAnswer {
  const what = entity === 'events' ? 'Calendars' : 'Reminders';
  return {
    type: 'needsAccess',
    query,
    entity,
    denied: true,
    restricted: false,
    message: `Dibs may not use ${what}. Turn it on in System Settings › Privacy & Security › ${what}.`,
  };
}

function run(text: string): AgendaAnswer {
  const intent = mockAgendaParse(text);
  if (intent === null) throw new Error('That is not something Dibs can ask the calendar.');
  const query = text.trim();
  const entity = entityOf(intent);
  if (state.access[entity] === 'notDetermined') {
    state.prompts += 1;
    state.access[entity] = state.answer[entity] ? 'fullAccess' : 'denied';
  }
  if (state.access[entity] !== 'fullAccess') return needs(query, entity);
  if (intent.kind !== 'remind') return read(query, intent);
  state.sequence += 1;
  const id = `mock-reminder-${state.sequence}`;
  const token = `mock-undo-${state.sequence}`;
  state.reminders.push({ id, title: intent.title, when: intent.when });
  state.undo.push({ token, id, at: Date.now() });
  return { type: 'added', query, title: intent.title, when: intent.when, undoToken: token, undoSeconds: 30 };
}

/** One `agenda_*` command, as `mock.ts`'s switch hands it over. */
export function mockAgenda(cmd: string, args: Record<string, unknown>, settings: { enabled: boolean; asYouType: boolean }): unknown {
  const text = String(args.text ?? '');
  switch (cmd) {
    case 'agenda_preview':
      return settings.enabled ? preview(text) : null;
    case 'agenda_run':
      if (!settings.enabled) throw new Error('Calendar and Reminders are switched off in Settings › Calendar & Reminders.');
      return run(text);
    case 'agenda_peek': {
      const intent = settings.enabled && settings.asYouType ? mockAgendaParse(text) : null;
      if (intent === null || intent.kind === 'remind' || state.access.events !== 'fullAccess') return null;
      return read(text.trim(), intent);
    }
    case 'agenda_undo': {
      const token = String(args.token ?? '');
      const at = state.undo.findIndex((u) => u.token === token);
      if (at < 0) throw new Error('There is nothing to undo.');
      const [entry] = state.undo.splice(at, 1);
      if (Date.now() - entry!.at > UNDO_MS) throw new Error('It is too late to undo that here — remove it in Reminders.');
      state.reminders = state.reminders.filter((r) => r.id !== entry!.id);
      return null;
    }
    case 'agenda_access': {
      const report: AgendaAccessReport = { events: state.access.events, reminders: state.access.reminders };
      return report;
    }
    default:
      throw new Error(`mock IPC: '${cmd}' is not an agenda command`);
  }
}
