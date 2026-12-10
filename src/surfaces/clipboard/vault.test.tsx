/**
 * The Obsidian vault in the window: rows in All and in Notes, ↵ opens in Obsidian, ⌘C copies
 * the `[[link]]`, the conflicts badge, and the three `obsidian.*` verbs' sheets.
 *
 * What Rust decides — which notes match, which files are conflict copies, how a write lands —
 * is asserted in `src-tauri/src/vault/`. This file asserts what only the assembled surface can
 * show: that the rows appear where they should, that each key does the vault thing on a vault
 * row and nothing new anywhere else, and that a write ends in a toast that can open the note.
 */
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { callsTo, defaultFakeSettings, fake, fakeVaultStatus, makeClip, resetFake } from './testing';
import type { VaultHit } from './vaultIpc';

const CLIP = makeClip({ id: 'c1', previewText: 'lighthouse deploy checklist\nstep two' });

function hit(path: string, over: Partial<VaultHit> = {}): VaultHit {
  const name = path.split('/').pop()!.replace(/\.md$/, '');
  const at = path.lastIndexOf('/');
  return {
    path,
    title: name,
    folder: at < 0 ? '' : path.slice(0, at),
    heading: null,
    snippet: '',
    modifiedMs: 1_793_059_200_000,
    ...over,
  };
}

const HITS = [
  hit('Projects/Lighthouse.md', { snippet: 'The lighthouse plan: deploy on Friday.' }),
  hit('Daily/2026-10-26.md', { heading: 'Log', snippet: 'lighthouse review moved' }),
];

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
});

async function renderHub(withVault = true, clips: Clip[] = [CLIP]): Promise<UserEvent> {
  if (withVault) {
    fake.vault.status = fakeVaultStatus();
    fake.vault.hits = HITS.map((h) => ({ ...h }));
  }
  fake.clips = clips.map((clip) => ({ ...clip }));
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  await waitFor(() => expect(callsTo('vault_status').length).toBeGreaterThan(0));
  return user;
}

function searchField(): HTMLInputElement {
  return screen.getByLabelText('Search everything') as HTMLInputElement;
}

function selectedRow(): HTMLElement {
  const found = screen.queryAllByRole('option').find((row) => row.getAttribute('aria-selected') === 'true');
  if (!found) throw new Error('no row is selected');
  return found;
}

async function toVaultRow(user: UserEvent, title: string) {
  for (let i = 0; i < 20 && !selectedRow().textContent?.includes(title); i += 1) {
    await user.keyboard('{ArrowDown}');
  }
  expect(selectedRow()).toHaveTextContent(title);
  expect(selectedRow().getAttribute('data-type')).toBe('vault');
}

describe('vault notes in the field', () => {
  it('appear in their own group, after Dibs’s notes, with the conflicts badge', async () => {
    const user = await renderHub();
    await user.type(searchField(), 'lighthouse');
    // The whole word's search is waited for before the group is read: every prefix of it finds
    // these same two notes, so on a loaded runner, where the debounce can fire between keystrokes,
    // the group was drawn while 'lighthouse' was still waiting to be asked (the 0.5.1 release
    // gate's record step, 2026-12-10: the last query was 'lighthous').
    await waitFor(() => expect(callsTo('vault_search').at(-1)?.args).toMatchObject({ query: 'lighthouse' }));
    const group = await screen.findByRole('group', { name: 'Obsidian' });
    const options = within(group).getAllByRole('option');
    expect(options).toHaveLength(2);
    expect(options[0]).toHaveTextContent('Lighthouse');
    expect(options[0]).toHaveTextContent('Projects');
    expect(options[1]).toHaveTextContent('Daily › Log');
    // Counted and named, never listed: the badge, not two more rows.
    expect(within(group).getByRole('note')).toHaveTextContent('2 conflicts');
  });

  it('are never searched without a vault, and not before anything is typed', async () => {
    const user = await renderHub(false);
    await user.type(searchField(), 'lighthouse');
    await act(() => new Promise((r) => setTimeout(r, 120)));
    expect(callsTo('vault_search')).toHaveLength(0);
    expect(screen.queryByRole('group', { name: 'Obsidian' })).toBeNull();
  });

  it('↵ opens the note in Obsidian', async () => {
    const user = await renderHub();
    await user.type(searchField(), 'lighthouse');
    await screen.findByRole('group', { name: 'Obsidian' });
    await toVaultRow(user, 'Lighthouse');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(fake.vault.opened).toEqual(['Projects/Lighthouse.md']));
  });

  it('⌘C copies its link, and leaves ⌘C over selected field text alone', async () => {
    const user = await renderHub();
    await user.type(searchField(), 'lighthouse');
    await screen.findByRole('group', { name: 'Obsidian' });
    await toVaultRow(user, '2026-10-26');
    await user.keyboard('{Meta>}c{/Meta}');
    await waitFor(() => expect(callsTo('copy_text').at(-1)?.args).toMatchObject({ text: '[[2026-10-26#Log]]' }));
    expect(await screen.findByText('Copied [[2026-10-26#Log]]')).toBeInTheDocument();

    const before = callsTo('copy_text').length;
    searchField().setSelectionRange(0, 5);
    await user.keyboard('{Meta>}c{/Meta}');
    await act(() => new Promise((r) => setTimeout(r, 30)));
    expect(callsTo('copy_text')).toHaveLength(before);
  });
});

