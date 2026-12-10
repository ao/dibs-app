/**
 * "Copy text from image", "Make a note from image text" and "Make a sticky from image text", as
 * the hub runs them: the verb's view, "Reading the text…" while Rust reads, what each says it did,
 * the note's toast and its Undo — and once per ↵ while a read is in flight.
 *
 * What Rust decides — which images are offered (never a hidden one), where the text comes from,
 * whether it is kept, the refusals — is asserted in `src-tauri/src/recall/image_text.rs` and
 * `src-tauri/src/stickies/from_clip.rs`.
 */
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent, { type UserEvent } from '@testing-library/user-event';
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { callsTo, defaultFakeSettings, fake, holdCommand, makeClip, resetFake } from './testing';
import type { FromClipHost } from '../stickies/fromClip';
import {
  COPY_IMAGE_TEXT_VIEW,
  imageCopyMessage,
  NO_TEXT,
  NOTE_FROM_IMAGE_VIEW,
  READING,
  readImageText,
  STICKY_FROM_IMAGE_VIEW,
} from './imageText';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
});

const PNG = [{ uti: 'public.png', byteSize: 2048 as unknown as bigint, inline: true }];

function picture(id: string, ocrText: string | null, meta: Record<string, unknown> = {}): Clip {
  return makeClip({
    id,
    kind: 'image',
    previewText: 'PNG image 800×600',
    flavors: PNG,
    meta: ocrText === null ? meta : { ...meta, ocrText },
  });
}

