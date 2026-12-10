/**
 * The preview pane, rendered on its own.
 *
 * The pane had no test file of its own until now: every assertion about it went through
 * `ClipboardSurface.test.tsx`, which is why the one thing this file opens with went
 * nineteen days unnoticed. **A hidden image clip's pane painted a picture of the hidden
 * image.** Not the full-resolution original — the Rust gate inside `clip_image_data_url`
 * refuses `get_clip_image` for a secret — but the ~48px `meta.thumbnail`, which rides along
 * inside `meta_json` on every row of every `list_clips` and which marking deliberately does
 * not touch (`DIBS-111` criterion 9: *"the other metadata is unchanged"*, which is how the
 * row keeps its name).
 *
 * So the gate Rust owns cannot reach this one. The thumbnail is already in the renderer's
 * hands before any command is called, and the only place it can be withheld is the render
 * site. The row already does this — `ClipRow.tsx` returns its lock branch ahead of the
 * thumbnail — and the pane was the surface that had not caught up.
 *
 * jsdom does not lay out, so nothing here asserts a rendered pixel. What it asserts is what
 * is real in a DOM: whether an `<img>` exists at all, whether a command was sent, and what
 * value the sizing custom property carries.
 */
import { render, screen } from '@testing-library/react';
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipPreview } from './ClipPreview';
import { callsTo, fake, makeClip, resetFake } from './testing';

/** A 1×1 transparent GIF — a real `data:image/` URL, which is what `thumbnailSrc` demands. */
const PIXEL = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==';

function imageClip(extra: Record<string, unknown> = {}, partial: Partial<Clip> = {}): Clip {
  return makeClip({
    id: 'shot',
    kind: 'image',
    previewText: 'Screenshot.png',
    ...partial,
    meta: { width: 6016, height: 3384, thumbnail: PIXEL, ...extra },
  });
}

beforeEach(() => {
  resetFake();
  fake.clipImages = {};
});

describe('a hidden image clip', () => {
  it('paints no picture of the contents it is hiding', () => {
    // The whole defect in one assertion. `meta.thumbnail` survives marking by design, so a
    // pane that renders it for any image clip renders it for a hidden one too.
    render(<ClipPreview clip={imageClip({ secret: true })} width={400} fromHover={false} />);

    expect(document.querySelectorAll('img')).toHaveLength(0);
    expect(screen.queryByAltText(/Image clip/)).toBeNull();
  });

  it('does not ask the store for the image either', async () => {
    // Not because the store would hand it over — it refuses — but because a request certain
    // to be refused is a round trip bought to display nothing, and the refusal is `Ok(None)`,
    // which this component cannot distinguish from "no image flavour".
    render(<ClipPreview clip={imageClip({ secret: true })} width={400} fromHover={false} />);

    await Promise.resolve();
    expect(callsTo('get_clip_image')).toHaveLength(0);
  });

  it('still says it is hidden, and still names the way back', () => {
    // Withholding the thumbnail must not turn the pane into an empty box. The mask and the
    // remedy sentence are what make a hidden clip read as hidden rather than as broken.
    render(
      <ClipPreview
        clip={imageClip({ secret: true })}
        width={400}
        fromHover={false}
        secretAcceleratorLabel="⌥S"
      />,
    );

    expect(screen.getByLabelText('contents hidden')).toBeInTheDocument();
    expect(screen.getByText(/still pastes/)).toBeInTheDocument();
    expect(screen.getByText('⌥S')).toBeInTheDocument();
  });

  it('keeps the metadata that marking leaves alone', () => {
    // `DIBS-111` criterion 9 and `TKT-073` done-when 4: `Size` and `Dimensions` are totals and
    // shapes, not contents, and the pane publishes them for a hidden clip on purpose.
    // Deleting them here would make this pane disagree with the viewer's footer about one
    // clip, which is a worse defect than the one being fixed.
    render(<ClipPreview clip={imageClip({ secret: true })} width={400} fromHover={false} />);

    expect(screen.getByText('Dimensions')).toBeInTheDocument();
    expect(screen.getByText('6016 × 3384')).toBeInTheDocument();
    expect(screen.getByText('Size')).toBeInTheDocument();
  });
});

