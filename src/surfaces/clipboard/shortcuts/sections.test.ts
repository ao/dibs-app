/**
 * Where the calendar's and the Shortcuts' sections go in All. The order is the specification; each
 * test says what a wrong one would cost the user.
 */
import { describe, expect, it } from 'vitest';
import type { AgendaPreview } from '../agenda/agendaIpc';
import { agendaRowItem, agendaSection, calendarScopeNote, placeMiniApps, shortcutRowItem, shortcutsScopeNote, shortcutsSection } from './sections';

const s = (id: string) => ({ id, title: id, rows: [] as unknown[] });
const ids = (sections: readonly { id: string }[]) => sections.map((x) => x.id);

const REMIND: AgendaPreview = {
  query: 'remind me at 5 to call Sam',
  kind: 'remind',
  title: 'Remind me: call Sam',
  when: 'Today, 5:00 PM',
  entity: 'reminders',
  writes: true,
  stamp: { asOf: '2026-10-27T06:00:00Z', check: 'test' },
};

describe('placeMiniApps', () => {
  it('puts the calendar under the answer, because both say what the text means', () => {
    expect(ids(placeMiniApps([s('calc'), s('clips'), s('ask')], s('agenda'), null))).toEqual(['calc', 'agenda', 'clips', 'ask']);
  });

  it('puts the calendar first when there is no answer, above the clips that merely mention it', () => {
    expect(ids(placeMiniApps([s('clips'), s('notes'), s('ask')], s('agenda'), null))).toEqual(['agenda', 'clips', 'notes', 'ask']);
  });

  it('puts the shortcuts beside the commands, then the applications, else before the Ask row', () => {
    expect(ids(placeMiniApps([s('apps'), s('commands'), s('clips'), s('ask')], null, s('shortcuts')))).toEqual([
      'apps',
      'commands',
      'shortcuts',
      'clips',
      'ask',
    ]);
    expect(ids(placeMiniApps([s('clips'), s('apps'), s('ask')], null, s('shortcuts')))).toEqual(['clips', 'apps', 'shortcuts', 'ask']);
    expect(ids(placeMiniApps([s('clips'), s('ask')], null, s('shortcuts')))).toEqual(['clips', 'shortcuts', 'ask']);
    expect(ids(placeMiniApps([s('clips')], null, s('shortcuts')))).toEqual(['clips', 'shortcuts']);
  });

  it('keeps a forced Ask row first: `? ` put it there, and nothing slides in front of it', () => {
    expect(ids(placeMiniApps([s('ask'), s('clips')], null, s('shortcuts')))).toEqual(['ask', 'clips', 'shortcuts']);
  });

  it('adds nothing to the Help sheet, which lists prefixes and nothing else', () => {
    expect(ids(placeMiniApps([s('help')], s('agenda'), s('shortcuts')))).toEqual(['help']);
  });

  it('changes nothing when neither feature has a row', () => {
    const sections = [s('calc'), s('clips'), s('ask')];
    expect(ids(placeMiniApps(sections, null, null))).toEqual(ids(sections));
  });
});

describe('the rows', () => {
  it('carry ids no clip, note or application can share, so one flattened list has no two rows of one identity', () => {
    const shortcut = shortcutRowItem({ id: '6BD27B46-3F85-4A42-B8B1-04781446C6A7', name: 'Translate', input: null });
    expect(shortcut.id).toBe('shortcut:6BD27B46-3F85-4A42-B8B1-04781446C6A7');
    expect(agendaRowItem(REMIND).id).toBe('agenda:remind:remind me at 5 to call Sam');
    // `@calendar` lists today's and tomorrow's agenda at once: two rows of one kind, two ids.
    const today = agendaRowItem({ ...REMIND, kind: 'day', query: 'agenda' });
    const tomorrow = agendaRowItem({ ...REMIND, kind: 'day', query: 'tomorrow' });
    expect(today.id).not.toBe(tomorrow.id);
  });

  it('draw no section at all for no rows — an empty header is a control that shows nothing', () => {
    expect(shortcutsSection([])).toBeNull();
    expect(agendaSection(null)).toBeNull();
  });

  it('title a reminder "Reminders" and a read "Calendar", which is where ↵ will act', () => {
    expect(agendaSection(REMIND)!.title).toBe('Reminders');
    expect(agendaSection({ ...REMIND, kind: 'day', title: "Today's agenda", entity: 'events', writes: false })!.title).toBe('Calendar');
  });
});

describe('why an empty @shortcuts or @calendar is empty', () => {
  const status = { enabled: true, count: 0, refreshing: false, unlisted: false, error: null as string | null };

  it('says the feature is off, before anything the library says', () => {
    expect(shortcutsScopeNote(false, { ...status, count: 4 })).toBe('Shortcuts are switched off in Settings › Shortcuts');
    expect(calendarScopeNote(false)).toBe('Calendar & Reminders are switched off in Settings › Calendar & Reminders');
    expect(calendarScopeNote(true)).toBeNull();
  });

  it('says a first listing that failed in the tool’s words, and one still running as running', () => {
    expect(shortcutsScopeNote(true, { ...status, unlisted: true, error: 'Shortcuts could not list your shortcuts (boom).' })).toBe(
      'Shortcuts could not list your shortcuts (boom).',
    );
    expect(shortcutsScopeNote(true, { ...status, unlisted: true, refreshing: true })).toBe('Listing your shortcuts…');
  });

  it('leaves "nothing" to mean nothing where the library is known: listed, or kept through a later failure', () => {
    expect(shortcutsScopeNote(true, status)).toBeNull();
    // `catalog.rs` keeps the library a failed listing found; an empty answer then is the query's.
    expect(shortcutsScopeNote(true, { ...status, count: 3, error: 'Shortcuts did not list your shortcuts within 10 seconds.' })).toBeNull();
    expect(shortcutsScopeNote(true, null)).toBeNull();
  });
});