async function renderHub(clips: Clip[]): Promise<UserEvent> {
  fake.clips = clips.map((clip) => ({ ...clip }));
  const user = userEvent.setup();
  render(<ClipboardSurface initialMode="clips" />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  await screen.findAllByRole('option');
  return user;
}

const toast = () => document.querySelector('.dibs-toast');

/** → on the selected clip, then ↵ on the verb called `title`. */
async function runVerb(user: UserEvent, id: string, title: string, view: string) {
  fake.actions = [...fake.actions, { id, title, kind: 'clip', appliesToKinds: ['image'] }];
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

function host(): FromClipHost & { notify: ReturnType<typeof vi.fn> } {
  return {
    openInNotes: vi.fn(),
    notify: vi.fn(),
    flushEditor: () => Promise.resolve(null),
    closeEditor: vi.fn(),
  };
}

describe('Copy text from image', () => {
  it('says it is reading, then that the text was copied and kept', async () => {
    const user = await renderHub([picture('shot', 'INVOICE 4471\nTotal due: 120 AED\n\nThank you')]);
    const release = holdCommand('copy_image_text');
    await runVerb(user, 'image.copyText', 'Copy text from image', COPY_IMAGE_TEXT_VIEW);
    await waitFor(() => expect(toast()).toHaveTextContent(READING));
    expect(callsTo('copy_image_text')[0]!.args).toEqual({ clipId: 'shot' });
    release();
    // The count is what tells the user Vision read the whole invoice (812e44f8 said it; R16G-9).
    await waitFor(() => expect(toast()).toHaveTextContent('Copied and kept 3 lines from the image.'));
  });

  it('reports a successful image copy that history refused as information', async () => {
    fake.imageCopyOutcome = {
      lines: 2,
      outcome: {
        copied: true,
        kept: false,
        message: 'Copied, but not kept in your history — capture is paused.',
      },
    };
    const user = await renderHub([picture('shot', 'INVOICE 4471\nTotal due: 120 AED')]);
    await runVerb(user, 'image.copyText', 'Copy text from image', COPY_IMAGE_TEXT_VIEW);
    await waitFor(() =>
      expect(toast()).toHaveTextContent('Copied 2 lines from the image, but not kept in your history — capture is paused.'),
    );
    expect(toast()).not.toHaveTextContent('Neither copied nor kept');
  });

  it('says so when the picture has no text, and copies nothing', async () => {
    const user = await renderHub([picture('blank', null)]);
    await runVerb(user, 'image.copyText', 'Copy text from image', COPY_IMAGE_TEXT_VIEW);
    await waitFor(() => expect(toast()).toHaveTextContent('No text was found in this image.'));
  });

  it("says Rust's refusal where the user is looking", async () => {
    const user = await renderHub([picture('vault', 'hunter2', { secret: true })]);
    await runVerb(user, 'image.copyText', 'Copy text from image', COPY_IMAGE_TEXT_VIEW);
    await waitFor(() =>
      expect(toast()).toHaveTextContent("Neither copied nor kept — A hidden image's text is not read. Show it first."),
    );
    expect(toast()).not.toHaveTextContent('hunter2');
  });
});

describe('Make a note from image text', () => {
  it('makes a note of the text, opens it in Notes, and the toast names it and offers Undo', async () => {
    const user = await renderHub([picture('shot', 'Boarding pass\nDXB to LHR')]);
    await runVerb(user, 'note.fromImage', 'Make a note from image text', NOTE_FROM_IMAGE_VIEW);
    await waitFor(() => expect(callsTo('note_from_image')).toHaveLength(1));
    expect(callsTo('note_from_image')[0]!.args).toEqual({ clipId: 'shot', sticky: false });
    const body = (await screen.findByLabelText('Note')) as HTMLTextAreaElement;
    expect(body.value).toBe('Boarding pass\nDXB to LHR');
    await waitFor(() => expect(toast()).toHaveTextContent('Made a note “Boarding pass”.'));
    // Undo, double-clicked: one delete, and the editor goes with the note.
    const undo = within(toast() as HTMLElement).getByRole('button', { name: 'Undo' });
    fireEvent.click(undo);
    fireEvent.click(undo);
    await waitFor(() => expect(callsTo('note_from_clip_undo')).toHaveLength(1));
    await waitFor(() => expect(screen.queryByLabelText('Note')).not.toBeInTheDocument());
    expect(fake.notes).toHaveLength(0);
    await waitFor(() => expect(toast()).toHaveTextContent('Deleted “Boarding pass”.'));
    // Copied, not moved: the picture is still in the history.
    expect(fake.clips.map((clip) => clip.id)).toEqual(['shot']);
  });

  it('says so when the picture has no text, and makes nothing', async () => {
    const user = await renderHub([picture('blank', '')]);
    await runVerb(user, 'note.fromImage', 'Make a note from image text', NOTE_FROM_IMAGE_VIEW);
    await waitFor(() => expect(toast()).toHaveTextContent(NO_TEXT));
    expect(fake.notes).toHaveLength(0);
    expect(screen.queryByLabelText('Note')).not.toBeInTheDocument();
  });
});

describe('Make a sticky from image text', () => {
  it('makes the note and its sticky, keeps the hub in front, and Undo takes both back', async () => {
    const user = await renderHub([picture('shot', 'Gate 22\nBoards 14:05')]);
    await runVerb(user, 'sticky.fromImage', 'Make a sticky from image text', STICKY_FROM_IMAGE_VIEW);
    await waitFor(() => expect(toast()).toHaveTextContent('Made a sticky “Gate 22”.'));
    expect(callsTo('note_from_image')[0]!.args).toEqual({ clipId: 'shot', sticky: true });
    expect(fake.stickies.size).toBe(1);
    expect(screen.queryByLabelText('Note')).not.toBeInTheDocument();
    expect(callsTo('hide_surface')).toHaveLength(0);
    await user.click(within(toast() as HTMLElement).getByRole('button', { name: 'Undo' }));
    await waitFor(() => expect(toast()).toHaveTextContent('Deleted “Gate 22” and closed its sticky.'));
    expect(fake.stickies.size).toBe(0);
    expect(fake.notes).toHaveLength(0);
  });

  it('says why when Rust refuses, and makes nothing', async () => {
    const user = await renderHub([picture('vault', 'hunter2', { secret: true })]);
    await runVerb(user, 'sticky.fromImage', 'Make a sticky from image text', STICKY_FROM_IMAGE_VIEW);
    await waitFor(() =>
      expect(toast()).toHaveTextContent("Could not make a sticky from the image: A hidden image's text cannot become a note. Show it first."),
    );
    expect(fake.notes).toHaveLength(0);
    expect(fake.stickies.size).toBe(0);
  });

  /** Bug class 3: the toast's Undo is a button only — ⌘Z is still the clips' undo-delete. */
  it('leaves ⌘Z to the clips', async () => {
    const user = await renderHub([picture('shot', 'Gate 22'), makeClip({ id: 'two', previewText: 'second clip' })]);
    await user.keyboard('{ArrowDown}');
    await user.keyboard('{Alt>}[Backspace]{/Alt}');
    await waitFor(() => expect(callsTo('delete_clip')).toHaveLength(1));
    await runVerb(user, 'sticky.fromImage', 'Make a sticky from image text', STICKY_FROM_IMAGE_VIEW);
    await waitFor(() => expect(toast()).toHaveTextContent('Made a sticky'));
    await user.keyboard('{Meta>}z{/Meta}');
    await waitFor(() => expect(callsTo('undo_delete')).toHaveLength(1));
    expect(callsTo('note_from_clip_undo')).toHaveLength(0);
    expect(fake.stickies.size).toBe(1);
  });
});

describe('once per ↵, and never dropped', () => {
  /** Bug class 5: a second ↵ or click of the same verb while Rust reads makes nothing more. */
  it('reads an image once for the same verb pressed twice, and says it is reading each time', async () => {
    fake.clips = [picture('shot', 'Boarding pass')];
    const release = holdCommand('note_from_image');
    const h = host();
    readImageText(NOTE_FROM_IMAGE_VIEW, 'shot', h);
    readImageText(NOTE_FROM_IMAGE_VIEW, 'shot', h);
    expect(h.notify.mock.calls.map((call) => call[0])).toEqual([READING, READING]);
    release();
    await waitFor(() => expect(h.notify).toHaveBeenCalledTimes(3));
    expect(callsTo('note_from_image')).toHaveLength(1);
    expect(fake.notes).toHaveLength(1);
    // Once it has answered, the image can be read again.
    readImageText(NOTE_FROM_IMAGE_VIEW, 'shot', h);
    await waitFor(() => expect(callsTo('note_from_image')).toHaveLength(2));
  });

  /**
   * The re-check of img-text (#2, probe P7): Make a note pressed while Copy reads the same image was
   * dropped, and nothing said so. It waits its turn now, and each says what it did, in the order
   * they were pressed.
   */
  it('runs a different verb on the same image after the read in flight, and says what each did', async () => {
    fake.clips = [picture('shot', 'Boarding pass')];
    const release = holdCommand('copy_image_text');
    const h = host();
    readImageText(COPY_IMAGE_TEXT_VIEW, 'shot', h);
    readImageText(NOTE_FROM_IMAGE_VIEW, 'shot', h);
    readImageText(STICKY_FROM_IMAGE_VIEW, 'shot', h);
    await waitFor(() => expect(callsTo('copy_image_text')).toHaveLength(1));
    // Every turn of the queue a note would have needed to start, bounded: none started.
    for (let turn = 0; turn < 10; turn += 1) await new Promise((resolve) => setTimeout(resolve, 0));
    expect(callsTo('note_from_image')).toHaveLength(0);
    release();
    await waitFor(() => expect(h.notify).toHaveBeenCalledTimes(6));
    expect(h.notify.mock.calls.map((call) => call[0])).toEqual([
      READING,
      READING,
      READING,
      'Copied and kept 1 line from the image.',
      'Made a note “Boarding pass”.',
      'Made a sticky “Boarding pass”.',
    ]);
    expect(callsTo('note_from_image').map((call) => call.args.sticky)).toEqual([false, true]);
    expect(h.openInNotes).toHaveBeenCalledTimes(1);
  });

  it('keeps "Reading the text…" up until the answer replaces it', async () => {
    fake.clips = [picture('shot', 'x')];
    const release = holdCommand('copy_image_text');
    const h = host();
    readImageText(COPY_IMAGE_TEXT_VIEW, 'shot', h);
    const [said, variant, action, durationMs] = h.notify.mock.calls[0]!;
    expect([said, variant, action]).toEqual([READING, 'info', undefined]);
    // Longer than the toast's own 2.5 s, so a slow read is not left with nothing on screen.
    expect(durationMs).toBeGreaterThan(10_000);
    release();
    await waitFor(() => expect(h.notify).toHaveBeenCalledTimes(2));
    expect(h.notify.mock.calls[1]![0]).toBe('Copied and kept 1 line from the image.');
  });

  it('a different image is read at the same time', async () => {
    fake.clips = [picture('one', 'first'), picture('two', 'second')];
    const release = holdCommand('copy_image_text');
    const h = host();
    readImageText(COPY_IMAGE_TEXT_VIEW, 'one', h);
    readImageText(COPY_IMAGE_TEXT_VIEW, 'two', h);
    // Both asked while the first is still held: neither waits for the other.
    await waitFor(() => expect(callsTo('copy_image_text')).toHaveLength(2));
    release();
    await waitFor(() => expect(h.notify).toHaveBeenCalledTimes(4));
    expect(h.notify.mock.calls.slice(2).map((call) => call[0])).toEqual(['Copied and kept 1 line from the image.', 'Copied and kept 1 line from the image.']);
  });
});

/** The re-check of img-text (#5): a note made after the user moved on does not pull the hub to Notes. */
describe('a slow read', () => {
  it('opens the note in Notes only if the hub is as it was when the verb ran', async () => {
    fake.clips = [picture('shot', 'Boarding pass')];
    let hub = 'all\u0000\u0000';
    const h = { ...host(), hubAsIs: () => hub };
    const release = holdCommand('note_from_image');
    readImageText(NOTE_FROM_IMAGE_VIEW, 'shot', h);
    hub = 'all\u0000typing a search\u0000';
    release();
    await waitFor(() => expect(h.notify).toHaveBeenCalledTimes(2));
    expect(h.openInNotes).not.toHaveBeenCalled();
    const [said, , action] = h.notify.mock.calls[1]!;
    expect(said).toBe('Made a note “Boarding pass”.');
    expect((action as { label: string }).label).toBe('Open');
    (action as { onActivate: () => void }).onActivate();
    expect(h.openInNotes).toHaveBeenCalledTimes(1);
    // The control: the hub as it was, and the note opens with Undo, as Make a note's does.
    readImageText(NOTE_FROM_IMAGE_VIEW, 'shot', h);
    await waitFor(() => expect(h.notify).toHaveBeenCalledTimes(4));
    expect(h.openInNotes).toHaveBeenCalledTimes(2);
    expect((h.notify.mock.calls[3]![2] as { label: string }).label).toBe('Undo');
  });

  it('in the hub: typing while it reads keeps the hub where it is, and Open opens the note', async () => {
    const user = await renderHub([picture('shot', 'Boarding pass\nDXB to LHR')]);
    const release = holdCommand('note_from_image');
    await runVerb(user, 'note.fromImage', 'Make a note from image text', NOTE_FROM_IMAGE_VIEW);
    await waitFor(() => expect(toast()).toHaveTextContent(READING));
    await user.keyboard('gate');
    release();
    await waitFor(() => expect(toast()).toHaveTextContent('Made a note “Boarding pass”.'));
    expect(screen.queryByLabelText('Note')).not.toBeInTheDocument();
    await user.click(within(toast() as HTMLElement).getByRole('button', { name: 'Open' }));
    const body = (await screen.findByLabelText('Note')) as HTMLTextAreaElement;
    expect(body.value).toBe('Boarding pass\nDXB to LHR');
  });
});

describe('what the doubles refuse, as Rust does', () => {
  it('a note of a picture from an app kept out of sync', async () => {
    const user = await renderHub([{ ...picture('shot', 'the work password'), source: { bundleId: 'com.work.vault', appName: 'Vault' } }]);
    fake.settings = { ...fake.settings, 'sync.excludeApps': ['com.work.vault'] };
    await runVerb(user, 'note.fromImage', 'Make a note from image text', NOTE_FROM_IMAGE_VIEW);
    await waitFor(() =>
      expect(toast()).toHaveTextContent(
        'Could not make a note from the image: This image came from Vault, which you keep out of sync, and notes go to your other Macs when sync is on — so its text cannot become a note.',
      ),
    );
    expect(fake.notes).toHaveLength(0);
  });
});

/**
 * R16G-9: the line count crossed the wire and was read only as `=== 0`. It belongs in the sentences
 * that say the text was copied, and only those: a failed copy did not copy any lines.
 */
describe('imageCopyMessage', () => {
  it('names the lines in both copied sentences and leaves the other two as Rust said them', () => {
    expect(imageCopyMessage(3, { copied: true, kept: true, message: 'Copied and kept in your history.' })).toBe(
      'Copied and kept 3 lines from the image.',
    );
    expect(
      imageCopyMessage(1, {
        copied: true,
        kept: false,
        message: "Copied, but not kept in your history — your history's rules refused it.",
      }),
    ).toBe("Copied 1 line from the image, but not kept in your history — your history's rules refused it.");
    const keptOnly = { copied: false, kept: true, message: 'Kept in your history, but not copied — the clipboard is busy' };
    expect(imageCopyMessage(4, keptOnly)).toBe(keptOnly.message);
    const neither = { copied: false, kept: false, message: 'Neither copied nor kept — Dibs is erasing history.' };
    expect(imageCopyMessage(4, neither)).toBe(neither.message);
  });
});
