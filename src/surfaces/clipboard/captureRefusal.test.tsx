/**
 * "That copy was too large to record" — the banner, and the silence when there is none.
 *
 * TKT-057: a copy larger than the history's byte budget used to be stored and then deleted by
 * the eviction pass its own capture triggered, after that pass had deleted every other unpinned
 * clip. The row appeared and vanished and nothing was said. It is now refused up front
 * (`src-tauri/src/capture/limits.rs`) — which is only better if the user is told, because a copy
 * that is absent from the history looks exactly like a capture that never happened.
 *
 * The same shape as the hotkey banner (`AGENTS.md` §1.1): a Rust struct, a command, a banner
 * that names the problem and offers the fix.
 */
import { render, renderHook, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { CaptureRefusal } from '@dibs/api';
import { act } from 'react';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { useCaptureRefusal } from './useCaptureRefusal';
import { callsTo, defaultFakeSettings, emitMock, fake, makeClip, resetFake } from './testing';

const REFUSED: CaptureRefusal = {
  id: 7,
  at: '2026-10-13T12:02:00.000Z',
  appName: 'Photos',
  bytes: 3_100_000_000,
  flavorLimit: null,
  totalLimit: 2_147_483_648,
  pinnedBytes: 0,
  totalNeeded: 3_100_000_000,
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

describe('a copy too large to record', () => {
  it('says so when the panel opens, naming the copy and the number that would keep it', async () => {
    // The refusal happens while the panel is hidden — the user copied in another app — so
    // the panel has to ask on mount rather than rely on having heard the event.
    fake.captureRefusal = REFUSED;
    await renderHub();

    const banner = (await screen.findByText(/was not recorded/)).closest('.dibs-hub-banner');
    expect(banner).not.toBeNull();
    expect(banner).toHaveTextContent('Photos');
    expect(banner).toHaveTextContent('3.1 GB');
    expect(banner).toHaveTextContent('Maximum total size');
    expect(banner).toHaveTextContent('3100000000');
  });

  it('appears when a copy is refused while the panel is already open', async () => {
    await renderHub();
    expect(screen.queryByText(/was not recorded/)).toBeNull();

    act(() => emitMock('capture:refused', REFUSED));

    expect(await screen.findByText(/was not recorded/)).toBeInTheDocument();
  });

  it('offers the fix, and it goes to the Storage settings', async () => {
    fake.captureRefusal = REFUSED;
    const user = await renderHub();

    await user.click(await screen.findByRole('button', { name: 'Storage settings' }));

    expect(await screen.findByRole('tab', { name: 'Storage' })).toHaveAttribute(
      'aria-selected',
      'true',
    );
  });

  it('can be dismissed, and dismisses the refusal it drew rather than whichever is newest', async () => {
    // The banner sends back the `id` it rendered, so a copy refused between the render and the
    // click is not cleared unseen — not `at`, which two refusals in one second share. Rust's
    // `LastRefusal::dismiss` keys on the same field.
    fake.captureRefusal = REFUSED;
    const user = await renderHub();

    await user.click(await screen.findByRole('button', { name: 'Dismiss' }));

    expect(callsTo('dismiss_capture_refusal').map((c) => c.args.id)).toEqual([REFUSED.id]);
    await waitFor(() => expect(screen.queryByText(/was not recorded/)).toBeNull());
  });

  it('draws nothing on an ordinary session', async () => {
    await renderHub();

    expect(screen.queryByText(/was not recorded/)).toBeNull();
  });
});

describe('dismissing', () => {
  it('leaves a refusal that arrived in the same second as the one dismissed', async () => {
    // Two refusals one second apart print the same `at`, which has second precision. Keyed on
    // `at`, dismissing the first hid the second too, so it was never seen; keyed on `id`, the
    // newer one stays on screen.
    fake.captureRefusal = REFUSED;
    const { result } = renderHook(() => useCaptureRefusal());
    await waitFor(() => expect(result.current.refusal).toEqual(REFUSED));
    const drawn = result.current.refusal!;
    const sameSecond: CaptureRefusal = { ...REFUSED, id: REFUSED.id + 1 };
    await waitFor(() => {
      act(() => emitMock('capture:refused', sameSecond));
      expect(result.current.refusal).toEqual(sameSecond);
    });

    act(() => result.current.dismiss(drawn));

    expect(result.current.refusal).toEqual(sameSecond);
  });
});
