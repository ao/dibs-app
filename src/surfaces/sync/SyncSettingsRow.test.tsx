/**
 * Settings › Sync: the folder, the Macs, the recovery code shown only when asked — never
 * selectable, copied only as Dibs's own concealed write — joining with a code, ready before a
 * second Mac joins, and the two verbs that end a synced copy, which ask first, say what they do on
 * every Mac, and are offered whenever this Mac holds a key.
 */
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { NEW_MOCK_CODE, copiedCodes, resetMockSync, setMockChosenFolder, setMockSyncStatus } from '../../ipc/mockSync';
import { SyncSettingsRow } from './SyncSettingsRow';
import { joinFlight, retryEraseFlight } from './flights';
import { READY_SENTENCE } from './syncText';
import { calls, hold, refuse, forgetHolds } from './testing';

vi.mock('../../ipc/client', () => import('./testing'));

beforeEach(() => {
  resetMockSync();
  calls.length = 0;
  // A join or a Try again outlives the pane (`flights.ts`), and so would one a failed test left.
  forgetHolds();
  joinFlight.reset();
  retryEraseFlight.reset();
});

const values = { 'sync.enabled': true, 'sync.folder': '' };

describe('the sync settings row', () => {
  it('says where, that it is encrypted here, which Macs, and what stayed on this Mac', async () => {
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    expect(await screen.findByText(/^Synced through iCloud Drive\. Everything is encrypted on this Mac/)).toHaveTextContent(
      'iCloud Drive. Everything is encrypted on this Mac before it is written; only your Macs hold the key. · folder “Dibs Sync”',
    );
    const macs = screen.getByRole('list', { name: 'Macs in sync' });
    expect(within(macs).getByText(/Studio \(this Mac\)/)).toBeInTheDocument();
    expect(within(macs).getByText(/MacBook Air · Dibs 0\.4\.0 · last synced 09:58/)).toBeInTheDocument();
    expect(screen.getByText(/^2 hidden clips: a clip hidden before it syncs never leaves this Mac/)).toBeInTheDocument();
  });

  it('fetches the recovery code only when asked, says what it is, and hides it again', async () => {
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await screen.findByRole('button', { name: 'Show recovery code' });
    expect(calls.some(([c]) => c === 'sync_recovery_code')).toBe(false);
    await user.click(screen.getByRole('button', { name: 'Show recovery code' }));
    expect(await screen.findByLabelText('Recovery code')).toHaveTextContent('7KQ2-M9XA-4RTD-P0WE-HN3C-ZB8F-V6JS');
    expect(screen.getByText(/Keep it like a password/)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Hide' }));
    expect(screen.queryByLabelText('Recovery code')).toBeNull();
  });

  it('never lets the code be copied as a selection, and Copy goes through Rust as its own concealed write', async () => {
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await user.click(await screen.findByRole('button', { name: 'Show recovery code' }));
    const shown = await screen.findByLabelText('Recovery code');
    // ⌘C on it is cancelled: nothing reaches the pasteboard from the page.
    const copy = new Event('copy', { bubbles: true, cancelable: true });
    shown.dispatchEvent(copy);
    expect(copy.defaultPrevented).toBe(true);
    await user.click(screen.getByRole('button', { name: 'Copy' }));
    expect(calls.filter(([c]) => c === 'sync_copy_recovery_code')).toHaveLength(1);
    expect(copiedCodes).toEqual(['7KQ2-M9XA-4RTD-P0WE-HN3C-ZB8F-V6JS']);
    expect(await screen.findByText(/Copied — your clipboard history does not keep it/)).toBeInTheDocument();
  });

  it('joins with a code, and a code with a mistake says so and joins nothing', async () => {
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    const field = await screen.findByLabelText('Recovery code from your other Mac');
    await user.type(field, '7KQ2-M9XA-4RTD-P0WE-HN3C-ZB8F-V6JX');
    await user.click(screen.getByRole('button', { name: 'Join' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('that code has a mistake in it');
    await user.clear(field);
    await user.type(field, '7kq2 m9xa 4rtd p0we hn3c zb8f v6js');
    await user.click(screen.getByRole('button', { name: 'Join' }));
    expect(await screen.findByText(/^Syncing through iCloud Drive…/)).toBeInTheDocument();
  });

  it('asks before erasing synced data, says what each Mac removes, and Cancel erases nothing', async () => {
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await user.click(await screen.findByRole('button', { name: 'Erase synced data…' }));
    const alert = screen.getByRole('alert');
    expect(alert).toHaveTextContent(/This Mac removes its own files there now, and deletes the key that unlocks them\. MacBook Air stops and removes its own files/);
    expect(alert).toHaveTextContent('Recently Deleted for 30 days');
    expect(alert).toHaveTextContent('Each Mac keeps its own history, pins, notes, boards and snippets.');
    expect(alert).toHaveTextContent(
      'This cannot be undone. To sync again, turn sync on in Settings › Sync on one Mac, choose Show recovery code there, and type the new code under Join on the others.',
    );
    await user.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(calls.some(([c]) => c === 'sync_erase_synced_data')).toBe(false);
    await user.click(screen.getByRole('button', { name: 'Erase synced data…' }));
    await user.click(screen.getByRole('button', { name: 'Erase synced data' }));
    expect(await screen.findByText(/^Sync is off\./)).toBeInTheDocument();
    expect(calls.filter(([c]) => c === 'sync_erase_synced_data')).toHaveLength(1);
  });

  it('offers Erase synced data with sync off, once the Keychain says this Mac has a key', async () => {
    setMockSyncStatus({ enabled: false, state: 'off', hasKey: null });
    render(<SyncSettingsRow values={{ ...values, 'sync.enabled': false }} onSet={() => {}} />);
    expect(await screen.findByRole('button', { name: 'Erase synced data…' })).toBeInTheDocument();
    expect(calls.some(([c]) => c === 'sync_check_key')).toBe(true);
  });

  it('"A Mac was lost…" asks first, says what the lost Mac keeps, and then shows the new code', async () => {
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await user.click(await screen.findByRole('button', { name: 'A Mac was lost…' }));
    const alert = screen.getByRole('alert');
    expect(alert).toHaveTextContent('retires the recovery code it holds');
    expect(alert).toHaveTextContent('can read nothing written from now on');
    // Never "type it on MacBook Air": the list of Macs names the lost one too (the final hunt's #7).
    expect(alert).toHaveTextContent('which you type under Join on each Mac you still use — not the lost one.');
    expect(alert).toHaveTextContent('This cannot be undone.');
    expect(alert).not.toHaveTextContent('MacBook Air');
    expect(calls.some(([c]) => c === 'sync_lost_mac')).toBe(false);
    await user.click(screen.getByRole('button', { name: 'Retire the old code and start again' }));
    expect(await screen.findByLabelText('Recovery code')).toHaveTextContent(NEW_MOCK_CODE);
    expect(
      screen.getByText(/^The new recovery code\. Type it under Join on each Mac you still use — not the lost one; until then they do not sync\./),
    ).toBeInTheDocument();
  });

  it('offers Forget that Mac beside the stop for a Mac whose files have all gone, and asks first', async () => {
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await screen.findByRole('button', { name: 'A Mac was lost…' });
    act(() => setMockSyncStatus({ state: 'problem', problems: [{ kind: 'vanished', device: 'dev-air', name: 'MacBook Air' }] }));
    expect(await screen.findByText(/Every file of MacBook Air has gone/)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Forget that Mac…' }));
    expect(screen.getByText(/^Forget MacBook Air\?/)).toBeInTheDocument();
    expect(calls.some(([c]) => c === 'sync_forget_mac')).toBe(false);
    await user.click(screen.getByRole('button', { name: 'Forget MacBook Air' }));
    expect(calls).toContainEqual(['sync_forget_mac', { device: 'dev-air' }]);
    expect(await screen.findByText(/^Synced through iCloud Drive/)).toBeInTheDocument();
    expect(screen.queryByText(/Every file of MacBook Air/)).toBeNull();
  });

  it('with no key yet, Show recovery code first asks where the Macs meet, by name, and sets sync up there', async () => {
    setMockSyncStatus({ hasKey: false, devices: [], state: 'off', noticeKind: 'ready', notice: 'Sync is ready.' });
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await user.click(await screen.findByRole('button', { name: 'Show recovery code' }));
    const picker = await screen.findByRole('group', { name: 'Where your Macs meet' });
    expect(calls.some(([c]) => c === 'sync_recovery_code')).toBe(false);
    const options = within(picker).getAllByRole('radio');
    expect(options[0]).toHaveAccessibleName('iCloud Drive');
    expect(within(picker).getByRole('button', { name: 'Other folder…' })).toBeInTheDocument();
    await user.click(within(picker).getByRole('radio', { name: 'Dropbox' }));
    expect(await within(picker).findByText(/Dibs will make a folder “Dibs Sync” in Dropbox/)).toBeInTheDocument();
    expect(within(picker).getByText(/three devices/)).toBeInTheDocument();
    await user.click(within(picker).getByRole('button', { name: 'Continue' }));
    expect(await screen.findByLabelText('Recovery code')).toBeInTheDocument();
    const order = calls.map(([c]) => c).filter((c) => c === 'sync_set_folder' || c === 'sync_recovery_code');
    expect(order).toEqual(['sync_set_folder', 'sync_recovery_code']);
    expect(calls).toContainEqual(['sync_set_folder', { path: '~/Library/CloudStorage/Dropbox/Dibs Sync', confirmed: false }]);
  });

  it('a folder no provider can carry is refused in the picker, saying why, and cannot be chosen', async () => {
    setMockSyncStatus({ hasKey: false, devices: [], state: 'off', noticeKind: 'ready', notice: 'Sync is ready.' });
    setMockChosenFolder('~/Notes.nosync');
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await user.click(await screen.findByRole('button', { name: 'Show recovery code' }));
    const picker = await screen.findByRole('group', { name: 'Where your Macs meet' });
    await user.click(within(picker).getByRole('button', { name: 'Other folder…' }));
    expect(await within(picker).findByRole('alert')).toHaveTextContent('.nosync');
    expect(within(picker).getByRole('button', { name: 'Continue' })).toBeDisabled();
    await user.click(within(picker).getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByRole('group', { name: 'Where your Macs meet' })).toBeNull();
    expect(calls.some(([c]) => c === 'sync_set_folder' || c === 'sync_recovery_code')).toBe(false);
  });

  it('in the picker, a second press of Other folder… or Continue while the first is answered does nothing', async () => {
    setMockSyncStatus({ hasKey: false, devices: [], state: 'off', noticeKind: 'ready', notice: 'Sync is ready.' });
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await user.click(await screen.findByRole('button', { name: 'Show recovery code' }));
    const picker = await screen.findByRole('group', { name: 'Where your Macs meet' });
    const releaseDialog = hold('sync_choose_folder');
    const other = within(picker).getByRole('button', { name: 'Other folder…' });
    await user.click(other);
    await user.click(other);
    // One folder dialog, however often it is pressed while it is open.
    expect(calls.filter(([c]) => c === 'sync_choose_folder')).toHaveLength(1);
    releaseDialog();
    const go = within(picker).getByRole('button', { name: 'Continue' });
    await waitFor(() => expect(go).toBeEnabled());
    const releaseSet = hold('sync_set_folder');
    await user.dblClick(go);
    expect(calls.filter(([c]) => c === 'sync_set_folder')).toHaveLength(1);
    releaseSet();
    expect(await screen.findByLabelText('Recovery code')).toBeInTheDocument();
  });

  it('on macOS 13 says sync needs macOS 14 and offers nothing that would set it up', async () => {
    setMockSyncStatus({
      state: 'off',
      devices: [],
      hasKey: false,
      noticeKind: 'needsNewerMacos',
      notice: 'Sync needs macOS 14 or later, so it stays off on this Mac. Everything else in Dibs works, and your history stays on this Mac.',
    });
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    expect(await screen.findByText(/^Sync needs macOS 14 or later/)).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Show recovery code' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Join' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Choose folder…' })).toBeNull();
  });

  it('chooses a folder through Rust, which stores it, and offers iCloud Drive back', async () => {
    // Alone: nothing to split from, so nothing to confirm.
    setMockSyncStatus({ devices: [{ deviceId: 'a', name: 'Studio', appVersion: '0.4.0', lastReadAt: '10:02', thisMac: true }] });
    const onSet = vi.fn();
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={onSet} />);
    await user.click(await screen.findByRole('button', { name: 'Choose folder…' }));
    expect(calls).toContainEqual(['sync_set_folder', { path: '~/Dropbox/Dibs Sync', confirmed: false }]);
    await user.click(await screen.findByRole('button', { name: 'Use iCloud Drive' }));
    expect(calls).toContainEqual(['sync_set_folder', { path: null, confirmed: false }]);
    // One start per choice: Rust stores the folder (`settings:changed`), the page does not too.
    expect(onSet).not.toHaveBeenCalled();
  });

  it('asks before moving a Mac other Macs sync with, naming the folder they use (L15)', async () => {
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await user.click(await screen.findByRole('button', { name: 'Choose folder…' }));
    const alert = await screen.findByText(/^MacBook Air syncs with this Mac through “Dibs Sync” in iCloud Drive\. Move this Mac to “Dropbox › Dibs Sync”\?/);
    expect(alert).toHaveTextContent('It stops syncing with it until you choose the same folder there too, and it says this Mac left.');
    expect(calls.some(([c]) => c === 'sync_set_folder')).toBe(false);
    await user.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(calls.some(([c]) => c === 'sync_set_folder')).toBe(false);
    await user.click(screen.getByRole('button', { name: 'Choose folder…' }));
    await user.click(await screen.findByRole('button', { name: 'Move this Mac' }));
    expect(calls).toContainEqual(['sync_set_folder', { path: '~/Dropbox/Dibs Sync', confirmed: true }]);
  });

  it('asks before moving a Mac alone whose copy is in the folder, Remove by default (the re-check #3)', async () => {
    setMockSyncStatus({
      devices: [{ deviceId: 'a', name: 'Studio', appVersion: '0.4.0', lastReadAt: '10:02', thisMac: true }],
      publishing: { allowed: false, reason: 'oneMac', copyInFolder: true },
    });
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await user.click(await screen.findByRole('button', { name: 'Choose folder…' }));
    const sheet = await screen.findByText(/^This Mac’s encrypted copy is in iCloud Drive\. Move this Mac to “Dropbox › Dibs Sync”\?/);
    expect(sheet).toHaveTextContent('Left there, the copy no longer hears what you delete, hide or erase here');
    expect(sheet).toHaveTextContent('Recently Deleted for 30 days');
    expect(calls.some(([c]) => c === 'sync_set_folder')).toBe(false);
    const remove = screen.getByRole('button', { name: 'Remove it and move' });
    expect(remove).toHaveAttribute('data-default');
    expect(remove).toHaveFocus();
    await user.click(remove);
    expect(calls).toContainEqual(['sync_set_folder', { path: '~/Dropbox/Dibs Sync', confirmed: true, removeCopy: true }]);
  });

  it('Keep it and move keeps the copy, and Rust\'s refusal opens the question when the status had not said so', async () => {
    // Alone, and the status not saying the copy is there yet: Rust refuses, and the question opens.
    setMockSyncStatus({ devices: [{ deviceId: 'a', name: 'Studio', appVersion: '0.4.0', lastReadAt: '10:02', thisMac: true }] });
    const allow = refuse('sync_set_folder', "This Mac's encrypted copy is in its sync folder. To move it, choose Choose folder… in Settings › Sync, which asks first whether to remove that copy.");
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await user.click(await screen.findByRole('button', { name: 'Choose folder…' }));
    const keep = await screen.findByRole('button', { name: 'Keep it and move' });
    allow();
    await user.click(keep);
    expect(calls).toContainEqual(['sync_set_folder', { path: '~/Dropbox/Dibs Sync', confirmed: true, removeCopy: false }]);
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('turning the backup off on a Mac alone asks to remove its copy, yes by default (ruling 6)', async () => {
    setMockSyncStatus({
      devices: [{ deviceId: 'a', name: 'Studio', appVersion: '0.4.0', lastReadAt: '10:02', thisMac: true }],
      publishing: { allowed: true, reason: 'backup', copyInFolder: false },
    });
    const user = userEvent.setup();
    const { rerender } = render(<SyncSettingsRow values={{ ...values, 'sync.backup': true }} onSet={() => {}} />);
    await screen.findByText(/^Synced through iCloud Drive/);
    rerender(<SyncSettingsRow values={{ ...values, 'sync.backup': false }} onSet={() => {}} />);
    const sheet = await screen.findByText(/^Remove this Mac’s encrypted copy from iCloud Drive too\?/);
    expect(sheet).toHaveTextContent('Recently Deleted for 30 days');
    const remove = screen.getByRole('button', { name: 'Remove the copy' });
    expect(remove).toHaveAttribute('data-default');
    expect(remove).toHaveFocus();
    await user.dblClick(remove);
    expect(calls.filter(([c]) => c === 'sync_remove_copy')).toHaveLength(1);
    expect(await screen.findByText(/^Sync is ready\./)).toBeInTheDocument();
  });

  it('retries Remove the copy after a failed attempt leaves its question visible', async () => {
    setMockSyncStatus({
      devices: [{ deviceId: 'a', name: 'Studio', appVersion: '0.4.0', lastReadAt: '10:02', thisMac: true }],
      publishing: { allowed: true, reason: 'backup', copyInFolder: false },
    });
    const stopRefusing = refuse('sync_remove_copy', 'the sync folder is busy');
    const user = userEvent.setup();
    const { rerender } = render(<SyncSettingsRow values={{ ...values, 'sync.backup': true }} onSet={() => {}} />);
    await screen.findByText(/^Synced through iCloud Drive/);
    rerender(<SyncSettingsRow values={{ ...values, 'sync.backup': false }} onSet={() => {}} />);
    const remove = await screen.findByRole('button', { name: 'Remove the copy' });

    await user.click(remove);
    expect(await screen.findByText('the sync folder is busy')).toBeInTheDocument();
    stopRefusing();
    await user.click(remove);

    expect(calls.filter(([c]) => c === 'sync_remove_copy')).toHaveLength(2);
    expect(await screen.findByText(/^Sync is ready\./)).toBeInTheDocument();
  });

  it('keeping the copy says what still reaches it', async () => {
    setMockSyncStatus({
      devices: [{ deviceId: 'a', name: 'Studio', appVersion: '0.4.0', lastReadAt: '10:02', thisMac: true }],
      publishing: { allowed: true, reason: 'backup', copyInFolder: false },
    });
    const user = userEvent.setup();
    const { rerender } = render(<SyncSettingsRow values={{ ...values, 'sync.backup': true }} onSet={() => {}} />);
    await screen.findByText(/^Synced through iCloud Drive/);
    rerender(<SyncSettingsRow values={{ ...values, 'sync.backup': false }} onSet={() => {}} />);
    await user.click(await screen.findByRole('button', { name: 'Keep the copy' }));
    expect(screen.getByText(/^The copy stays\. What you delete, hide or erase on this Mac is still removed from it/)).toBeInTheDocument();
    expect(calls.some(([c]) => c === 'sync_remove_copy')).toBe(false);
  });

  it('in the safe mode says why sync is off and offers no verb that acts on the folder (L8)', async () => {
    setMockSyncStatus({
      enabled: false,
      state: 'off',
      noticeKind: 'safeMode',
      notice: "Dibs couldn't read its settings, so sync is off until they are fixed: nothing is read from or written to the sync folder.",
    });
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    expect(await screen.findByText(/^Dibs couldn't read its settings, so sync is off until they are fixed/)).toBeInTheDocument();
    expect(screen.getByText(/^Erase synced data, A Mac was lost…, Join and Show recovery code wait/)).toBeInTheDocument();
    for (const name of ['Show recovery code', 'Join', 'Choose folder…', 'Erase synced data…', 'A Mac was lost…']) {
      expect(screen.queryByRole('button', { name })).toBeNull();
    }
  });

  it('a Keychain that refused the key offers Try again, which asks it at once (L2)', async () => {
    setMockSyncStatus({ state: 'off', noticeKind: 'keychain', notice: 'The Keychain refused the sync key (-25308). Dibs asks the Keychain again in a minute, or now if you choose Try again in Settings › Sync.' });
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await user.click(await screen.findByRole('button', { name: 'Try again' }));
    expect(calls.some(([c]) => c === 'sync_now')).toBe(true);
  });

  it('says about how much a join sends before it is typed, once for either way round (L9)', async () => {
    setMockSyncStatus({ state: 'off', devices: [], hasKey: false, noticeKind: 'ready', notice: 'Sync is ready.' });
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    expect(await screen.findByText(/Whichever Mac joins the other, this Mac sends its history to the sync folder, encrypted — about 1\.2 GB —/)).toBeInTheDocument();
    // Said once: it was said over "Show recovery code" too, in other words.
    expect(screen.getAllByText(/about 1\.2 GB/)).toHaveLength(1);
    expect(screen.queryByText(/When another Mac joins/)).not.toBeInTheDocument();
  });

  it('a Mac that left this folder is said, with OK to put it away (L15)', async () => {
    setMockSyncStatus({ state: 'problem', problems: [{ kind: 'leftFolder', device: 'b', name: 'MacBook Air' }] });
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    expect(await screen.findByText(/^MacBook Air left this sync folder/)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'OK' }));
    expect(calls).toContainEqual(['sync_dismiss_left', { device: 'b' }]);
  });
});

describe('ready, before a second Mac joins (the owner\'s ruling 1)', () => {
  it('says it is setting sync up while the first code is made, and asks Rust once however often it is pressed', async () => {
    setMockSyncStatus({ state: 'off', devices: [], hasKey: false, noticeKind: 'ready', notice: 'Sync is ready.' });
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    const release = hold('sync_recovery_code');
    await user.click(await screen.findByRole('button', { name: 'Show recovery code' }));
    // Where the Macs meet comes first (FX-P item 6); iCloud Drive is checked and chosen.
    const go = within(await screen.findByRole('group', { name: 'Where your Macs meet' })).getByRole('button', { name: 'Continue' });
    await waitFor(() => expect(go).toBeEnabled());
    await user.click(go);
    const waiting = await screen.findByRole('button', { name: 'Setting up sync…' });
    expect(waiting).toBeDisabled();
    await user.click(waiting);
    expect(calls.filter(([c]) => c === 'sync_recovery_code')).toHaveLength(1);
    release();
    expect(await screen.findByLabelText('Recovery code')).toHaveTextContent('7KQ2-M9XA-4RTD-P0WE-HN3C-ZB8F-V6JS');
  });

  it('says nothing leaves this Mac, how to add one, and that showing the code sets sync up', async () => {
    setMockSyncStatus({ state: 'off', devices: [], hasKey: false, noticeKind: 'ready', notice: 'Sync is ready.' });
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    expect(await screen.findByText(/^Sync is ready\. Nothing from your history leaves this Mac until it syncs with another of your Macs, or you keep a copy in the sync folder\./)).toBeInTheDocument();
    // From the Mac that already syncs, never the other way (the final hunt's item 15).
    // …and, in the same paragraph, where that Mac finds this synced copy (FX-P2 #2).
    expect(
      screen.getByText(
        'To sync with another Mac: if it already syncs, type the recovery code its Settings › Sync shows under Join, below. Otherwise choose Show recovery code here and type it under Join on that Mac. This Mac syncs through iCloud Drive: your other Mac needs iCloud Drive too, signed in to the same account, and finds this synced copy there when you type the code on it.',
      ),
    ).toBeInTheDocument();
    expect(screen.getByText(/Showing the code sets sync up on this Mac/)).toHaveTextContent('macOS may ask you to allow either');
    // No key, no synced copy: nothing to erase or retire.
    expect(screen.queryByRole('button', { name: 'Erase synced data…' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'A Mac was lost…' })).toBeNull();
  });

  it('says nothing leaves this Mac once, not again beside Show recovery code', async () => {
    setMockSyncStatus({ state: 'off', devices: [], hasKey: false, noticeKind: 'ready', notice: 'Sync is ready.' });
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    const showing = await screen.findByText(/Showing the code sets sync up on this Mac/);
    expect(screen.getAllByText(new RegExp(READY_SENTENCE.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')))).toHaveLength(1);
    expect(showing).not.toHaveTextContent('Nothing from your history leaves this Mac');
  });

  it('keeps it beside Show recovery code when the headline says something else', async () => {
    // The Keychain refused the key: the headline is Rust's notice, so the paragraph still says it.
    setMockSyncStatus({
      state: 'off',
      devices: [],
      hasKey: false,
      noticeKind: 'keychain',
      notice: 'The Keychain refused the sync key (-25308). Dibs asks the Keychain again in a minute, or now if you choose Try again in Settings › Sync.',
    });
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    expect(await screen.findByText(/Showing the code sets sync up on this Mac/)).toHaveTextContent(READY_SENTENCE);
  });

  it('shows why sync is not running, in Rust\'s words, and the way out when the code is lost', async () => {
    const user = userEvent.setup();
    const why =
      'This folder already has synced data from another Mac. To join it, type the recovery code shown in Settings › Sync on that Mac. If none of your Macs syncs here any more, or its code is lost, choose Start a new synced copy here.';
    setMockSyncStatus({ state: 'off', devices: [], noticeKind: 'anotherMac', notice: why });
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    expect(await screen.findByText(why, { exact: false })).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Start a new synced copy here' }));
    expect(calls.some(([c]) => c === 'sync_start_here')).toBe(true);
    await act(async () => {});
    expect(screen.queryByRole('button', { name: 'Start a new synced copy here' })).toBeNull();
  });
});

describe('joining with ↵ (the final hunt\'s item 16)', () => {
  const CODE = '7KQ2-M9XA-4RTD-P0WE-HN3C-ZB8F-V6JS';

  it('↵ in the Join field joins, as the button does', async () => {
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    const field = await screen.findByLabelText('Recovery code from your other Mac');
    await user.type(field, `${CODE}{Enter}`);
    expect(calls.filter(([c]) => c === 'sync_join')).toEqual([['sync_join', { code: CODE }]]);
    expect(await screen.findByText(/^Syncing through iCloud Drive…/)).toBeInTheDocument();
    expect(field).toHaveValue('');
  });

  it('the ↵ that accepts an input method\'s candidate is the input method\'s, and joins nothing', async () => {
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    const field = await screen.findByLabelText('Recovery code from your other Mac');
    fireEvent.change(field, { target: { value: CODE } });
    // WebKit delivers it after `compositionend`: `isComposing` false, `keyCode` 229 (`src/ui/ime.ts`).
    fireEvent.keyDown(field, { key: 'Enter', keyCode: 229 });
    fireEvent.keyDown(field, { key: 'Enter', isComposing: true });
    await act(async () => {});
    expect(calls.some(([c]) => c === 'sync_join')).toBe(false);
  });

  it('a second ↵, a held ↵ or a click on Join while the first join is answered asks for nothing more', async () => {
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    const field = await screen.findByLabelText('Recovery code from your other Mac');
    fireEvent.change(field, { target: { value: CODE } });
    const release = hold('sync_join');
    fireEvent.keyDown(field, { key: 'Enter' });
    fireEvent.keyDown(field, { key: 'Enter' });
    fireEvent.keyDown(field, { key: 'Enter', repeat: true });
    // The button says it is joining, and a press on it sends nothing more.
    const joining = screen.getByRole('button', { name: 'Joining…' });
    expect(joining).toBeDisabled();
    fireEvent.click(joining);
    expect(calls.filter(([c]) => c === 'sync_join')).toHaveLength(1);
    release();
    expect(await screen.findByText(/^Syncing through iCloud Drive…/)).toBeInTheDocument();
    expect(calls.filter(([c]) => c === 'sync_join')).toHaveLength(1);
  });

  it('a refused join is said under the field, and the field can be tried again', async () => {
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    const field = await screen.findByLabelText('Recovery code from your other Mac');
    fireEvent.change(field, { target: { value: '7KQ2-M9XA-4RTD-P0WE-HN3C-ZB8F-V6JX' } });
    fireEvent.keyDown(field, { key: 'Enter' });
    expect(await screen.findByRole('alert')).toHaveTextContent('that code has a mistake in it');
    fireEvent.change(field, { target: { value: CODE } });
    fireEvent.keyDown(field, { key: 'Enter' });
    expect(await screen.findByText(/^Syncing through iCloud Drive…/)).toBeInTheDocument();
    expect(calls.filter(([c]) => c === 'sync_join')).toHaveLength(2);
  });

  it('says whose code to type, and that macOS may ask to let Dibs use the sync folder', async () => {
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    // The final hunt's sentence named iCloud Drive; the folder may be any provider's (FX-P).
    expect(
      await screen.findByText(
        /Type only a code shown in Settings › Sync on one of your own Macs\. macOS may ask to let Dibs use the sync folder — allow it\./,
      ),
    ).toBeInTheDocument();
  });
});

describe('Join and Try again outlive the pane (the re-check\'s #22)', () => {
  const CODE = '7KQ2-M9XA-4RTD-P0WE-HN3C-ZB8F-V6JS';

  it('a join still answering when ⎋ closed the pane is still joining when it is opened again, and sends nothing twice', async () => {
    const first = render(<SyncSettingsRow values={values} onSet={() => {}} />);
    const field = await screen.findByLabelText('Recovery code from your other Mac');
    fireEvent.change(field, { target: { value: CODE } });
    const release = hold('sync_join');
    fireEvent.keyDown(field, { key: 'Enter' });
    first.unmount();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    const again = await screen.findByLabelText('Recovery code from your other Mac');
    fireEvent.change(again, { target: { value: CODE } });
    // Its state was the pane's: reopened, a second join ran beside the first.
    expect(screen.getByRole('button', { name: 'Joining…' })).toBeDisabled();
    fireEvent.keyDown(again, { key: 'Enter' });
    expect(calls.filter(([c]) => c === 'sync_join')).toHaveLength(1);
    release();
    await waitFor(() => expect(screen.getByRole('button', { name: 'Join' })).toBeEnabled());
    expect(calls.filter(([c]) => c === 'sync_join')).toHaveLength(1);
  });

  it('a join refused after the pane was closed is said when it is opened again', async () => {
    const first = render(<SyncSettingsRow values={values} onSet={() => {}} />);
    const field = await screen.findByLabelText('Recovery code from your other Mac');
    fireEvent.change(field, { target: { value: CODE } });
    const allow = refuse('sync_join', 'That code opens nothing in iCloud Drive › Dibs Sync, so this Mac was left as it was.');
    const release = hold('sync_join');
    fireEvent.keyDown(field, { key: 'Enter' });
    first.unmount();
    release();
    await act(async () => {});
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    expect(await screen.findByRole('alert')).toHaveTextContent('That code opens nothing in iCloud Drive › Dibs Sync');
    allow();
  });

  it('an erase the other Macs were not told of offers Try again here too, as its remedy says, and sends it once', async () => {
    setMockSyncStatus({ state: 'problem', problems: [{ kind: 'eraseNotSent', why: 'the sync key could not be read from the Keychain' }] });
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    // "Choose Try again once that is fixed." named a button only the banner had.
    const said = await screen.findByText(/your other Macs were not told: the sync key could not be read from the Keychain/);
    expect(said).toHaveTextContent('Choose Try again once that is fixed.');
    const release = hold('sync_retry_erase');
    await userEvent.setup().click(within(said).getByRole('button', { name: 'Try again' }));
    const trying = within(said).getByRole('button', { name: 'Trying again…' });
    expect(trying).toBeDisabled();
    fireEvent.click(trying);
    expect(calls.filter(([c]) => c === 'sync_retry_erase')).toHaveLength(1);
    release();
    await waitFor(() => expect(screen.queryByText(/were not told/)).toBeNull());
  });

  it('a refused Try again is said beside it', async () => {
    setMockSyncStatus({ state: 'problem', problems: [{ kind: 'eraseNotSent', why: 'the sync key could not be read from the Keychain' }] });
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    const said = await screen.findByText(/your other Macs were not told/);
    const allow = refuse('sync_retry_erase', 'Sync could not start: the Keychain refused the sync key (locked).');
    fireEvent.click(within(said).getByRole('button', { name: 'Try again' }));
    await waitFor(() => expect(said).toHaveTextContent('Sync could not start: the Keychain refused the sync key (locked).'));
    allow();
  });
});
