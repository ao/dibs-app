/**
 * The one field without tabs (design G8): the scope chip, the hint line, ⌘1–⌘5 as toggles, the
 * prefixes, the escapes, and the empty scope — as the panel draws them.
 *
 * `prefix.test.ts` holds the router's corpora; this file holds what the surface does with them:
 * which chip is on, what the list shows, and what each key does to the chip.
 */
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import type { Clip, FileHit, Note } from '@dibs/api';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { callsTo, defaultFakeSettings, emitMock, fake, fakeVaultStatus, makeClip, resetFake, withAiProvider } from './testing';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
});

const CLIPS: Clip[] = [
  makeClip({ id: 'one', previewText: 'first clip' }),
  makeClip({ id: 'two', previewText: 'second clip about zebras' }),
  makeClip({ id: 'three', previewText: '> On Mon, 27 Oct 2026 at 09:12, Ana wrote:' }),
];

const NOTE: Note = {
  id: 'n1',
  title: 'Groceries',
  body: 'oat milk',
  createdAt: '2026-09-16T10:00:00.000Z',
  updatedAt: '2026-09-16T10:00:00.000Z',
  pinned: false,
  pinAlias: null,
};

async function renderHub(): Promise<UserEvent> {
  fake.clips = CLIPS.map((clip) => ({ ...clip }));
  fake.notes = [{ ...NOTE }];
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  await screen.findAllByRole('option');
  return user;
}

function field(): HTMLInputElement {
  return document.querySelector<HTMLInputElement>('input.dibs-search')!;
}

function mode(): string {
  return document.querySelector('.dibs-hub-root')!.getAttribute('data-mode')!;
}

/** The chip's label, or `null` in All. */
function chip(): string | null {
  return document.querySelector('.dibs-hub-scopechip .dibs-hub-scopelabel')?.textContent ?? null;
}

function rowTitles(): string[] {
  return screen.getAllByRole('option').map((row) => row.textContent ?? '');
}

/** Paste `text` into the field the way WebKit does: a `paste` event, then the input. */
function paste(text: string): void {
  const input = field();
  act(() => {
    fireEvent.paste(input, { clipboardData: { getData: () => text } });
  });
  act(() => {
    fireEvent.change(input, { target: { value: input.value + text } });
  });
}

// ───────────────────────────────────────────────────────────────────────────
describe('the tabs', () => {
  it('are gone by default: no strip, and no chip in All', async () => {
    await renderHub();
    expect(screen.queryByRole('tablist', { name: 'Dibs tabs' })).toBeNull();
    expect(chip()).toBeNull();
    expect(mode()).toBe('all');
  });

  it('come back with ui.showTabs', async () => {
    fake.settings['ui.showTabs'] = true;
    await renderHub();
    expect(await screen.findByRole('tablist', { name: 'Dibs tabs' })).toBeInTheDocument();
  });

  it('come back when there is no field to put a chip in', async () => {
    fake.settings['appearance.showSearch'] = false;
    await renderHub();
    expect(await screen.findByRole('tablist', { name: 'Dibs tabs' })).toBeInTheDocument();
  });
});

describe('the empty field', () => {
  it('shows the hint line and the placeholder, and the hint goes once something is typed', async () => {
    const user = await renderHub();
    expect(field()).toHaveAttribute('placeholder', 'Search clips, notes, apps… · ? for help');
    expect(screen.getByText('⌘2 Clips · ⌘3 Apps · ⌘4 Notes · ⌘5 Ask · ! commands · ? help')).toBeInTheDocument();
    await user.type(field(), 'zeb');
    expect(screen.queryByText('⌘2 Clips · ⌘3 Apps · ⌘4 Notes · ⌘5 Ask · ! commands · ? help')).toBeNull();
  });

  // Catches the placeholder read once, or from a literal: Launch applications switched off in
  // Settings while the hub is open must stop it offering apps on the next render.
  it('stops offering apps in the placeholder once Launch applications is off', async () => {
    await renderHub();
    act(() => emitMock('settings:changed', { key: 'launcher.enabled', value: false }));
    await waitFor(() => expect(field()).toHaveAttribute('placeholder', 'Search clips and notes… · ? for help'));
  });
});

