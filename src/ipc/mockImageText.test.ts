/**
 * The doubles of `copy_image_text`, `note_from_image` and `snippet_from_clip` refuse what Rust
 * refuses, in its words (the re-check of img-text, #6; AGENTS.md §1.5's corollary: a fake must not
 * accept what production refuses). The rules are one module, `mockImageText.ts`, held here; the
 * harness's double (`mock.ts`) is asked through `mockInvoke`, so an arm that stopped using them fails.
 * The sentences are `recall::image_text`'s and `stickies::from_clip`'s.
 */
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it } from 'vitest';
import { __resetMock, __setClipFlavors, mockInvoke } from './mock';
import { IMAGE_MAX_BYTES, imageNoteTitle, keptHere, lineCount, mockImageText, NOTE_MAX_BYTES, TOO_LARGE } from './mockImageText';

function picture(over: Partial<Clip> = {}, meta: Record<string, unknown> = {}, byteSize = 2048): Clip {
  return {
    id: 'shot',
    kind: 'image',
    hash: 'h',
    previewText: 'PNG image',
    flavors: [{ uti: 'public.png', byteSize: byteSize as unknown as bigint, inline: true }],
    source: { bundleId: 'com.apple.screencaptureui', appName: 'Screenshot' },
    firstCopiedAt: '',
    lastCopiedAt: '',
    copyCount: 1,
    pinned: false,
    pinAlias: null,
    meta: { ocrText: 'Order AB12CD34', ...meta },
    ...over,
  };
}

const VAULT = { bundleId: 'com.work.vault', appName: 'Vault' };

describe('the rules both doubles answer by', () => {
  it('reads a picture, and refuses a hidden one in the sentence of the command asked', () => {
    expect(mockImageText([picture()], 'shot', [], false)).toBe('Order AB12CD34');
    const hidden = [picture({}, { secret: true })];
    expect(() => mockImageText(hidden, 'shot', [], false)).toThrow("A hidden image's text is not read. Show it first.");
    expect(() => mockImageText(hidden, 'shot', [], true)).toThrow("A hidden image's text cannot become a note. Show it first.");
    expect(() => mockImageText([], 'shot', [], false)).toThrow('That clip is gone.');
    expect(() => mockImageText([picture({ kind: 'text' })], 'shot', [], false)).toThrow('That clip is not a picture.');
  });

  it('refuses a note of a picture from an app kept out of sync — and copies it', () => {
    const fromVault = [picture({ source: VAULT })];
    expect(() => mockImageText(fromVault, 'shot', ['com.work.vault'], true)).toThrow(
      'This image came from Vault, which you keep out of sync, and notes go to your other Macs when sync is on — so its text cannot become a note.',
    );
    expect(mockImageText(fromVault, 'shot', ['com.work.vault'], false)).toBe('Order AB12CD34');
    expect(keptHere(picture({}, { derivedFromApps: ['com.work.vault'] }), ['com.work.vault'])).toEqual({ app: 'com.work.vault' });
    expect(keptHere(picture({}, { syncKeptHere: true }), [])).toBe('source');
    expect(keptHere(picture(), ['com.work.vault'])).toBeNull();
  });

  it('reads up to 40 MB and refuses past it, as `OCR_MAX_IMAGE_BYTES` does', () => {
    expect(IMAGE_MAX_BYTES).toBe(40_000_000);
    expect(mockImageText([picture({}, {}, IMAGE_MAX_BYTES)], 'shot', [], false)).toBe('Order AB12CD34');
    expect(() => mockImageText([picture({}, {}, IMAGE_MAX_BYTES + 1)], 'shot', [], false)).toThrow(TOO_LARGE);
    const noPicture = picture({ flavors: [{ uti: 'public.utf8-plain-text', byteSize: 3 as unknown as bigint, inline: true }] });
    expect(() => mockImageText([noPicture], 'shot', [], false)).toThrow('That clip has no picture Dibs can read.');
  });

  it("titles the note by its first line, or 'Text from image', and refuses text past 512 KiB", () => {
    expect(imageNoteTitle('Boarding pass\nDXB to LHR')).toBe('Boarding pass');
    expect(imageNoteTitle('• • •\nThe agenda')).toBe('Text from image');
    expect(() => imageNoteTitle('x'.repeat(NOTE_MAX_BYTES + 1))).toThrow(
      'The text in this image is too long to be a note: notes go to your other Macs when sync is on, and one this long could not be sent.',
    );
    expect(lineCount('a\n\nb\n')).toBe(2);
  });
});

describe("the harness's double", () => {
  beforeEach(() => __resetMock());

  async function anImage(): Promise<Clip> {
    const clips = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    const image = clips.find((clip) => clip.kind === 'image');
    if (!image) throw new Error('the fixtures have no image clip');
    return image;
  }

  it('refuses as Rust does: no picture, past 40 MB, hidden, and an excluded app for a note', async () => {
    const image = await anImage();
    await expect(mockInvoke('copy_image_text', { clipId: image.id })).rejects.toThrow('That clip has no picture Dibs can read.');
    __setClipFlavors(image.id, [{ uti: 'public.png', byteSize: (IMAGE_MAX_BYTES + 1) as unknown as bigint, inline: true }]);
    await expect(mockInvoke('copy_image_text', { clipId: image.id })).rejects.toThrow(TOO_LARGE);
    __setClipFlavors(image.id, [{ uti: 'public.png', byteSize: 2048 as unknown as bigint, inline: true }]);
    expect(await mockInvoke('copy_image_text', { clipId: image.id })).toEqual({ lines: 0, outcome: null });
    expect(await mockInvoke('note_from_image', { clipId: image.id, sticky: false })).toBeNull();
    await mockInvoke('set_setting', { key: 'sync.excludeApps', value: [image.source.bundleId] });
    await expect(mockInvoke('note_from_image', { clipId: image.id, sticky: false })).rejects.toThrow('which you keep out of sync');
    await mockInvoke('set_clip_secret', { clipId: image.id, secret: true });
    await expect(mockInvoke('note_from_image', { clipId: image.id, sticky: false })).rejects.toThrow(
      "A hidden image's text cannot become a note. Show it first.",
    );
    await expect(mockInvoke('copy_image_text', { clipId: image.id })).rejects.toThrow("A hidden image's text is not read. Show it first.");
  });

  it('makes no snippet of a clip from an app kept out of sync', async () => {
    const clips = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    const text = clips.find((clip) => clip.kind === 'text' && clip.source.bundleId !== null && (clip.meta as { secret?: unknown }).secret !== true);
    if (!text) throw new Error('the fixtures have no text clip from an app');
    await mockInvoke('set_setting', { key: 'sync.excludeApps', value: [text.source.bundleId] });
    await expect(mockInvoke('snippet_from_clip', { clipId: text.id })).rejects.toThrow(
      `This clip came from ${text.source.appName ?? text.source.bundleId}, which you keep out of sync, and snippets go to your other Macs when sync is on — so it cannot become a snippet`,
    );
  });
});
