/**
 * The update banner in the hub, and About's update line — mounted, against the fake backend.
 *
 * `updateCopy.test.ts` specifies the sentences; this file is about the wiring a pure test
 * cannot see: that the hub draws the banner at all, that its buttons reach the right
 * commands, that a status pushed by Rust while the panel is open replaces what is on screen,
 * and that About's "Check for updates" asks and shows the answer.
 */
import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UpdateStatus } from '@dibs/api';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { AboutPanel } from './AboutPanel';
import { ClipboardSurface } from './ClipboardSurface';
import { callsTo, defaultFakeSettings, defaultFakeUpdateStatus, emitMock, fake, makeClip, resetFake } from './testing';

function withOffer(overrides: Partial<UpdateStatus> = {}): UpdateStatus {
  return {
    ...defaultFakeUpdateStatus(),
    available: { version: '0.2.0', notes: null },
    lastCheck: { atMs: Date.now(), result: { kind: 'found' } },
    ...overrides,
  };
}

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
  fake.clips = [makeClip({ id: 'c1', previewText: 'a clip' })];
});

async function renderHub() {
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('update_status').length).toBeGreaterThan(0));
  return user;
}

function updateBanner(): HTMLElement | null {
  return screen.queryByRole('status', { name: 'Update' });
}

describe('the update banner in the hub', () => {
  it('is absent on an ordinary launch and after a failed check', async () => {
    fake.updateStatus = {
      ...defaultFakeUpdateStatus(),
      lastCheck: {
        atMs: Date.now(),
        result: { kind: 'failed', failure: 'noRelease', detail: '404' },
      },
    };
    await renderHub();
    // Give the fetch a chance to land before asserting an absence.
    await waitFor(() => expect(callsTo('update_status').length).toBeGreaterThan(0));
    expect(updateBanner()).toBeNull();
  });

  it('offers the update, and Restart to update asks Rust to install it', async () => {
    fake.updateStatus = withOffer();
    const user = await renderHub();

    const banner = await screen.findByRole('status', { name: 'Update' });
    expect(banner).toHaveTextContent('Dibs 0.2.0 is available. Restart to update Later');

    await user.click(within(banner).getByRole('button', { name: 'Restart to update' }));
    expect(callsTo('install_update')).toHaveLength(1);
  });

  it('goes away on Later', async () => {
    fake.updateStatus = withOffer();
    const user = await renderHub();
    const banner = await screen.findByRole('status', { name: 'Update' });

    await user.click(within(banner).getByRole('button', { name: 'Later' }));

    expect(callsTo('dismiss_update')).toHaveLength(1);
    await waitFor(() => expect(updateBanner()).toBeNull());
  });

  it('follows the install as Rust reports it, and shows a failure the user can retry', async () => {
    fake.updateStatus = withOffer();
    await renderHub();
    await screen.findByRole('status', { name: 'Update' });

    // Inside `act`: the event lands in a listener that sets state, outside any user event.
    act(() => emitMock('update:status', withOffer({ install: { state: 'downloading', percent: 42 } })));
    await waitFor(() => expect(updateBanner()).toHaveTextContent('Downloading Dibs 0.2.0… 42%'));
    expect(within(updateBanner()!).queryAllByRole('button')).toHaveLength(0);

    act(() =>
      emitMock(
        'update:status',
        withOffer({ install: { state: 'failed', failure: 'signature', detail: 'bad sig', intact: true } }),
      ),
    );
    await waitFor(() =>
      expect(updateBanner()).toHaveTextContent(/didn't match Dibs's update signature/),
    );
    expect(updateBanner()).toHaveTextContent('Nothing was changed — 0.1.0 is still installed.');
    expect(within(updateBanner()!).getByRole('button', { name: 'Try again' })).toBeInTheDocument();
  });

  it('draws nothing when the backend has no updater', async () => {
    fake.unimplemented.add('update_status');
    await renderHub();
    expect(updateBanner()).toBeNull();
  });

  it('takes a failed-install banner down on Later, for a download failure and a relaunch failure', async () => {
    // §1.1: Later on these banners did nothing. The fake's `dismiss_update` mirrors
    // `Updates::dismiss`, which ends the failure (or, after a relaunch failure, only hides it).
    for (const install of [
      { state: 'failed', failure: 'download', detail: 'reset', intact: true },
      { state: 'failed', failure: 'relaunch', detail: 'spawn', intact: true },
    ] as const) {
      resetFake();
      fake.settings = defaultFakeSettings();
      fake.updateStatus = withOffer({ install });
      const user = await renderHub();
      const banner = await screen.findByRole('status', { name: 'Update' });
      await user.click(within(banner).getByRole('button', { name: 'Later' }));
      await waitFor(() => expect(updateBanner()).toBeNull());
      cleanup();
    }
  });

  it('draws Restart disabled while a check is running, and enables it when the check ends', async () => {
    fake.updateStatus = withOffer({ checking: true });
    await renderHub();
    const banner = await screen.findByRole('status', { name: 'Update' });
    expect(within(banner).getByRole('button', { name: 'Restart to update' })).toBeDisabled();
    expect(banner).toHaveTextContent(/checking for anything newer/i);

    act(() => emitMock('update:status', withOffer({ checking: false })));
    await waitFor(() =>
      expect(within(updateBanner()!).getByRole('button', { name: 'Restart to update' })).toBeEnabled(),
    );
  });
});