describe('⌘1–⌘5', () => {
  it('put the chip on, by the physical key', async () => {
    const user = await renderHub();
    await user.keyboard('{Meta>}2{/Meta}');
    expect(chip()).toBe('Clips');
    await user.keyboard('{Meta>}3{/Meta}');
    expect(chip()).toBe('Apps');
    await user.keyboard('{Meta>}4{/Meta}');
    expect(chip()).toBe('Notes');
    expect(mode()).toBe('notes');
  });

  it('go back to All on the active scope’s digit, and on ⌘1', async () => {
    const user = await renderHub();
    await user.keyboard('{Meta>}4{/Meta}');
    await user.keyboard('{Meta>}4{/Meta}');
    expect(chip()).toBeNull();
    expect(mode()).toBe('all');
    await user.keyboard('{Meta>}2{/Meta}');
    await user.keyboard('{Meta>}1{/Meta}');
    expect(chip()).toBeNull();
  });

  it('keep the text when the chip goes, so ⌘1 searches everything for it', async () => {
    const user = await renderHub();
    await user.keyboard('{Meta>}4{/Meta}');
    await user.type(field(), 'zebras');
    await user.keyboard('{Meta>}1{/Meta}');
    expect(mode()).toBe('all');
    expect(field().value).toBe('zebras');
    await waitFor(() => expect(rowTitles().some((t) => t.includes('second clip about zebras'))).toBe(true));
  });

  it('go back to All from Ask on ⌘5, keeping what Ask holds', async () => {
    fake.settings['ai.enabled'] = true;
    withAiProvider();
    const user = await renderHub();
    await user.keyboard('{Meta>}5{/Meta}');
    await waitFor(() => expect(mode()).toBe('ask'));
    const composer = (await screen.findByLabelText('Ask AI')) as HTMLTextAreaElement;
    expect(within(composer.parentElement!).getByText('Ask')).toBeInTheDocument();
    await user.type(composer, 'why');
    await user.keyboard('{Meta>}5{/Meta}');
    expect(mode()).toBe('all');
    expect(composer.value).toBe('why');
  });
});

describe('`@word`', () => {
  it('makes the chip ⌘4 makes — the same state', async () => {
    const user = await renderHub();
    await user.type(field(), '@notes ');
    expect(chip()).toBe('Notes');
    expect(mode()).toBe('notes');
    expect(field().value).toBe('');
    expect(await screen.findByText('Groceries')).toBeInTheDocument();
  });

  it('suggests the scopes `@` and a partial word could be, and ↵ takes one', async () => {
    const user = await renderHub();
    await user.type(field(), '@');
    // Every registered scope word: the five there have always been, then `@shortcuts` and
    // `@calendar`, which registered with their features (`prefix.ts`'s `REGISTERED_SCOPES`), and
    // `@boards` with its (0.4.0), and `@settings` with System Settings (0.4.0, stream FX-SS).
    await waitFor(() => expect(rowTitles().filter((t) => t.startsWith('@'))).toHaveLength(9));
    await user.type(field(), 'n');
    await waitFor(() => expect(rowTitles()[0]).toContain('@notes'));
    await user.keyboard('{Enter}');
    expect(chip()).toBe('Notes');
    expect(field().value).toBe('');
  });

  it('makes the Vault and Dibs chips, which narrow All', async () => {
    fake.vault.status = fakeVaultStatus();
    fake.vault.hits = [{ path: 'Trips/Lisbon.md', title: 'Lisbon', folder: 'Trips', heading: null, snippet: 'pastel de nata', modifiedMs: 1 }];
    const user = await renderHub();
    await user.type(field(), '@vault ');
    expect(chip()).toBe('Vault');
    expect(mode()).toBe('all');
    await waitFor(() => expect(rowTitles().some((t) => t.includes('Lisbon'))).toBe(true));
    expect(rowTitles().some((t) => t.includes('first clip'))).toBe(false);
    await user.keyboard('{Escape}');
    expect(chip()).toBeNull();
    await user.type(field(), '@cmd ');
    expect(chip()).toBe('Dibs');
  });

  it('is never made by a paste — `@notes ` pasted is a search', async () => {
    await renderHub();
    paste('@notes ');
    expect(chip()).toBeNull();
    expect(field().value).toBe('@notes ');
  });

  it('offers nothing for `@media`', async () => {
    const user = await renderHub();
    await user.type(field(), '@media');
    expect(rowTitles().some((t) => t.startsWith('@clips'))).toBe(false);
  });
});