describe('an ordinary image clip', () => {
  it('still paints its thumbnail', () => {
    // The positive control for the first case above. A fix that withheld the thumbnail from
    // everybody would pass that assertion and delete the feature.
    render(<ClipPreview clip={imageClip()} width={400} fromHover={false} />);

    expect(screen.getByAltText('Image clip, 6016 × 3384')).toBeInTheDocument();
  });
});

describe('how wide it is', () => {
  it('carries the width as a custom property rather than as a width', () => {
    // Deliberate, and the comment at the style says why: the stacked fallback for a narrow
    // panel overrides it in CSS, which it could not do against an inline `width`. jsdom does
    // not lay out, so the property's *value* is the whole assertable claim.
    render(<ClipPreview clip={makeClip({ previewText: 'hello' })} width={360} fromHover={false} />);

    const pane = screen.getByLabelText('Preview');
    expect(pane.style.getPropertyValue('--dibs-hub-preview-w')).toBe('360px');
    expect(pane.style.width).toBe('');
  });
});

describe('a screenshot whose TIFF is rebuilt rather than stored', () => {
  const REBUILT = {
    rebuiltFlavors: [{ uti: 'public.tiff', from: 'public.png', at: 0, bytes: 16_865_718, digest: 'd' }],
  };
  const pngOnly = { flavors: [{ uti: 'public.png', byteSize: 900_000 as unknown as bigint, inline: false }] };

  it("lists the TIFF among its types, and says why its size is the PNG's", () => {
    // `clip.flavors` is what is stored. Read alone, the types row disappeared for a screenshot
    // stored as its PNG — a clip that pastes a TIFF, saying it has one type.
    render(<ClipPreview clip={imageClip({ ...REBUILT }, pngOnly)} width={400} fromHover={false} />);

    expect(screen.getByText('public.tiff, public.png')).toBeInTheDocument();
    expect(screen.getByText(/is not stored: Dibs rebuilds it from the PNG/)).toHaveTextContent('16.9 MB');
  });

  it("says nothing of the TIFF's size on a hidden clip", () => {
    render(
      <ClipPreview clip={imageClip({ ...REBUILT, secret: true }, pngOnly)} width={400} fromHover={false} />,
    );

    expect(screen.queryByText(/is not stored/)).toBeNull();
  });
});

describe('the "more is stored" note', () => {
  it('is about the plain text, so an image whose first type is a 17 MB TIFF does not get one', () => {
    // `previewText` truncates the plain text. Measured against `flavors[0]`, a screenshot — its
    // TIFF first now that flavours are listed in the copy's order — read "16.9 MB more is stored
    // than the preview index holds", of a preview that truncates nothing.
    const tiffFirst = {
      flavors: [
        { uti: 'public.tiff', byteSize: 16_865_718 as unknown as bigint, inline: false },
        { uti: 'public.png', byteSize: 900_000 as unknown as bigint, inline: false },
      ],
    };
    render(<ClipPreview clip={imageClip({}, tiffFirst)} width={400} fromHover={false} />);

    expect(screen.queryByText(/more is stored than the preview index holds/)).toBeNull();
  });
});

describe('a clipboard type the size ceiling shed', () => {
  const TIFF_DROPPED = {
    droppedFlavors: [{ uti: 'public.tiff', bytes: 300_000_000, limit: 'flavorBytes' }],
  };

  it('is named in the pane, with its size, so a trimmed clip does not pass for a whole one', () => {
    // `capture/limits.rs` sheds an encoding larger than `clipboard.maxFlavorBytes` and keeps
    // the rest. The clip is in the list and pastes — so the only place the user can learn it
    // came without its TIFF is here, beside the types it did keep.
    render(<ClipPreview clip={imageClip(TIFF_DROPPED)} width={400} fromHover={false} />);

    const note = screen.getByText(/was not kept/);
    expect(note).toHaveTextContent('TIFF');
    expect(note).toHaveTextContent('300 MB');
  });

  it('is not mentioned on a hidden clip, whose sizes would describe what is hidden', () => {
    // The same reason the "more is stored" arithmetic is suppressed on a secret: a size is a
    // fact about the content.
    render(
      <ClipPreview
        clip={imageClip({ ...TIFF_DROPPED, secret: true })}
        width={400}
        fromHover={false}
      />,
    );

    expect(screen.queryByText(/was not kept/)).toBeNull();
  });

  it('is absent from an ordinary clip', () => {
    render(<ClipPreview clip={imageClip()} width={400} fromHover={false} />);

    expect(screen.queryByText(/not kept/)).toBeNull();
  });
});