describe('updates in About', () => {
  async function openAbout() {
    const user = userEvent.setup();
    render(<AboutPanel onDismiss={() => {}} />);
    const dialog = await screen.findByRole('dialog');
    await waitFor(() => expect(dialog.querySelector('.dibs-hub-about-updates')).not.toBeNull());
    return { user, dialog };
  }

  it('says what it will do, and Check for updates shows the answer in place', async () => {
    fake.updateAfterCheck = {
      ...defaultFakeUpdateStatus(),
      lastCheck: {
        atMs: Date.now(),
        result: { kind: 'failed', failure: 'unreachable', detail: 'offline' },
      },
    };
    const { user, dialog } = await openAbout();
    const line = dialog.querySelector('.dibs-hub-about-updates')!;
    expect(line).toHaveTextContent('Dibs checks for updates shortly after it starts and once a day.');
    // The disclosure says what one check sends; the schedule is the line above, so the two
    // never disagree about it.
    expect(dialog).toHaveTextContent(/Each check asks GitHub whether a newer version exists\. Nothing about you is\s+sent\./);

    await user.click(within(dialog).getByRole('button', { name: 'Check for updates' }));

    expect(callsTo('check_for_updates')).toHaveLength(1);
    await waitFor(() =>
      expect(line).toHaveTextContent(/^Last checked today at .+: couldn't reach the update server\.$/),
    );
    // A failed check is this line and nothing else: no toast, no error paragraph.
    expect(dialog.querySelector('.dibs-hub-error')).toBeNull();
  });

  it('offers Restart to update beside Close when an update is on offer', async () => {
    fake.updateStatus = withOffer();
    const { user, dialog } = await openAbout();
    await user.click(within(dialog).getByRole('button', { name: 'Restart to update' }));
    expect(callsTo('install_update')).toHaveLength(1);
    // Close stays the default — the update is offered, never the thing ↵ does.
    expect(within(dialog).getByRole('button', { name: 'Close' })).toHaveAttribute('data-default');
  });

  it('disables Restart to update while a check is running', async () => {
    fake.updateStatus = withOffer({ checking: true });
    const { dialog } = await openAbout();
    expect(within(dialog).getByRole('button', { name: 'Restart to update' })).toBeDisabled();
  });

  it('after a relaunch failure, says the update is installed and offers no second download', async () => {
    fake.updateStatus = withOffer({
      install: { state: 'failed', failure: 'relaunch', detail: 'spawn', intact: true },
    });
    const { dialog } = await openAbout();
    expect(dialog).toHaveTextContent('Dibs 0.2.0 is installed. Quit Dibs and open it again to finish.');
    expect(within(dialog).queryByRole('button', { name: 'Restart to update' })).toBeNull();
  });

  it('has no update section at all when the backend has no updater', async () => {
    fake.unimplemented.add('update_status');
    render(<AboutPanel onDismiss={() => {}} />);
    const dialog = await screen.findByRole('dialog');
    await waitFor(() => expect(dialog.querySelector('.dibs-hub-about-build')).not.toBeNull());
    expect(dialog.querySelector('.dibs-hub-about-updates')).toBeNull();
    expect(within(dialog).queryByRole('button', { name: 'Check for updates' })).toBeNull();
  });
});