describe('`>`', () => {
  it('makes the Dibs chip and lists Dibs’s commands', async () => {
    const user = await renderHub();
    await user.type(field(), '>');
    expect(chip()).toBe('Dibs');
    expect(field().value).toBe('');
    expect(rowTitles().some((t) => t.includes('Quit Dibs'))).toBe(true);
    await user.type(field(), 'quit');
    await waitFor(() => expect(rowTitles()[0]).toContain('Quit Dibs'));
  });

  it('falls through to the normal results when no command matches — never a dead end', async () => {
    const user = await renderHub();
    await user.type(field(), '>zebras');
    await waitFor(() => expect(screen.getByText(/Nothing in Dibs for 'zebras'/)).toBeInTheDocument());
    expect(rowTitles().some((t) => t.includes('second clip about zebras'))).toBe(true);
  });

  it('is never made by a paste: a quoted mail is a search', async () => {
    await renderHub();
    paste('> On Mon, 27 Oct 2026 at 09:12, Ana wrote:');
    expect(chip()).toBeNull();
    await waitFor(() => expect(rowTitles().some((t) => t.includes('Ana wrote'))).toBe(true));
  });

  it('counts the full-width form', async () => {
    await renderHub();
    act(() => {
      fireEvent.change(field(), { target: { value: '＞' } });
    });
    expect(chip()).toBe('Dibs');
  });
});

