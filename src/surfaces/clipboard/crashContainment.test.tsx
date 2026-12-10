/**
 * A part that fails to draw takes only itself down.
 *
 * Each window was one React root with no error boundary, so any render error anywhere — one bad
 * answer, one clip the preview choked on, one IPC answer in an unexpected shape (two have
 * shipped) — unmounted the whole hub and left a blank always-on-top panel. Here each guarded
 * part is made to throw on demand, and the claim is always two-sided: the fallback says what
 * failed, *and* the rest of the hub still does its job.
 */
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent, { type UserEvent } from '@testing-library/user-event';
import type { ComponentProps } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const crash = vi.hoisted(() => ({
  ask: false,
  settings: false,
  actions: false,
  preview: false,
  image: false,
}));

vi.mock('../../ipc/client', () => import('./testing'));

vi.mock('../ask/AskSurface', async (importOriginal) => {
  const real = await importOriginal<typeof import('../ask/AskSurface')>();
  return {
    ...real,
    AskSurface: (props: ComponentProps<typeof real.AskSurface>) => {
      if (crash.ask) throw new Error('Ask broke');
      return <real.AskSurface {...props} />;
    },
  };
});
vi.mock('../settings/SettingsSurface', async (importOriginal) => {
  const real = await importOriginal<typeof import('../settings/SettingsSurface')>();
  return {
    ...real,
    SettingsSurface: (props: ComponentProps<typeof real.SettingsSurface>) => {
      if (crash.settings) throw new Error('Settings broke');
      return <real.SettingsSurface {...props} />;
    },
  };
});
vi.mock('../actions/ActionsPanel', async (importOriginal) => {
  const real = await importOriginal<typeof import('../actions/ActionsPanel')>();
  return {
    ...real,
    ActionsPanel: (props: ComponentProps<typeof real.ActionsPanel>) => {
      if (crash.actions) throw new Error('the panel broke');
      return <real.ActionsPanel {...props} />;
    },
  };
});
vi.mock('./ClipPreview', async (importOriginal) => {
  const real = await importOriginal<typeof import('./ClipPreview')>();
  return {
    ...real,
    ClipPreview: (props: ComponentProps<typeof real.ClipPreview>) => {
      if (crash.preview) throw new Error('the preview broke');
      return <real.ClipPreview {...props} />;
    },
  };
});
vi.mock('./ImageViewer', async (importOriginal) => {
  const real = await importOriginal<typeof import('./ImageViewer')>();
  return {
    ...real,
    ImageViewer: (props: ComponentProps<typeof real.ImageViewer>) => {
      if (crash.image) throw new Error('the viewer broke');
      return <real.ImageViewer {...props} />;
    },
  };
});

import { ClipboardSurface } from './ClipboardSurface';
import {
  callsTo,
  defaultFakeSettings,
  emitMock,
  fake,
  makeClip,
  resetFake,
  withAiProvider,
} from './testing';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
  for (const key of Object.keys(crash) as (keyof typeof crash)[]) crash[key] = false;
  vi.spyOn(console, 'error').mockImplementation(() => {});
});

afterEach(() => {
  vi.restoreAllMocks();
});

async function renderHub(initialMode?: 'clips'): Promise<UserEvent> {
  fake.clips = [
    makeClip({ id: 'one', previewText: 'first clip' }),
    makeClip({ id: 'two', previewText: 'second clip' }),
  ];
  const user = userEvent.setup();
  render(<ClipboardSurface initialMode={initialMode} />);
  await screen.findAllByRole('option');
  return user;
}

/** ↵ pastes the selected clip: the proof that the hub's own keymap is alive. */
async function pastesOnEnter(user: UserEvent): Promise<void> {
  const before = callsTo('paste_clip').length;
  await user.keyboard('{Enter}');
  await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(before + 1));
}

