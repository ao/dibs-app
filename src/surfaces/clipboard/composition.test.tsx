/**
 * Typing Japanese, Chinese or Korean into the clipboard window.
 *
 * `ClipboardSurface.test.tsx` already holds what a composition does to the *query* (the
 * `a composition whose end is lost` block) and `DIBS-430`'s Tier 1 file holds the keys while
 * the composition is open. This file holds the two keys that **end** one, because those are
 * the ones WebKit delivers in a shape nothing here used to recognise.
 *
 * WebKit on macOS runs the input method before it dispatches the DOM `keydown`
 * (`EventHandler::internalKeyEvent`), so the ↵ that accepts 日本 and the ⎋ that dismisses
 * the candidate window reach the page *after* `compositionend` — `isComposing` is already
 * false, and `keyCode` 229 is the only sign that the input method took the key. Every
 * keymap that read only `isComposing` pasted the selected clip on the first and hid the
 * window on the second. See `isImeKeystroke` for the sources.
 *
 * Each test ends on the control — the user's own key, which must still work — because a
 * "nothing happened" assertion is also satisfied by a panel that has stopped listening.
 */
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { callsTo, defaultFakeSettings, fake, makeClip, resetFake } from './testing';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
});

async function renderSurface(clips: Clip[]): Promise<UserEvent> {
  fake.clips = clips.map((clip) => ({ ...clip }));
  const user = userEvent.setup();
  render(<ClipboardSurface initialMode="clips" />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  await screen.findAllByRole('option');
  return user;
}

function searchField(): HTMLInputElement {
  return screen.getByLabelText('Search clipboard history') as HTMLInputElement;
}

/** The key the input method handled, as WebKit delivers it once the composition is over. */
const JUST_ENDED = { isComposing: false, keyCode: 229 } as const;
/** The same key mid-composition, which is the shape Chromium and the spec use. */
const COMPOSING = { isComposing: true, keyCode: 229 } as const;

const CLIPS = [
  makeClip({ id: 'a', previewText: 'alpha one' }),
  makeClip({ id: 'b', previewText: 'beta two' }),
];

/** Open and commit a composition in the search field, the way WebKit orders it. */
function composeAndCommit(field: HTMLInputElement, value: string): void {
  fireEvent.compositionStart(field);
  fireEvent.change(field, { target: { value } });
  fireEvent.compositionEnd(field, { target: { value }, data: value });
}

describe('the search field, as a composition ends', () => {
  it('does not paste on the ↵ that accepted the candidate', async () => {
    await renderSurface(CLIPS);
    const field = searchField();

    composeAndCommit(field, 'a');
    fireEvent.keyDown(field, { key: 'Enter', code: 'Enter', ...JUST_ENDED });

    expect(callsTo('paste_clip')).toHaveLength(0);
    expect(callsTo('hide_surface')).toHaveLength(0);

    // The control: the user's next ↵ is theirs, and pastes.
    fireEvent.keyDown(field, { key: 'Enter', code: 'Enter', keyCode: 13 });
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
  });

  it('does not hide the window on the ⎋ that dismissed the candidates', async () => {
    await renderSurface(CLIPS);
    const field = searchField();

    composeAndCommit(field, 'a');
    fireEvent.keyDown(field, { key: 'Escape', code: 'Escape', ...JUST_ENDED });

    expect(callsTo('hide_surface')).toHaveLength(0);
    expect(field).toHaveValue('a');

    // The control: the user's own ⎋ still does what ⎋ does with text in the field, which is
    // to clear it (design G8: the text, then the chip, then the window).
    fireEvent.keyDown(field, { key: 'Escape', code: 'Escape', keyCode: 27 });
    await waitFor(() => expect(field).toHaveValue(''));
    expect(callsTo('hide_surface')).toHaveLength(0);
  });
});

/**
 * A name is the one string in a clip the user wrote themselves, so it is the string most
 * likely to be in their own language. The rename field's ↵ saves and its ⎋ cancels — and
 * those are the two keys a composition ends on, so the first candidate a Japanese user
 * accepted saved a half-typed name, and the first one they dismissed threw the whole name
 * away.
 */
describe('naming a clip in a language that composes', () => {
  const token = () => makeClip({ id: 'tok', previewText: 'sk-live-8f2b91c04ad7e6' });

  function nameField(): HTMLInputElement {
    return screen.getByLabelText('Name this clip') as HTMLInputElement;
  }

  it('saves nothing on the ↵ that accepts a candidate, and saves on the next one', async () => {
    const user = await renderSurface([token()]);
    await user.keyboard('{Alt>}[KeyR]{/Alt}');
    await user.type(nameField(), '会議');

    fireEvent.keyDown(nameField(), { key: 'Enter', code: 'Enter', ...COMPOSING });
    fireEvent.keyDown(nameField(), { key: 'Enter', code: 'Enter', ...JUST_ENDED });

    expect(callsTo('set_clip_label')).toHaveLength(0);
    expect(nameField()).toHaveValue('会議');

    fireEvent.keyDown(nameField(), { key: 'Enter', code: 'Enter', keyCode: 13 });
    await waitFor(() => expect(callsTo('set_clip_label')).toHaveLength(1));
    expect(callsTo('set_clip_label')[0]!.args).toMatchObject({ label: '会議' });
  });

  it('keeps the name on the ⎋ that dismisses a candidate, and cancels on the next one', async () => {
    const user = await renderSurface([token()]);
    await user.keyboard('{Alt>}[KeyR]{/Alt}');
    await user.type(nameField(), '会議');

    fireEvent.keyDown(nameField(), { key: 'Escape', code: 'Escape', ...COMPOSING });
    fireEvent.keyDown(nameField(), { key: 'Escape', code: 'Escape', ...JUST_ENDED });

    expect(nameField()).toHaveValue('会議');
    // Not handed on, either: the window's own ⎋ would hide the panel.
    expect(callsTo('hide_surface')).toHaveLength(0);

    fireEvent.keyDown(nameField(), { key: 'Escape', code: 'Escape', keyCode: 27 });
    await waitFor(() => expect(screen.queryByLabelText('Name this clip')).toBeNull());
    expect(callsTo('set_clip_label')).toHaveLength(0);
  });
});
