/**
 * The banner that says a history could not be read.
 *
 * `store::recovery`'s 16 tests assert the Rust half — which causes quarantine, which do not, and
 * that a healthy database is never touched. This file asserts the only thing that makes any of
 * it worth having: that the user is **told**, and told the path.
 *
 * Starting empty silently would be the worst of the three available behaviours. Refusing to
 * launch is Maccy's bug; deleting the file is the nearest competitor's; starting clean without
 * saying so leaves the user believing their history evaporated while the one file that could
 * restore it sits unmentioned on disk.
 */
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { callsTo, defaultFakeSettings, emitMock, fake, makeClip, resetFake } from './testing';

const QUARANTINED = {
  quarantinedPath:
    '/Users/me/Library/Application Support/com.ataiva.dibs/dibs.db.corrupt-2026-09-17T10:24:31.004Z',
  bytes: 41_400_000,
  reason: 'database disk image is malformed',
};

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
  fake.clips = [makeClip({ id: 'c1', previewText: 'a clip' })];
});

async function renderHub() {
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  return user;
}

describe('a quarantined database', () => {
  it('says so, and names the file', async () => {
    // The path is the actionable half: without it the user has a vague loss, and with it they
    // have a `sqlite3 … .recover` and a chance.
    fake.databaseRecovery = QUARANTINED;
    await renderHub();

    const banner = await screen.findByRole('alert');
    expect(banner).toHaveTextContent('could not be read');
    expect(banner).toHaveTextContent('dibs.db.corrupt-2026-09-17T10:24:31.004Z');
  });

  it('says how much is in there', async () => {
    // "There is nothing to recover" and "that is 41 MB of my clipboard" are different
    // situations and the user is deciding whether to spend an evening on it.
    fake.databaseRecovery = QUARANTINED;
    await renderHub();

    expect(await screen.findByRole('alert')).toHaveTextContent(/41(\.4)? MB/);
  });

  it('interrupts a screen reader, unlike the other banners', async () => {
    // `role="alert"` rather than `status`, and it is the only banner here that earns it: the
    // others describe a feature that is unavailable, this one describes data the user believed
    // they had.
    fake.databaseRecovery = QUARANTINED;
    await renderHub();

    expect(await screen.findByRole('alert')).toBeInTheDocument();
  });

  it('copies the path on request', async () => {
    // A long path read off a screen and retyped into a terminal is where a recovery attempt
    // dies. One button removes that.
    fake.databaseRecovery = QUARANTINED;
    const user = await renderHub();

    await user.click(await screen.findByRole('button', { name: 'Copy path' }));

    await waitFor(() => expect(callsTo('copy_text').length).toBe(1));
    expect(callsTo('copy_text')[0]?.args).toEqual({ text: QUARANTINED.quarantinedPath });
  });

  it('sits above the hotkey banner, because lost data outranks a dead chord', async () => {
    fake.databaseRecovery = QUARANTINED;
    fake.hotkeyConflicts = [
      {
        surface: 'clipboard',
        accelerator: 'CmdOrCtrl+Shift+M',
        message: 'already in use',
        settingKey: 'hotkey.surface.clipboard',
      },
    ];
    await renderHub();

    await screen.findByRole('alert');
    const banners = Array.from(document.querySelectorAll('.dibs-hub-banner'));
    expect(banners.length).toBeGreaterThanOrEqual(2);
    expect(within(banners[0] as HTMLElement).getByText(/could not be read/)).toBeInTheDocument();
  });

  it('draws nothing on an ordinary launch', async () => {
    // Every other test in this file's neighbours asserts against this state without saying so,
    // which is exactly why it is worth one explicit test.
    await renderHub();
    await waitFor(() => expect(callsTo('database_recovery').length).toBeGreaterThan(0));

    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
  });
});

const DAMAGE = {
  reason:
    'the daily integrity check: row 61 missing from index idx_clips_pinned_last_copied',
};

describe('damage found while Dibs runs', () => {
  it('says so, and what the next start will do', async () => {
    // `store::integrity` marks the file and the next launch moves it aside: an empty history at
    // the next start is a surprise unless the user heard it from Dibs first.
    fake.databaseDamage = DAMAGE;
    await renderHub();

    const banner = await screen.findByRole('alert');
    expect(banner).toHaveTextContent('found damage');
    expect(banner).toHaveTextContent('next time it starts');
    expect(banner).toHaveTextContent('keeps the damaged file');
  });

  it('appears in a panel already open when the daily check finds it', async () => {
    // The check runs while Dibs is idle, which is often with the panel left open; the event is
    // what reaches it, since the mount's read came back empty.
    await renderHub();
    await waitFor(() => expect(callsTo('database_damage').length).toBeGreaterThan(0));
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();

    act(() => emitMock('database:damaged', DAMAGE));

    expect(await screen.findByRole('alert')).toHaveTextContent('found damage');
  });

  it('draws nothing in an ordinary session', async () => {
    await renderHub();
    await waitFor(() => expect(callsTo('database_damage').length).toBeGreaterThan(0));

    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
  });
});