describe('`?`', () => {
  it('alone opens the Help sheet, and ↵ on a row puts its prefix in', async () => {
    const user = await renderHub();
    await user.type(field(), '?');
    await waitFor(() => expect(screen.getByRole('group', { name: 'Help' })).toBeInTheDocument());
    expect(rowTitles()[0]).toContain("Dibs's commands");
    expect(rowTitles()[1]).toContain('Run a command');
    await user.keyboard('{ArrowDown}{ArrowDown}');
    await user.keyboard('{Enter}');
    // The third row is `=`, which goes into the field as typed.
    expect(field().value).toBe('=');
    expect(chip()).toBeNull();
  });

  it('keeps the row a ↓ reached when the list is rebuilt in the same render', async () => {
    // The test above, made certain. It failed now and then under load with the field '' after
    // ↓↓↵: the second ↓ put the cursor on `=`, and a source landing in the same render (here, a
    // clip changed elsewhere) rebuilt the rows — so the follow (`cursor.ts`) read the mark of
    // the commit before the ↓, followed the row the cursor had left, and ↵ opened "Run a
    // command" instead. A trace on EC2 showed every key reach the current keymap; the cursor was
    // moved back one row by a commit no key made.
    const user = await renderHub();
    await user.type(field(), '?');
    await waitFor(() => expect(screen.getByRole('group', { name: 'Help' })).toBeInTheDocument());
    await user.keyboard('{ArrowDown}');
    act(() => {
      emitMock('clip:updated', { ...CLIPS[0]!, pinAlias: 'renamed elsewhere' });
      fireEvent.keyDown(field(), { key: 'ArrowDown', code: 'ArrowDown' });
    });
    expect(screen.getByRole('option', { selected: true }).textContent).toContain('=');
    await user.keyboard('{Enter}');
    expect(field().value).toBe('=');
    expect(chip()).toBeNull();
  });

  it('lists each kind of row’s keys under the prefixes, from the chord table at the user’s own chords', async () => {
    // Generated from `keymap/rowChords.ts`, so a rebound chord is the chord the sheet names.
    fake.settings['hotkey.pin'] = 'Alt+K';
    const user = await renderHub();
    await user.type(field(), '?');
    const keys = await screen.findByRole('region', { name: 'Keys on a row' });
    expect(keys.textContent).toContain('⌥K pin');
    expect(keys.textContent).not.toContain('⌥P pin');
    expect(keys.textContent).toContain('→ actions');
    expect(keys.textContent).toContain('copy path');
    // Not rows: ↵ acts on nothing there, so the cursor cannot land there.
    expect(within(keys).queryAllByRole('option')).toEqual([]);
    expect(screen.getAllByRole('option').every((row) => row.getAttribute('data-type') === 'prefixHelp')).toBe(true);
    // Gone with the sheet.
    await user.type(field(), 'x');
    expect(screen.queryByRole('region', { name: 'Keys on a row' })).toBeNull();
  });

  it('names the keys of a board and of `;` — back, the board before or after, ⇥ — and which board keys work only under @boards (final #14)', async () => {
    // Final hunt 040 #14: the sheet listed a board row's ⌥R ⌥⌫ ⌥⌘↑ ⌥⌘↓ as if they worked wherever a
    // board row is — they answer only under the @boards chip — and named none of the keys every row
    // of an open board shares, nor `;`'s ⇥.
    const user = await renderHub();
    await user.type(field(), '?');
    const keys = await screen.findByRole('region', { name: 'Keys on a row' });
    const board = keys.querySelector('[data-kind="board"]')?.textContent ?? '';
    expect(board).toContain('in @boards: rename');
    expect(board).toContain('in @boards: delete board');
    expect(board).toContain('in @boards: move up');
    const levels = await screen.findByRole('region', { name: 'Keys in a board and in ;' });
    const text = levels.textContent ?? '';
    expect(text).toContain('⌘↑');
    expect(text).toContain('back to the boards');
    expect(text).toContain('⌘⇧[');
    expect(text).toContain('⌘⇧]');
    expect(text).toContain('⇥');
    expect(text).toContain('complete the name');
    expect(within(levels).queryAllByRole('option')).toEqual([]);
  });

  it('↵ on the `>` row makes the chip typing `>` makes', async () => {
    const user = await renderHub();
    await user.type(field(), '?');
    await waitFor(() => expect(rowTitles()[0]).toContain("Dibs's commands"));
    await user.keyboard('{Enter}');
    expect(chip()).toBe('Dibs');
  });

  it('is literal after a leading space', async () => {
    const user = await renderHub();
    await user.type(field(), ' ?');
    expect(screen.queryByRole('group', { name: 'Help' })).toBeNull();
  });
});

describe('`=`, `/` and `~`', () => {
  it('`=` asks the answers router for what follows it, and puts no chip on', async () => {
    const user = await renderHub();
    await user.type(field(), '=2+2');
    await waitFor(() => expect(callsTo('answer_query').some((c) => c.args.query === '2+2')).toBe(true));
    expect(chip()).toBeNull();
  });

  const FILES: FileHit[] = [
    { path: '/Users/me/Report.pdf', display: '~/Report.pdf', name: 'Report.pdf', isDir: false, reveals: true, source: 'path' },
    { path: '/Users/me/invoice\u202efdp.app', display: '~/invoice\u202efdp.app', name: 'invoice\u202efdp.app', isDir: false, reveals: true, source: 'spotlight' },
    { path: '/Users/me/notes.txt', display: '~/notes.txt', name: 'notes.txt', isDir: false, reveals: false, source: 'path' },
  ];

  it('`/` and `~` put files first under a header, with the results below', async () => {
    fake.files.hits = FILES;
    const user = await renderHub();
    await user.type(field(), '~/');
    await waitFor(() => expect(screen.getByText('Files')).toBeInTheDocument());
    expect(callsTo('files_search').some((c) => c.args.query === '~/')).toBe(true);
    expect(chip()).toBeNull();
    // The bidi override is a mark, not a reversal.
    expect(screen.getByText('invoice⟦RLO⟧fdp.app')).toBeInTheDocument();
    expect(screen.getAllByText(/↵ shows it in Finder/)).toHaveLength(2);
  });

  it('reveals what would run, on ↵ — never opens it — and ⌘R reveals anything', async () => {
    fake.files.hits = FILES;
    const user = await renderHub();
    await user.type(field(), '~/');
    await waitFor(() => expect(rowTitles()[0]).toContain('Report.pdf'));
    await user.keyboard('{Enter}');
    await waitFor(() => expect(fake.files.opened).toEqual([{ path: '/Users/me/Report.pdf', reveal: true }]));
    expect(await screen.findByText(/Shown in Finder/)).toBeInTheDocument();
    // The panel is hidden by now; the rows are still the same three.
    await user.keyboard('{ArrowDown}{ArrowDown}');
    await user.keyboard('{Meta>}r{/Meta}');
    await waitFor(() => expect(fake.files.opened.at(-1)).toEqual({ path: '/Users/me/notes.txt', reveal: true }));
  });
});

