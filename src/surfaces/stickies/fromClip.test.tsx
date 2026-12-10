/**
 * "Make a note" and "Make a sticky" on a clip, as the hub runs them: the verb's view, the note
 * made of the clip, where it opens, the toast that names it and its Undo — once per ↵, and never
 * on ⌘Z.
 *
 * What Rust decides — which clips are offered (never a hidden one), what the note holds, the
 * refusals — is asserted in `src-tauri/src/stickies/from_clip.rs`.
 */
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent, { type UserEvent } from '@testing-library/user-event';
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', () => import('../clipboard/testing'));

import { ClipboardSurface } from '../clipboard/ClipboardSurface';
import { callsTo, defaultFakeSettings, fake, holdCommand, makeClip, resetFake } from '../clipboard/testing';
import { makeFromClip, NOTE_FROM_CLIP_VIEW, STICKY_FROM_CLIP_VIEW, type FromClipHost } from './fromClip';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
});

const CLIPS: Clip[] = [
  makeClip({ id: 'one', previewText: 'Call the bank\nabout the card' }),
  makeClip({ id: 'two', previewText: 'second clip' }),
];

async function renderHub(): Promise<UserEvent> {
  fake.clips = CLIPS.map((clip) => ({ ...clip }));
  const user = userEvent.setup();
  render(<ClipboardSurface initialMode="clips" />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  await screen.findAllByRole('option');
  return user;
}

const toast = () => document.querySelector('.dibs-toast');

/** → on the selected clip, then ↵ on the verb called `title`. */
async function runVerb(user: UserEvent, id: string, title: string, view: string) {
  fake.actions = [...fake.actions, { id, title, kind: 'clip' }];
  fake.actionResult = { type: 'reveal', view };
  await user.keyboard('{ArrowRight}');
  const panel = await waitFor(() => {
    const open = document.querySelector<HTMLElement>('.dibs-actions-root[data-variant="overlay"]');
    expect(open).not.toBeNull();
    return open!;
  });
  await within(panel).findByText(title);
  const verbs = within(panel).getAllByRole('option');
  const at = verbs.findIndex((option) => (option.textContent ?? '').includes(title));
  for (let i = 0; i < at; i += 1) await user.keyboard('{ArrowDown}');
  await user.keyboard('{Enter}');
}

describe('Make a note', () => {
  it('makes a note of the clip, opens it in Notes, and the toast names it and offers Undo', async () => {
    const user = await renderHub();
    await runVerb(user, 'note.fromClip', 'Make a note', NOTE_FROM_CLIP_VIEW);
    await waitFor(() => expect(callsTo('note_from_clip')).toHaveLength(1));
    expect(callsTo('note_from_clip')[0]!.args).toEqual({ clipId: 'one', sticky: false });
    const body = (await screen.findByLabelText('Note')) as HTMLTextAreaElement;
    expect(body.value).toBe('Call the bank\nabout the card');
    await waitFor(() => expect(toast()).toHaveTextContent('Made a note “Call the bank”.'));
    // Copied, not moved: the clip is still in the history, as it was.
    expect(fake.clips.map((clip) => clip.id)).toEqual(['one', 'two']);
  });

  it('Undo deletes the note it made and closes its editor, once however often it is clicked', async () => {
    const user = await renderHub();
    await runVerb(user, 'note.fromClip', 'Make a note', NOTE_FROM_CLIP_VIEW);
    await screen.findByLabelText('Note');
    const undo = await waitFor(() => within(toast() as HTMLElement).getByRole('button', { name: 'Undo' }));
    // A double-click is one Undo.
    fireEvent.click(undo);
    fireEvent.click(undo);
    await waitFor(() => expect(callsTo('note_from_clip_undo')).toHaveLength(1));
    await waitFor(() => expect(screen.queryByLabelText('Note')).not.toBeInTheDocument());
    expect(callsTo('note_from_clip_undo')).toHaveLength(1);
    expect(fake.notes).toHaveLength(0);
    await waitFor(() => expect(toast()).toHaveTextContent('Deleted “Call the bank”.'));
  });

  it('Undo leaves the note when words were typed into it since, and says so', async () => {
    const user = await renderHub();
    await runVerb(user, 'note.fromClip', 'Make a note', NOTE_FROM_CLIP_VIEW);
    const body = (await screen.findByLabelText('Note')) as HTMLTextAreaElement;
    const undo = await waitFor(() => within(toast() as HTMLElement).getByRole('button', { name: 'Undo' }));
    await user.type(body, ' — and the car');
    await user.click(undo);
    await waitFor(() => expect(toast()).toHaveTextContent('was changed after it was made, so Undo left it'));
    expect(fake.notes).toHaveLength(1);
    expect(fake.notes[0]!.body).toContain('and the car');
  });
});

describe('Make a sticky', () => {
  it('makes the note and its sticky, keeps the hub in front, and the toast names it and offers Undo', async () => {
    const user = await renderHub();
    await runVerb(user, 'sticky.fromClip', 'Make a sticky', STICKY_FROM_CLIP_VIEW);
    await waitFor(() => expect(callsTo('note_from_clip')).toHaveLength(1));
    expect(callsTo('note_from_clip')[0]!.args).toEqual({ clipId: 'one', sticky: true });
    await waitFor(() => expect(toast()).toHaveTextContent('Made a sticky “Call the bank”.'));
    expect(fake.stickies.size).toBe(1);
    // Not a second editor in the hub: the note is the sticky's.
    expect(screen.queryByLabelText('Note')).not.toBeInTheDocument();
    expect(callsTo('hide_surface')).toHaveLength(0);
    await user.click(within(toast() as HTMLElement).getByRole('button', { name: 'Undo' }));
    await waitFor(() => expect(toast()).toHaveTextContent('Deleted “Call the bank” and closed its sticky.'));
    expect(fake.stickies.size).toBe(0);
    expect(fake.notes).toHaveLength(0);
  });

  /** Bug class 3: the toast's Undo is a button only — ⌘Z is still the clips' undo-delete. */
  it('leaves ⌘Z to the clips: a delete before it is what ⌘Z puts back, and the sticky stays', async () => {
    const user = await renderHub();
    await user.keyboard('{ArrowDown}');
    await user.keyboard('{Alt>}[Backspace]{/Alt}');
    await waitFor(() => expect(callsTo('delete_clip')).toHaveLength(1));
    await runVerb(user, 'sticky.fromClip', 'Make a sticky', STICKY_FROM_CLIP_VIEW);
    await waitFor(() => expect(toast()).toHaveTextContent('Made a sticky'));
    await user.keyboard('{Meta>}z{/Meta}');
    await waitFor(() => expect(callsTo('undo_delete')).toHaveLength(1));
    expect(callsTo('note_from_clip_undo')).toHaveLength(0);
    expect(fake.stickies.size).toBe(1);
  });

  it('says why when Rust refuses, and makes nothing', async () => {
    const user = await renderHub();
    fake.clips[0]!.meta = { secret: true };
    await runVerb(user, 'sticky.fromClip', 'Make a sticky', STICKY_FROM_CLIP_VIEW);
    await waitFor(() =>
      expect(toast()).toHaveTextContent('Could not make a sticky from the clip: A hidden clip cannot become a note — show it first.'),
    );
    expect(fake.notes).toHaveLength(0);
    expect(fake.stickies.size).toBe(0);
  });
});

// ── The re-check of st040 (PROBE-4): Undo of a made note under words the editor could not save ──
describe('Undo under an unsaved draft', () => {
  it('does not delete the note, and says why (PROBE-4)', async () => {
    fake.clips = CLIPS.map((clip) => ({ ...clip }));
    const notify = vi.fn();
    const host: FromClipHost = {
      openInNotes: vi.fn(),
      notify,
      flushEditor: () => Promise.resolve('Could not save this note: disk full'),
      closeEditor: vi.fn(),
    };
    makeFromClip(NOTE_FROM_CLIP_VIEW, 'one', host);
    await waitFor(() => expect(notify).toHaveBeenCalledTimes(1));
    const action = notify.mock.calls[0]![2] as { onActivate: () => void };
    action.onActivate();
    await waitFor(() => expect(notify).toHaveBeenCalledTimes(2));
    expect(callsTo('note_from_clip_undo')).toHaveLength(0);
    expect(notify.mock.calls[1]![0]).toBe('“Call the bank” was not taken back — Could not save this note: disk full.');
    expect(fake.notes).toHaveLength(1);
  });
});

describe('once per ↵', () => {
  /** Bug class 5: a second ↵ or click while the first is with Rust makes nothing more. */
  it('makes exactly one note for two activations in flight at once', async () => {
    resetFake();
    fake.clips = CLIPS.map((clip) => ({ ...clip }));
    const release = holdCommand('note_from_clip');
    const notify = vi.fn();
    const host: FromClipHost = {
      openInNotes: vi.fn(),
      notify,
      flushEditor: () => Promise.resolve(null),
      closeEditor: vi.fn(),
    };
    makeFromClip(NOTE_FROM_CLIP_VIEW, 'one', host);
    makeFromClip(NOTE_FROM_CLIP_VIEW, 'one', host);
    makeFromClip(STICKY_FROM_CLIP_VIEW, 'one', host);
    release();
    await waitFor(() => expect(notify).toHaveBeenCalledTimes(1));
    expect(callsTo('note_from_clip')).toHaveLength(1);
    expect(fake.notes).toHaveLength(1);
    // Once it has answered, the clip can be made a note again.
    makeFromClip(NOTE_FROM_CLIP_VIEW, 'one', host);
    await waitFor(() => expect(callsTo('note_from_clip')).toHaveLength(2));
  });

  /**
   * The toast's Undo, activated twice before the first has answered — a double-click the toast
   * itself did not swallow, or two toasts' worth of the same action: one delete.
   */
  it('undoes once for two activations of the same Undo', async () => {
    resetFake();
    fake.clips = CLIPS.map((clip) => ({ ...clip }));
    const notify = vi.fn();
    const host: FromClipHost = {
      openInNotes: vi.fn(),
      notify,
      flushEditor: () => Promise.resolve(null),
      closeEditor: vi.fn(),
    };
    makeFromClip(NOTE_FROM_CLIP_VIEW, 'one', host);
    await waitFor(() => expect(notify).toHaveBeenCalledTimes(1));
    const action = notify.mock.calls[0]![2] as { label: string; onActivate: () => void };
    expect(action.label).toBe('Undo');
    action.onActivate();
    action.onActivate();
    await waitFor(() => expect(notify).toHaveBeenCalledTimes(2));
    // Every turn of the queue a second Undo would have taken, bounded: still one.
    for (let turn = 0; turn < 10; turn += 1) await new Promise((resolve) => setTimeout(resolve, 0));
    expect(callsTo('note_from_clip_undo')).toHaveLength(1);
    expect(notify).toHaveBeenCalledTimes(2);
    expect(fake.notes).toHaveLength(0);
  });
});
