/**
 * Hiding a clip's contents, and showing them again.
 *
 * "there is still no feature to be able to set a named text clip to a secret or change it
 * back from a secret."
 *
 * The store-side guarantees — that `previewText` becomes the *name*, that the contents stop
 * matching a search, that the flavour is untouched so it still pastes — are asserted in
 * `src-tauri/src/store/clips.rs`. This file asserts the half only the assembled surface can
 * show: that the chord reaches the row the user is looking at, that the row says it is
 * hidden in more than one way, and that the label follows the state rather than being a
 * fixed word.
 */
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { callsTo, defaultFakeSettings, fake, makeClip, resetFake } from './testing';

/** A named clip, which is the shape the feature is for. */
const NAMED = makeClip({
  id: 'c1',
  previewText: 'ghp_averyrealsecrettoken',
  pinned: true,
  meta: { label: 'prod deploy token' },
});

/** The same clip after Rust has hidden it: the preview *is* the name now. */
const HIDDEN = makeClip({
  id: 'c1',
  previewText: 'prod deploy token',
  pinned: true,
  meta: { label: 'prod deploy token', secret: true },
});

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
});

async function renderWith(clips: Clip[]) {
  fake.clips = clips.map((c) => ({ ...c }));
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  return user;
}

function rows(): HTMLElement[] {
  return screen.queryAllByRole('option');
}

describe('hiding a clip', () => {
  it('sends the state explicitly rather than asking the backend to toggle', async () => {
    // A blind toggle flips the wrong way whenever the list is one `clip:updated` behind, and
    // the row on screen is the user's evidence for which way they meant. `toggle_pin`
    // predates that lesson; this does not repeat it.
    const user = await renderWith([NAMED]);
    await user.keyboard('{Alt>}s{/Alt}');

    await waitFor(() => expect(callsTo('set_clip_secret').length).toBe(1));
    expect(callsTo('set_clip_secret')[0]?.args).toMatchObject({ clipId: 'c1', secret: true });
  });

  it('sends `false` for a clip that is already hidden', async () => {
    const user = await renderWith([HIDDEN]);
    await user.keyboard('{Alt>}s{/Alt}');

    await waitFor(() => expect(callsTo('set_clip_secret').length).toBe(1));
    expect(callsTo('set_clip_secret')[0]?.args).toMatchObject({ secret: false });
  });

  it('says what hiding removes and what it cannot recall', async () => {
    // HIDE-CONTRACT: direct copies are removed from kept conversations as an extra, while earlier
    // answer prose and bytes already delivered to a provider or another app are not retroactive.
    fake.conversationsCitingClip = { c1: 2 };
    const user = await renderWith([NAMED]);
    await user.keyboard('{Alt>}s{/Alt}');

    expect(
      await screen.findByText(
        'Hidden. 2 Ask conversations removed direct copies of this clip. Existing Ask answers, text already sent to a provider, and text pasted into another app cannot be recalled.',
      ),
    ).toBeInTheDocument();
    const order = fake.calls.map((c) => c.cmd).filter((cmd) => cmd === 'conversations_citing_clip' || cmd === 'set_clip_secret');
    expect(order).toEqual(['conversations_citing_clip', 'set_clip_secret']);
  });

  it('states the non-retroactive limit even when no kept conversation directly cited the clip', async () => {
    const user = await renderWith([NAMED]);
    await user.keyboard('{Alt>}s{/Alt}');
    expect(
      await screen.findByText(
        'Hidden. Existing Ask answers, text already sent to a provider, and text pasted into another app cannot be recalled.',
      ),
    ).toBeInTheDocument();

    await user.keyboard('{Alt>}s{/Alt}');
    await waitFor(() => expect(callsTo('set_clip_secret')).toHaveLength(2));
    expect(callsTo('conversations_citing_clip')).toHaveLength(1);
  });

  it('does nothing when there is no clip to hide', async () => {
    // The chord is live in an empty list too; it must not throw or send an id of `undefined`.
    const user = await renderWith([]);
    await user.keyboard('{Alt>}s{/Alt}');

    expect(callsTo('set_clip_secret')).toHaveLength(0);
  });
});