describe('the chip’s keys', () => {
  it('Backspace in the empty field gives the typed prefix back', async () => {
    const user = await renderHub();
    await user.type(field(), '@note ');
    expect(chip()).toBe('Notes');
    await user.keyboard('{Backspace}');
    expect(chip()).toBeNull();
    expect(field().value).toBe('@note');
    await user.clear(field());
    await user.type(field(), '>');
    await user.keyboard('{Backspace}');
    expect(chip()).toBeNull();
    expect(field().value).toBe('>');
    // And a literal `>` stays literal as more is typed.
    await user.type(field(), 'x');
    expect(chip()).toBeNull();
  });

  it('Backspace on a ⌘ digit’s chip gives back the word that makes it', async () => {
    const user = await renderHub();
    await user.keyboard('{Meta>}4{/Meta}');
    await user.keyboard('{Backspace}');
    expect(chip()).toBeNull();
    expect(field().value).toBe('@notes');
  });

  it('Esc clears the text, then the chip, then closes', async () => {
    const user = await renderHub();
    await user.keyboard('{Meta>}2{/Meta}');
    await user.type(field(), 'zeb');
    await user.keyboard('{Escape}');
    expect(field().value).toBe('');
    expect(chip()).toBe('Clips');
    expect(callsTo('hide_surface')).toHaveLength(0);
    await user.keyboard('{Escape}');
    expect(chip()).toBeNull();
    expect(callsTo('hide_surface')).toHaveLength(0);
    await user.keyboard('{Escape}');
    await waitFor(() => expect(callsTo('hide_surface')).toHaveLength(1));
  });

  it('Esc in Ask’s empty composer goes back to All rather than closing', async () => {
    fake.settings['ai.enabled'] = true;
    withAiProvider();
    const user = await renderHub();
    await user.keyboard('{Meta>}5{/Meta}');
    await screen.findByLabelText('Ask AI');
    await user.keyboard('{Escape}');
    expect(mode()).toBe('all');
    expect(callsTo('hide_surface')).toHaveLength(0);
  });
});

describe('an empty scope', () => {
  it('says what was not found and how to search everything — and ↵ does it', async () => {
    const user = await renderHub();
    await user.keyboard('{Meta>}4{/Meta}');
    await user.type(field(), 'zebras');
    expect(await screen.findByText(/Nothing in Notes for 'zebras'/)).toBeInTheDocument();
    expect(screen.getByText(/search everything \(⌘1\)/)).toBeInTheDocument();
    await user.keyboard('{Enter}');
    expect(mode()).toBe('all');
    expect(field().value).toBe('zebras');
  });

  it('keeps the Ask row last under All’s own chips', async () => {
    const user = await renderHub();
    await user.type(field(), '@vault ');
    await user.type(field(), 'zebras');
    await waitFor(() => expect(screen.getByText(/Nothing in Vault for 'zebras'/)).toBeInTheDocument());
    const rows = screen.getAllByRole('option');
    expect(rows.at(-1)!.getAttribute('data-type')).toBe('ask');
  });
});