describe('Notes mode with a vault', () => {
  it('lists Dibs’s notes, then the vault’s, and ↵ on a vault note opens Obsidian', async () => {
    fake.notes = [
      {
        id: 'n1',
        title: 'Deploy runbook',
        body: 'drain the queue',
        createdAt: '2026-09-16T10:00:00.000Z',
        updatedAt: '2026-09-16T10:00:00.000Z',
        pinned: false,
        pinAlias: null,
      },
    ];
    const user = await renderHub();
    await user.keyboard('{Meta>}4{/Meta}');
    const vaultGroup = await screen.findByRole('group', { name: 'Obsidian' });
    expect(screen.getByRole('group', { name: 'Dibs notes' })).toHaveTextContent('Deploy runbook');
    expect(within(vaultGroup).getAllByRole('option')).toHaveLength(2);
    // An empty query lists the most recently edited vault notes.
    expect(callsTo('vault_search').at(-1)!.args).toMatchObject({ query: '' });
    await user.keyboard('{ArrowDown}');
    expect(selectedRow()).toHaveTextContent('Lighthouse');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(fake.vault.opened).toEqual(['Projects/Lighthouse.md']));
  });
});

describe('the obsidian verbs', () => {
  async function runVerb(user: UserEvent, title: string, view: string) {
    fake.actions = [...fake.actions, { id: 'obsidian.x', title, kind: 'clip' }];
    fake.actionResult = { type: 'reveal', view };
    await user.keyboard('{ArrowRight}');
    await user.click(await screen.findByText(title));
  }

  it('“Append to today’s note” writes by clip id and toasts with Open', async () => {
    const user = await renderHub();
    await screen.findAllByRole('option');
    await runVerb(user, 'Append to today’s note', 'vault-append-today');
    await waitFor(() => expect(fake.vault.writes).toHaveLength(1));
    // The vault the sheet was opened on goes with the write, so it lands there even if the
    // configured vault changes meanwhile.
    expect(fake.vault.writes[0]).toMatchObject({
      cmd: 'vault_append_clip',
      args: { clipId: 'c1', target: { kind: 'today' }, vaultRoot: '/Users/me/src/obsidianvault' },
    });
    expect(await screen.findByText('Added to “2026-10-27”')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Open' }));
    await waitFor(() => expect(fake.vault.opened).toEqual(['Daily/2026-10-27.md']));
  });

  it('“Append to note…” picks a note and appends only at its end', async () => {
    const user = await renderHub();
    await screen.findAllByRole('option');
    await runVerb(user, 'Append to note…', 'vault-append');
    const dialog = await screen.findByRole('dialog', { name: 'Append to note' });
    const list = within(dialog).getByRole('listbox', { name: 'Notes' });
    await waitFor(() => expect(within(list).getAllByRole('option')).toHaveLength(2));
    await user.keyboard('{ArrowDown}');
    expect(within(dialog).queryByRole('combobox')).toBeNull();
    expect(within(dialog).getByText(/adds at the end/i)).toBeInTheDocument();
    await user.click(within(dialog).getByRole('button', { name: 'Append' }));
    await waitFor(() => expect(fake.vault.writes).toHaveLength(1));
    expect(fake.vault.writes[0]!.args).toMatchObject({
      clipId: 'c1',
      target: { kind: 'note', path: 'Daily/2026-10-26.md' },
    });
    expect(fake.vault.writes[0]!.args).not.toHaveProperty('heading');
    expect(screen.queryByRole('dialog', { name: 'Append to note' })).toBeNull();
  });

  it('“New note from clip…” starts from the clip’s first line and cannot pick a Templater template', async () => {
    fake.vault.templates = [
      { path: 'Templates/Clip.md', name: 'Clip', templater: false },
      { path: 'Templates/Daily.md', name: 'Daily', templater: true },
      {
        path: 'Templates/In iCloud.md',
        name: 'In iCloud',
        templater: true,
        problem: 'Dibs could not read this template (the file is not downloaded)',
      },
    ];
    const user = await renderHub();
    await screen.findAllByRole('option');
    await runVerb(user, 'New note from clip…', 'vault-new-note');
    const dialog = await screen.findByRole('dialog', { name: 'New note from clip' });
    expect(within(dialog).getByLabelText('Title')).toHaveValue('lighthouse deploy checklist');
    const select = within(dialog).getByRole('combobox');
    await waitFor(() => expect(within(select).getAllByRole('option')).toHaveLength(4));
    expect(within(select).getByRole('option', { name: /Daily/ })).toBeDisabled();
    expect(
      within(select).getByRole('option', {
        name: /In iCloud \(Dibs could not read this template \(the file is not downloaded\)\)/,
      }),
    ).toBeDisabled();
    expect(within(dialog).getByText(/Unavailable templates stay listed and disabled/)).toBeInTheDocument();
    await user.selectOptions(select, 'Templates/Clip.md');
    await user.click(within(dialog).getByRole('button', { name: 'Create' }));
    await waitFor(() => expect(fake.vault.writes).toHaveLength(1));
    expect(fake.vault.writes[0]).toMatchObject({
      cmd: 'vault_create_from_clip',
      args: { clipId: 'c1', title: 'lighthouse deploy checklist', template: 'Templates/Clip.md' },
    });
    expect(await screen.findByText('Created “lighthouse deploy checklist” in Obsidian')).toBeInTheDocument();
  });

  it('a write Rust refuses is said, and the sheet is gone', async () => {
    fake.failures.set('vault_append_clip', 'a hidden clip is never written to the vault');
    const user = await renderHub();
    await screen.findAllByRole('option');
    await runVerb(user, 'Append to today’s note', 'vault-append-today');
    expect(await screen.findByText('a hidden clip is never written to the vault')).toBeInTheDocument();
    expect(screen.queryByRole('dialog', { name: /today/ })).toBeNull();
  });
});