describe('a part that fails to draw', () => {
  it('Ask: the tab says so and offers to try again, and the other tabs still work', async () => {
    fake.settings['ai.enabled'] = true;
    withAiProvider();
    crash.ask = true;
    const user = await renderHub();

    await user.keyboard('{Meta>}5{/Meta}');
    expect(await screen.findByText('Ask could not be drawn.')).toBeInTheDocument();
    expect(screen.getByText('Ask broke')).toBeInTheDocument();

    await user.keyboard('{Meta>}1{/Meta}');
    await waitFor(() => expect(screen.getAllByRole('option').length).toBeGreaterThan(0));
    await pastesOnEnter(user);

    crash.ask = false;
    await user.keyboard('{Meta>}5{/Meta}');
    await user.click(await screen.findByRole('button', { name: 'Try again' }));
    expect(await screen.findByLabelText('Ask AI')).toBeInTheDocument();
  });

  it('Settings: the pane says so, ⎋ still closes it, and the list still pastes', async () => {
    crash.settings = true;
    const user = await renderHub();

    await user.keyboard('{Meta>},{/Meta}');
    expect(await screen.findByText('Settings could not be drawn.')).toBeInTheDocument();

    await user.keyboard('{Escape}');
    await waitFor(() => expect(screen.queryByText('Settings could not be drawn.')).toBeNull());
    expect(callsTo('hide_surface')).toHaveLength(0);
    await pastesOnEnter(user);
  });

  it('the first-run Tour: a Tour that failed to draw is not acknowledged, so it comes back', async () => {
    crash.settings = true;
    fake.pendingPane = 'tour';
    await renderHub();

    expect(await screen.findByText('Settings could not be drawn.')).toBeInTheDocument();
    expect(callsTo('tour_shown')).toHaveLength(0);
  });

  it('the actions overlay: its fallback holds the keyboard, closes on ⎋, and the list comes back', async () => {
    crash.actions = true;
    const user = await renderHub();

    await user.keyboard('{ArrowRight}');
    const overlay = await screen.findByText('The actions could not be drawn.');
    expect(overlay).toBeInTheDocument();
    // ↵ is not a paste while it is up — the keymap stood down for the overlay, as it should.
    await user.keyboard('{Enter}');
    expect(callsTo('paste_clip')).toHaveLength(0);

    await user.keyboard('{Escape}');
    await waitFor(() => expect(screen.queryByText('The actions could not be drawn.')).toBeNull());
    expect(callsTo('hide_surface')).toHaveLength(0);
    await pastesOnEnter(user);
  });

  it('the preview: the pane says so and the list beside it still moves and pastes', async () => {
    fake.settings['appearance.previewAutoOpen'] = true;
    crash.preview = true;
    const user = await renderHub('clips');

    const pane = await screen.findByLabelText('Preview');
    expect(within(pane).getByText('This preview could not be drawn.')).toBeInTheDocument();
    await user.keyboard('{ArrowDown}');
    await pastesOnEnter(user);
    expect(callsTo('paste_clip').at(-1)!.args).toMatchObject({ id: 'two' });
  });

  it('the image viewer: it says so, closes on ⎋, and the list comes back', async () => {
    crash.image = true;
    const user = await renderHub('clips');
    fake.clips.unshift(
      makeClip({
        id: 'pic',
        kind: 'image',
        previewText: 'PNG image 10×10',
        flavors: [{ uti: 'public.png', byteSize: 100 as unknown as bigint, inline: true }],
      }),
    );
    // Reload so the image clip is in the list, then open it full size with the preview chord.
    act(() => emitMock('clip:added', fake.clips[0]!));
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(3));
    await user.keyboard('{Meta>}[KeyY]{/Meta}');

    expect(await screen.findByText('This image could not be drawn.')).toBeInTheDocument();
    await user.keyboard('{Escape}');
    await waitFor(() => expect(screen.queryByText('This image could not be drawn.')).toBeNull());
    expect(callsTo('hide_surface')).toHaveLength(0);
    await pastesOnEnter(user);
  });
});
