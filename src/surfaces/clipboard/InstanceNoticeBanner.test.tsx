/**
 * The banner that says which copy of Dibs is running when it is not the one the user asked for
 * (`src-tauri/src/instance.rs`), and the hook that keeps it current.
 *
 * Both cases were silent before: a successor that never started left the old build quietly
 * back on screen (or nothing at all), and an older copy opened from Spotlight replaced a newer
 * build without a word. AGENTS.md §1.1 — a failure the user can act on reaches the screen.
 */
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import type { InstanceNotice } from '@dibs/api';
import { InstanceNoticeBanner } from './InstanceNoticeBanner';
import { useInstanceNotice } from './useInstanceNotice';
import { callsTo, emitMock, fake, resetFake } from './testing';

beforeEach(() => {
  resetFake();
});

const LOG = '/Users/me/Library/Logs/Dibs/dibs.log';
const failedHandover: InstanceNotice = {
  kind: 'handoverFailed',
  other: '/Users/me/New/Dibs.app',
  logPath: LOG,
  previousVersion: null,
};
const olderCopy: InstanceNotice = {
  kind: 'olderCopyKept',
  other: '/Volumes/Dibs/Dibs.app',
  logPath: LOG,
  previousVersion: null,
};

function Harness({ onRevealLog = () => {} }: { onRevealLog?: () => void }) {
  const instance = useInstanceNotice();
  return (
    <InstanceNoticeBanner
      notice={instance.notice}
      onDismiss={instance.dismiss}
      onSwitch={() => {
        void instance.switchAnyway();
      }}
      onRevealLog={onRevealLog}
    />
  );
}

describe('the instance notice banner', () => {
  it('draws nothing on an ordinary launch', async () => {
    render(<Harness />);

    await waitFor(() => expect(callsTo('instance_notice')).toHaveLength(1));
    expect(screen.queryByRole('alert')).toBeNull();
    expect(screen.queryByRole('status')).toBeNull();
  });

  it('says which build did not start, names the log, and reveals it', async () => {
    fake.instanceNotice = failedHandover;
    const revealed = vi.fn();
    render(<Harness onRevealLog={revealed} />);

    const banner = await screen.findByRole('alert');
    // Not "the new build": after *Switch anyway* the build that failed is the older copy.
    expect(banner).toHaveTextContent('The other copy of Dibs did not start.');
    expect(banner).not.toHaveTextContent('new build');
    expect(within(banner).getByText(failedHandover.other)).toBeInTheDocument();
    expect(within(banner).getByText(LOG)).toBeInTheDocument();
    fireEvent.click(within(banner).getByRole('button', { name: 'Reveal log in Finder' }));
    expect(revealed).toHaveBeenCalledTimes(1);
  });

  it('after an update that did not start, says this is a temporary copy and that the fix is to reinstall', async () => {
    // The update replaced Applications' copy, so "the other copy of Dibs" is what Applications now
    // holds, and this one runs from where the update moved it aside — a copy that will not
    // update and that nothing else points at. Reinstalling is the one thing that helps.
    fake.instanceNotice = { ...failedHandover, other: '/Applications/Dibs.app', previousVersion: '0.1.0' };
    render(<Harness />);

    const banner = await screen.findByRole('alert');
    expect(banner).toHaveTextContent('The update did not start.');
    expect(banner).toHaveTextContent(/previous version, running from a temporary copy/);
    // The version that is running, by name, with install.sh's documented setting — not "the
    // command in the README" alone, which installs the latest release: the update that failed.
    expect(banner).toHaveTextContent(/Reinstall Dibs 0\.1\.0 .*DIBS_VERSION=0\.1\.0.* to put a working copy in Applications/);
    expect(banner).toHaveTextContent(/or wait for a release that fixes the update/);
    expect(within(banner).getByText('/Applications/Dibs.app')).toBeInTheDocument();
  });

  it('offers no reveal when this build has no log file to reveal', async () => {
    fake.instanceNotice = { ...failedHandover, logPath: '' };
    render(<Harness />);

    const banner = await screen.findByRole('alert');
    expect(within(banner).queryByRole('button', { name: 'Reveal log in Finder' })).toBeNull();
  });

  it('names the older copy that was opened, and switches to it only when asked', async () => {
    fake.instanceNotice = olderCopy;
    render(<Harness />);

    const banner = await screen.findByRole('status');
    expect(banner).toHaveTextContent(
      'You opened an older copy of Dibs at /Volumes/Dibs/Dibs.app; this newer build kept running.',
    );
    expect(callsTo('switch_to_requested_build')).toHaveLength(0);

    fireEvent.click(within(banner).getByRole('button', { name: 'Switch anyway' }));

    await waitFor(() => expect(callsTo('switch_to_requested_build')).toHaveLength(1));
    // No path on the wire: Rust switches to the copy it recorded.
    expect(callsTo('switch_to_requested_build')[0]?.args).toEqual({});
  });

  it('appears when the hub is shown after Rust has set it', async () => {
    render(<Harness />);
    await waitFor(() => expect(callsTo('instance_notice')).toHaveLength(1));

    // What `instance::act` does for an older copy: set the notice, then show the hub.
    fake.instanceNotice = olderCopy;
    emitMock('surface:shown', { surface: 'clipboard' });

    expect(await screen.findByRole('status')).toHaveTextContent('You opened an older copy of Dibs');
  });

  it('stays down once dismissed, on the next show too', async () => {
    fake.instanceNotice = olderCopy;
    render(<Harness />);
    const banner = await screen.findByRole('status');

    fireEvent.click(within(banner).getByRole('button', { name: 'Dismiss' }));

    expect(screen.queryByRole('status')).toBeNull();
    await waitFor(() => expect(callsTo('dismiss_instance_notice')).toHaveLength(1));
    emitMock('surface:shown', { surface: 'clipboard' });
    await waitFor(() => expect(callsTo('instance_notice')).toHaveLength(2));
    expect(screen.queryByRole('status')).toBeNull();
  });
});