describe('a hidden row', () => {
  it('shows its name and a mask, never its contents', async () => {
    await renderWith([HIDDEN]);

    const row = rows()[0]!;
    expect(within(row).getByText('prod deploy token')).toBeInTheDocument();
    expect(within(row).getByLabelText('contents hidden')).toBeInTheDocument();
    // The assertion that matters. Rust already emptied the preview, and this is what
    // catches a renderer change that put the text back.
    expect(row.textContent).not.toContain('ghp_');
  });

  it('says so in more than one way', async () => {
    // Colour alone is not a signal some users receive, and the situation this feature is for
    // is someone *else* looking at the screen. The lock glyph and the mask are two channels;
    // neither is a colour.
    await renderWith([HIDDEN]);

    const row = rows()[0]!;
    expect(row.querySelector('.dibs-hub-secret-glyph')).not.toBeNull();
    expect(row.querySelector('.dibs-hub-secret-mask')).not.toBeNull();
  });

  it('falls back to naming its kind when it has no name', async () => {
    // Naming first is the better flow, but refusing to hide an unnamed clip would fail at the
    // one moment the feature is reached for. An empty row would read as broken.
    await renderWith([
      makeClip({ id: 'c2', previewText: '', pinned: true, meta: { secret: true } }),
    ]);

    // Scoped to the row: the preview pane says "Hidden." too, which is a *second* correct
    // occurrence rather than a duplicate — the pane's whole job is to say why it is empty.
    await waitFor(() => expect(rows()).toHaveLength(1));
    expect(within(rows()[0]!).getByText(/^Hidden /)).toBeInTheDocument();
  });

  it('is not masked when it is an ordinary clip', async () => {
    await renderWith([NAMED]);

    const row = rows()[0]!;
    expect(row.querySelector('.dibs-hub-secret-mask')).toBeNull();
    expect(row.textContent).toContain('ghp_');
  });
});

describe('the footer', () => {
  it('offers to hide an ordinary clip and to show a hidden one', async () => {
    // A toggle whose label never changes is a toggle you have to press to find out what it
    // does — which, for this one, means pressing it to discover it revealed something.
    await renderWith([NAMED]);
    expect(await screen.findByText('hide')).toBeInTheDocument();
    expect(screen.queryByText('show')).not.toBeInTheDocument();
  });

  it('reads "show" once the row is hidden', async () => {
    await renderWith([HIDDEN]);
    expect(await screen.findByText('show')).toBeInTheDocument();
    expect(screen.queryByText('hide')).not.toBeInTheDocument();
  });
});

describe('hiding a clip a command was given (owner decision 2026-11-05)', () => {
  it('says how many command runs no longer keep their output, counted before the hide, beside Ask’s', async () => {
    // `shell::forget_output_given` replaces what every run given the clip printed; afterwards none
    // keeps it, so the runs are counted first, as Ask's conversations are.
    fake.shellRunsGivenClip = { c1: { runIds: ['r1', 'r2'], newlyMasked: 2 } };
    fake.conversationsCitingClip = { c1: 1 };
    const user = await renderWith([NAMED]);
    await user.keyboard('{Alt>}s{/Alt}');

    expect(
      await screen.findByText(
        'Hidden. 1 Ask conversation removed direct copies of this clip. 2 command runs it was given to no longer keep their output. Existing Ask answers, text already sent to a provider, and text pasted into another app cannot be recalled.',
      ),
    ).toBeInTheDocument();
    const order = fake.calls.map((c) => c.cmd).filter((cmd) => cmd === 'shell_runs_given_clip' || cmd === 'set_clip_secret');
    expect(order).toEqual(['shell_runs_given_clip', 'set_clip_secret']);
    expect(callsTo('shell_runs_given_clip')[0]?.args).toEqual({ clipId: 'c1' });
  });

  it('does not recount runs whose output an earlier hide already removed', async () => {
    // Showing the clip restores its text, not command output that was securely erased.
    // The ids remain for stale shell cards, while the second hide's toast counts zero.
    fake.shellRunsGivenClip = { c1: { runIds: ['already-hidden'], newlyMasked: 0 } };
    const user = await renderWith([NAMED]);
    await user.keyboard('{Alt>}s{/Alt}');

    expect(
      await screen.findByText(
        'Hidden. Existing Ask answers, text already sent to a provider, and text pasted into another app cannot be recalled.',
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText(/command run/)).not.toBeInTheDocument();
  });

  it('says one run in the singular, and nothing of the shell when no run was given the clip or when showing one', async () => {
    fake.shellRunsGivenClip = { c1: { runIds: ['r1'], newlyMasked: 1 } };
    const user = await renderWith([NAMED]);
    await user.keyboard('{Alt>}s{/Alt}');
    expect(
      await screen.findByText(
        'Hidden. 1 command run it was given to no longer keeps its output. Existing Ask answers, text already sent to a provider, and text pasted into another app cannot be recalled.',
      ),
    ).toBeInTheDocument();

    fake.shellRunsGivenClip = {};
    await user.keyboard('{Alt>}s{/Alt}');
    expect(await screen.findByText('Contents shown again.')).toBeInTheDocument();
    expect(callsTo('shell_runs_given_clip'), 'showing a clip counts nothing').toHaveLength(1);
  });
});
