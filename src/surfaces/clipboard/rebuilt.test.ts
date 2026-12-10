import { describe, expect, it } from 'vitest';
import { makeClip } from './testing';
import { pastedTypes, rebuiltFlavors, rebuiltNote } from './rebuilt';

const REBUILT = {
  rebuiltFlavors: [
    {
      uti: 'public.tiff',
      from: 'public.png',
      at: 0,
      bytes: 16_865_718,
      digest: 'd',
      rendering: 'r',
      dropsComment: false,
      stale: false,
    },
  ],
};

describe('a type a clip pastes and does not store', () => {
  it('is read from meta, and nothing malformed is believed', () => {
    expect(rebuiltFlavors(makeClip({ meta: REBUILT }))).toHaveLength(1);
    expect(rebuiltFlavors(makeClip({ meta: {} }))).toEqual([]);
    expect(rebuiltFlavors(makeClip({ meta: { rebuiltFlavors: [{ uti: 'public.tiff' }, 'TIFF'] } }))).toEqual([]);
  });

  it('is among the types the clip pastes, in the slot the copy had it in', () => {
    // The row read `clip.flavors` alone, which lists what is stored: a rebuilt screenshot would
    // have said it was a PNG and nothing else. Copied TIFF first, it pastes TIFF first.
    const png = { uti: 'public.png', byteSize: 900_000 as unknown as bigint, inline: false };
    const text = { uti: 'public.utf8-plain-text', byteSize: 9 as unknown as bigint, inline: true };
    const clip = makeClip({ kind: 'image', flavors: [png, text], meta: REBUILT });
    expect(pastedTypes(clip)).toEqual(['public.tiff', 'public.png', 'public.utf8-plain-text']);
    const second = { rebuiltFlavors: [{ ...REBUILT.rebuiltFlavors[0], at: 1 }] };
    expect(pastedTypes(makeClip({ flavors: [png, text], meta: second }))).toEqual([
      'public.png',
      'public.tiff',
      'public.utf8-plain-text',
    ]);
    expect(pastedTypes(makeClip({ meta: {} }))).toEqual(['public.utf8-plain-text']);
  });

  it('is explained by name and size, and an ordinary clip has nothing to explain', () => {
    expect(rebuiltNote(rebuiltFlavors(makeClip({ meta: REBUILT })))).toBe(
      'The TIFF (16.9 MB) is not stored: Dibs rebuilds it from the PNG when you paste, with the same pixels, colour profile and size.',
    );
    expect(rebuiltNote([])).toBeNull();
  });

  it('says a screenshot pastes without the comment macOS wrote, when it does', () => {
    // `screencapture` writes "Screenshot" into the TIFF's Exif, and AppKit's rebuild writes no
    // Exif: no reader draws it, and the clip says so rather than claim the TIFF is the same file.
    const dropped = { rebuiltFlavors: [{ ...REBUILT.rebuiltFlavors[0], dropsComment: true }] };
    expect(rebuiltNote(rebuiltFlavors(makeClip({ meta: dropped })))).toContain(
      'without the "Screenshot" comment macOS writes into a TIFF',
    );
  });

  it('says a stale TIFF is not pasted, and does not list it', () => {
    // §1.1: a paste found the rebuild drawing another picture and left it out, so an app that
    // reads only TIFF got nothing — said where the user looks, not only in a toast that fades.
    const stale = { rebuiltFlavors: [{ ...REBUILT.rebuiltFlavors[0], stale: true }] };
    const clip = makeClip({ kind: 'image', flavors: [{ uti: 'public.png', byteSize: 1 as unknown as bigint, inline: false }], meta: stale });
    expect(pastedTypes(clip)).toEqual(['public.png']);
    expect(rebuiltNote(rebuiltFlavors(clip))).toContain('This clip pastes as a PNG only');
  });
});
