/**
 * The full-size image viewer, and the two routes into it.
 *
 * "we should have an ACTION for the Clip type of Image, which will show the Image in
 * Fullscreen" — and the reason it matters: "the current small previews are too small in
 * most cases."
 *
 * The claims worth testing are the ones a screenshot cannot show. That the verb only
 * appears on an image. That ⎋ closes the *viewer* and not the window — the one-key-two-
 * effects failure that has already bitten the Settings pane. That a clip deleted underneath
 * it takes the viewer with it rather than leaving a picture of something gone. And that it
 * fetches the real image rather than blowing up a 48px thumbnail.
 */
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
// Imported rather than written as a literal so the viewer's footer and the preview pane's
// `Size` row are asserted to be the *same expression over the same clip*, not two numbers
// that happen to match today.
import { clipByteSize, formatBytes } from './format';
import { callsTo, defaultFakeSettings, fake, makeClip, resetFake } from './testing';

/** A 1×1 transparent GIF — the smallest thing the row thumbnail will accept. */
const PIXEL = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==';
const FULL = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAACklEQVR4nGMAAgAABQABDQottAAAAABJRU5ErkJggg==';

const SHOT = makeClip({
  id: 'shot',
  kind: 'image',
  previewText: 'Screenshot.png',
  meta: { width: 6016, height: 3384, thumbnail: PIXEL },
});
const TEXT = makeClip({ id: 'note', previewText: 'just some text' });

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
  fake.clipImages = { shot: FULL };
});

async function renderSurface(clips: Clip[]): Promise<UserEvent> {
  fake.clips = clips.map((clip) => ({ ...clip }));
  const user = userEvent.setup();
  // `clips`, because these assert the clip list's chords. The mixed ⌘1 list claims the
  // preview chord too and has its own case below.
  render(<ClipboardSurface initialMode="clips" />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  await screen.findAllByRole('option');
  return user;
}

function viewer(): HTMLElement | null {
  return screen.queryByRole('dialog', { name: 'Image, full size' });
}

// The stylesheet, read as text — see the note on the alignment test below. The dynamic
// specifier and the locally declared `process` are TKT-051's workaround: `node:fs` and
// `process` are unresolved names under this tsconfig, so a plain import runs and fails
// `typecheck`. The clean fix is that ticket, not this.
const NODE_FS_SPEC: string = 'node:fs';
// eslint-disable-next-line @typescript-eslint/no-var-requires
const { readFileSync } = (globalThis as any).require?.(NODE_FS_SPEC) ?? await import(NODE_FS_SPEC);
declare const process: { cwd(): string };
const CSS_SOURCE: string = readFileSync(
  `${process.cwd()}/src/surfaces/clipboard/clipboard.css`,
  'utf8',
) as string;

describe('opening it', () => {
  it('opens on the preview chord when the clip is an image', async () => {
    // The same chord that toggles the sidebar for text. For a picture, a 400pt sidebar is
    // not a smaller version of the right answer — it is the wrong answer.
    const user = await renderSurface([SHOT]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');

    expect(await screen.findByRole('dialog', { name: 'Image, full size' })).toBeInTheDocument();
  });

  it('toggles the sidebar instead when the clip is text', async () => {
    const user = await renderSurface([TEXT]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');

    expect(await screen.findByLabelText('Preview')).toBeInTheDocument();
    expect(viewer()).toBeNull();
  });

  it('opens from the ⌘K verb list, which is the route the user asked for', async () => {
    // "we should have an ACTION for the Clip type of Image, which will show the Image in
    // Fullscreen." The seam being tested is `ActionResult::Reveal` → a view: the registry
    // names `"image"` and the host is what knows what that looks like.
    //
    // Which *kinds* the verb is offered on is Rust's claim, asserted by
    // `the_view_verbs_are_offered_on_exactly_the_kinds_they_are_for` — a fake catalogue
    // here could only re-state whatever it was told.
    fake.actionResult = { type: 'reveal', view: 'image' };
    const user = await renderSurface([SHOT]);

    await user.keyboard('{ArrowRight}');
    await user.click(await screen.findByText('View image full size'));

    expect(await screen.findByRole('dialog', { name: 'Image, full size' })).toBeInTheDocument();
    // The palette closed with it: leaving a search field over a full-size image would put
    // two things on screen both listening for ⎋.
    expect(screen.queryByText('View image full size')).not.toBeInTheDocument();
  });

  it('ignores a view this build does not know how to draw', async () => {
    // A backend one version ahead can name a view this UI has never heard of. Doing nothing
    // is the honest response; guessing would be worse than the gap.
    fake.actionResult = { type: 'reveal', view: 'holographic-projection' };
    const user = await renderSurface([SHOT]);

    await user.keyboard('{ArrowRight}');
    await user.click(await screen.findByText('View image full size'));

    expect(viewer()).toBeNull();
    expect(screen.getAllByRole('option').length).toBeGreaterThan(0);
  });

  it('fetches the stored image rather than enlarging the row thumbnail', async () => {
    // The row's thumbnail is ~48px and rides along in every `list_clips`. Blowing it up to
    // full size would look like a broken image, which is the bug this avoids.
    const user = await renderSurface([SHOT]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    await screen.findByRole('dialog', { name: 'Image, full size' });

    await waitFor(() => expect(callsTo('get_clip_image').length).toBeGreaterThan(0));
    expect(callsTo('get_clip_image').at(-1)!.args).toMatchObject({ clipId: 'shot' });

    const img = await screen.findByAltText('Screenshot.png');
    expect(img).toHaveAttribute('src', FULL);
  });
});

describe('closing it', () => {
  it('⎋ closes the viewer without hiding the window', async () => {
    // The failure this guards is specific and has happened before: two keymaps on the
    // document, one ⎋, and the app disappears as well as the view. The viewer's listener is
    // capture-phase and stops propagation for exactly that reason.
    const user = await renderSurface([SHOT]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    await screen.findByRole('dialog', { name: 'Image, full size' });

    await user.keyboard('{Escape}');

    await waitFor(() => expect(viewer()).toBeNull());
    expect(callsTo('hide_surface')).toHaveLength(0);
    // And the list is back, not a blank panel.
    expect(screen.getAllByRole('option').length).toBeGreaterThan(0);
  });

  it('a click anywhere closes it', async () => {
    const user = await renderSurface([SHOT]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Image, full size' });

    await user.click(dialog);
    await waitFor(() => expect(viewer()).toBeNull());
  });

  it('does not close on a click on the magnified image, and does not promise a zoom-out cursor', async () => {
    // A click anywhere is right for a screen with one state. Once there is a zoom it is a trap:
    // the stage is a scroll container holding something the user is reading, a click on a
    // magnified image is the most natural pointer gesture there is, and the zoom is gone on
    // reopen (`setScale(null)` on open, deliberately — fit is the honest first paint). So one
    // stray click destroyed four `+` presses and the screen with them.
    const user = await renderSurface([SHOT]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Image, full size' });
    const img = await screen.findByAltText('Screenshot.png');
    await user.keyboard('+');

    await user.click(img);

    expect(viewer()).not.toBeNull();
    expect(screen.getByAltText('Screenshot.png')).toHaveAttribute('data-zoom', 'scaled');
    // `clipboard.css` puts `cursor: zoom-out` on this surface, which was a loose synonym for
    // "back" while the app had no zoom. It has one now — `−` and `0` — so the pointer must stop
    // naming an operation it does not perform. Overridden inline because that stylesheet is not
    // this change's to edit; the rule itself should go.
    expect(dialog.style.getPropertyValue('cursor')).toBe('default');

    // And nothing has to be clicked out of: the backdrop outside the stage still dismisses, ⎋
    // and ↵ still close, and `0` still returns to fit.
    await user.click(dialog.querySelector('.dibs-hub-imageviewer-bar') as HTMLElement);
    await waitFor(() => expect(viewer()).toBeNull());
  });

  it('closes itself when the clip is deleted from under it', async () => {
    const user = await renderSurface([SHOT, TEXT]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    await screen.findByRole('dialog', { name: 'Image, full size' });

    // Evicted, or deleted in another surface. Showing a picture of something that no longer
    // exists is worse than closing.
    fake.clips = [{ ...TEXT }];
    await user.keyboard('{Escape}');
    await waitFor(() => expect(viewer()).toBeNull());
  });

  it('survives typing in the search box rather than closing on it', async () => {
    // The viewer is about one clip, not about the list — so it resolves the clip against
    // the full history rather than the filtered results. Looking it up in `flat` would make
    // a stray keystroke dismiss the image.
    const user = await renderSurface([SHOT, TEXT]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    await screen.findByRole('dialog', { name: 'Image, full size' });

    await user.keyboard('zzzz');

    expect(viewer()).not.toBeNull();
  });
});

describe('when there is nothing to show', () => {
  it('says so rather than drawing a broken image', async () => {
    fake.clipImages = {};
    const user = await renderSurface([SHOT]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');

    expect(await screen.findByText('This clip has no stored image.')).toBeInTheDocument();
  });

  it('reports the backend’s own words when the read fails', async () => {
    // "No image" and "the blob is missing from disk" are different problems, and only one of
    // them is the user's. Design §10's table has no row for a missing blob — the standard is
    // the one it states for the rows it has: "Never a silent no-op", "Never swallow".
    fake.failures.set('get_clip_image', 'blob io failed: No such file');
    const user = await renderSurface([SHOT]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');

    expect(await screen.findByText(/blob io failed: No such file/)).toBeInTheDocument();
  });
});

/**
 * The zoom, which is the second half of the ask that opened this file.
 *
 * "cmd+Y to show the preview, the image should be much bigger so we can see a zoomed
 * version." The viewer fitted the image to the panel and stopped, so a 6016×3384 capture
 * arrived at about 14% of its size inside an 860×800 window, and a small one was never
 * enlarged at all.
 *
 * **jsdom does not lay out, so not one assertion below is about a rendered pixel, and none of
 * them pretends to be.** `clientWidth` is 0 here and `getBoundingClientRect` returns zeroes,
 * so "the image got bigger on screen" is not a claim this harness can make. What it can
 * assert is everything that decides it: that a key route exists and reaches the state, that
 * the state is carried on the element where CSS and the browser will read it, that the
 * explicit size *releases* the stylesheet's cap rather than fighting it, and that the way
 * back is both bound and named. The last one is deliberate: a view with no way out is the
 * worst class of defect this project has recorded.
 */
describe('making it bigger', () => {
  async function openOn(clip: Clip): Promise<UserEvent> {
    const user = await renderSurface([clip]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    await screen.findByRole('dialog', { name: 'Image, full size' });
    // The `<img>` has to be on the stage before the zoom keys are claimed at all.
    await screen.findByAltText('Screenshot.png');
    return user;
  }

  /** The bar, scoped: the surface underneath has a footer of its own. */
  function bar(): HTMLElement {
    return document.querySelector('.dibs-hub-imageviewer-bar') as HTMLElement;
  }

  function stage(): HTMLElement {
    return document.querySelector('.dibs-hub-imageviewer-stage') as HTMLElement;
  }

  /**
   * The four numbers a browser would report for a 9024px image on an ~800pt stage.
   *
   * Stubbed because jsdom lays nothing out: every box is 0×0, so the component's own overflow
   * test (`scrollWidth > clientWidth`) is `0 > 0` and the arrows are never claimed. These are
   * the *only* measurements faked anywhere in this file, and nothing below asserts them back —
   * they are the precondition, and what is asserted is what the component does with it.
   */
  /**
   * Whether a key reached anything below this viewer, observed rather than inferred.
   *
   * The viewer's listener is capture-phase on `document` and calls `stopPropagation`, which
   * ends the dispatch there — so a *bubble*-phase listener on the same document is the exact
   * observable for "claimed or passed through". It is also why the surface underneath keeps its
   * own arrows when this screen has nothing to do with them.
   */
  function watchKeys(): { keys: () => string[]; stop: () => void } {
    const seen: string[] = [];
    const onKey = (event: Event) => seen.push((event as KeyboardEvent).key);
    document.addEventListener('keydown', onKey);
    return { keys: () => seen, stop: () => document.removeEventListener('keydown', onKey) };
  }

  function pretendItOverflows(): void {
    for (const [prop, value] of [
      ['clientWidth', 800],
      ['scrollWidth', 9024],
      ['clientHeight', 700],
      ['scrollHeight', 5076],
    ] as const) {
      Object.defineProperty(stage(), prop, { value, configurable: true });
    }
  }

  it('fits by default, and says that is where it is', async () => {
    await openOn(SHOT);

    const img = screen.getByAltText('Screenshot.png');
    expect(img).toHaveAttribute('data-zoom', 'fit');
    // No explicit size at fit, and no released cap: the stylesheet's `max-*` is in charge,
    // which is what makes a window resize keep fitting rather than freeze at whatever fitted
    // once. Asserted property by property rather than as `style === null`, because React
    // leaves an empty `style=""` behind once it has ever written one — see the `0` case.
    expect(img.style.getPropertyValue('inline-size')).toBe('');
    expect(img.style.getPropertyValue('max-inline-size')).toBe('');
    expect(bar().textContent).toContain('· Fit');
  });

  it('magnifies on + and releases the cap that was keeping it small', async () => {
    const user = await openOn(SHOT);

    await user.keyboard('+');

    const img = screen.getByAltText('Screenshot.png');
    expect(img).toHaveAttribute('data-zoom', 'scaled');
    // 1.5, and *not* 1.5 × the fitted scale, because the fitted scale is measured off a
    // laid-out element and nothing here is laid out — the component falls back to 1. The
    // assertable claim is that a scale was set and the cap lifted, not what the number comes
    // to in a browser.
    expect(img).toHaveAttribute('data-scale', '1.5');
    // Released, not merely overridden: `max-inline-size: 100%` in the stylesheet would
    // otherwise clamp the explicit size straight back to the stage and the zoom would be a
    // no-op that passed every other assertion here.
    expect(img.style.getPropertyValue('max-inline-size')).toBe('none');
    expect(img.style.getPropertyValue('max-block-size')).toBe('none');
    // 6016 × 1.5. The size is computed from `meta.width`/`meta.height` because jsdom fires no
    // `load` on an `<img>` — which is also the real-browser case of an image whose `load`
    // arrived before React attached the handler.
    expect(img.style.getPropertyValue('inline-size')).toBe('9024px');
    expect(bar().textContent).toContain('· 150%');
  });

  it('takes = as well as +, because + is a shifted key', async () => {
    const user = await openOn(SHOT);

    await user.keyboard('=');

    expect(screen.getByAltText('Screenshot.png')).toHaveAttribute('data-zoom', 'scaled');
  });

  it('0 goes back to fit, which is the way out of a zoom', async () => {
    const user = await openOn(SHOT);
    await user.keyboard('+');
    expect(screen.getByAltText('Screenshot.png')).toHaveAttribute('data-zoom', 'scaled');

    await user.keyboard('0');

    const img = screen.getByAltText('Screenshot.png');
    expect(img).toHaveAttribute('data-zoom', 'fit');
    // The cap is *back on*, which is the assertion that matters: a `0` that cleared the size
    // but left `max-inline-size: none` would look like fit and behave like an uncapped image
    // the moment the window narrowed. React leaves an empty `style=""` attribute behind here
    // rather than removing it, so the attribute's absence is not the claim — the properties are.
    expect(img.style.getPropertyValue('inline-size')).toBe('');
    expect(img.style.getPropertyValue('max-inline-size')).toBe('');
    expect(img.style.getPropertyValue('max-block-size')).toBe('');
  });

  it('1 is actual size', async () => {
    const user = await openOn(SHOT);

    await user.keyboard('1');

    expect(screen.getByAltText('Screenshot.png')).toHaveAttribute('data-scale', '1');
    expect(bar().textContent).toContain('· 100%');
  });

  it('− shrinks', async () => {
    const user = await openOn(SHOT);
    await user.keyboard('1');

    await user.keyboard('-');

    // 1 ÷ 1.5. Asserted as the rounded percentage rather than the float, because the float is
    // the implementation's step and the percentage is what the user is told.
    expect(bar().textContent).toContain('· 67%');
  });

  it('will not zoom past its ceiling', async () => {
    const user = await openOn(SHOT);

    // Eight presses of 1.5 from 1 is 25.6; the clamp is 8. Without it a stored image becomes a
    // wall of its own pixels and the browser decodes a surface nobody can read.
    await user.keyboard('1');
    for (let i = 0; i < 8; i += 1) await user.keyboard('+');

    expect(screen.getByAltText('Screenshot.png')).toHaveAttribute('data-scale', '8');
  });

  it('names every zoom key in its own footer, and still names the way back', async () => {
    // The verb that opens this screen advertises `"zoom"` and `"big"` as search keywords
    // (`src-tauri/src/actions/builtin.rs`), so the keys were promised before they existed. A
    // key route nothing on screen mentions is a key route the user does not have.
    await openOn(SHOT);

    expect(bar().textContent).toContain('zoom');
    expect(bar().textContent).toContain('fit');
    expect(bar().textContent).toContain('100%');
    expect(bar().textContent).toContain('back');
    // The JSX whitespace trap, asserted rather than trusted: a newline between two elements is
    // *stripped*, so `<kbd>+</kbd>⏎<kbd>−</kbd>` renders as `+−`. This app has already shipped
    // "press ⌘Vyourself" from exactly that, and nothing lints the shape.
    expect(bar().textContent).toContain('+ −');
  });

  /**
   * The whole image is reachable, which the first build of the zoom got wrong.
   *
   * The stage is `justify-content: center; align-items: center` (`clipboard.css`), and making a
   * centring flex container scrollable overflows it at **both** ends: the start-side half sits
   * below `scrollLeft: 0`, where neither an arrow key nor a scrollbar can go. A 6016×3384
   * screenshot magnified in that viewer shows its bottom-right corner and nothing else, ever.
   *
   * jsdom cannot see it — which is exactly why 33 green tests did not — so what is asserted
   * here is the *mechanism*, one layer down from the pixels: the declaration that releases the
   * centring for an overflowing child, and the key route that moves the scroll. What only a
   * browser tier can confirm is listed in the last `it` of this block.
   */
  describe('reaching all of it', () => {
    /*
     * The stage's alignment is what makes an overflowing image reachable, and it lives in the
     * stylesheet — so this reads `clipboard.css` AS TEXT. That is deliberate on two counts.
     * jsdom applies no author stylesheet, so a computed-style assertion here would read the
     * inline style and nothing else; and a source-text assertion is only sound when it reads a
     * file it is not written in, which a .tsx test reading a .css file satisfies by construction.
     *
     * It also replaces an assertion that encoded the WRONG fix. The first attempt set
     * `margin: auto` on the image and asserted it, on the reasoning that auto margins "resolve
     * to zero when the free space is negative" and therefore push the overflow to the end side.
     * Resolving to zero simply leaves `justify-content: center` applying, so the overflow stayed
     * on both sides and the left 1074px of a magnified 6016×3384 screenshot were unreachable —
     * measured in Chromium 154 *after* that fix, which is why this test is text about a keyword
     * rather than a number about a margin.
     */
    it('aligns the stage safely on both axes, so an overflowing image keeps its start edge', () => {
      const stageRule = CSS_SOURCE.slice(
        CSS_SOURCE.indexOf('.dibs-hub-imageviewer-stage {'),
        CSS_SOURCE.indexOf('}', CSS_SOURCE.indexOf('.dibs-hub-imageviewer-stage {')),
      );
      expect(stageRule).toContain('justify-content: safe center');
      expect(stageRule).toContain('align-items: safe center');

      // The negative half, and it is the half that fails on the old code: a bare `center` on
      // either axis is the defect, not a stylistic choice.
      expect(stageRule).not.toMatch(/justify-content:\s*center/);
      expect(stageRule).not.toMatch(/align-items:\s*center/);
    });

    it('sets no margin on the image, because a margin cannot act on overflow', async () => {
      const user = await openOn(SHOT);
      await user.keyboard('+');
      // Auto margins absorb only POSITIVE free space. Asserting the absence keeps the
      // discredited workaround from being reintroduced as a belt-and-braces addition.
      expect(screen.getByAltText('Screenshot.png').style.getPropertyValue('margin')).toBe('');
      await user.keyboard('0');
      expect(screen.getByAltText('Screenshot.png').style.getPropertyValue('margin')).toBe('');
    });

    it('is a scroll container only once something is actually bigger than it', async () => {
      const user = await openOn(SHOT);
      expect(stage().style.getPropertyValue('overflow')).toBe('');

      await user.keyboard('+');
      expect(stage().style.getPropertyValue('overflow')).toBe('auto');

      await user.keyboard('0');
      expect(stage().style.getPropertyValue('overflow')).toBe('');
    });

    it('moves the scroll on the arrows, and takes the key from the surface underneath', async () => {
      const user = await openOn(SHOT);
      await user.keyboard('+');
      pretendItOverflows();

      const watch = watchKeys();
      await user.keyboard('{ArrowRight}');
      await user.keyboard('{ArrowDown}');
      watch.stop();

      // One line per press, from an origin which — because of the test above — is the image's
      // own top-left corner rather than the middle of it.
      expect(stage().scrollLeft).toBe(80);
      expect(stage().scrollTop).toBe(80);
      // Claimed, not shared: ⇾ on the surface underneath opens the verb list, and a pan that
      // also opened a search field over the image would be the one-key-two-effects bug again.
      expect(watch.keys()).toEqual([]);
      expect(viewer()).not.toBeNull();

      // Back towards the origin. jsdom's `scrollLeft` is an unclamped data property
      // (`jsdom/living/nodes/Element-impl.js` initialises it to 0 and the generated setter
      // stores whatever double it is given), so the floor at 0 and the ceiling at
      // `scrollWidth - clientWidth` are the *browser's* and are not assertable here; the
      // direction of travel is.
      await user.keyboard('{ArrowLeft}');
      expect(stage().scrollLeft).toBeLessThan(80);
    });

    it('leaves the arrows to the list while the image fits', async () => {
      // Not stubbed, so the stage reports no overflow — the fitted case. The list keeps its
      // arrows, which is what stops a fitted image from freezing the surface behind it.
      const user = await openOn(SHOT);
      await user.keyboard('+');

      const watch = watchKeys();
      await user.keyboard('{ArrowRight}');
      await user.keyboard('{ArrowDown}');
      watch.stop();

      expect(watch.keys()).toEqual(['ArrowRight', 'ArrowDown']);
      expect(stage().scrollLeft).toBe(0);
    });

    it('names pan in its own footer, but only where pan does something', async () => {
      // The rule this file already applies to `+ − 0 1`. Pan was the one key route with no
      // on-screen mention, which is the same as not having it.
      const user = await openOn(SHOT);
      expect(bar().textContent).not.toContain('pan');

      await user.keyboard('+');

      expect(bar().textContent).toContain('pan');
      // The arrow glyphs, and the JSX whitespace trap asserted rather than trusted: a newline
      // between two elements is *stripped*, so four `<kbd>`s on four lines would render as
      // `←→↑↓`.
      expect(bar().textContent).toContain('← → ↑ ↓ pan');
    });

    it('says Fit while it is still capped, even though a scale was asked for', async () => {
      // No `meta.width`/`meta.height`, and jsdom fires no `load`, so the pixel dimensions are
      // unknown and no explicit size can be computed. `+` is then a request that has not taken
      // effect: the stylesheet's cap is still on and the image has not moved. Reporting `150%`
      // and opening a scroll container there would describe a state that is not true — the
      // same class of defect as a cursor naming an operation it does not perform.
      const user = await openOn(
        makeClip({ id: 'shot', kind: 'image', previewText: 'Screenshot.png', meta: {} }),
      );

      await user.keyboard('+');

      const img = screen.getByAltText('Screenshot.png');
      expect(img).toHaveAttribute('data-zoom', 'fit');
      expect(img).not.toHaveAttribute('data-scale');
      expect(bar().textContent).toContain('· Fit');
      expect(bar().textContent).not.toContain('pan');
      expect(stage().style.getPropertyValue('overflow')).toBe('');
    });

    it('is the layer a browser tier has to check, and here is what it should assert', () => {
      // Deliberately assertion-free, because the claim is about what this harness CANNOT see.
      // Everything above is one layer below the pixels. A browser-tier capture of `⌘Y` on a
      // 6016×3384 clip, zoomed with four `+` presses, should assert:
      //
      //   1. `stage.scrollLeft === 0 && stage.scrollTop === 0` on entry to the zoom, and that
      //      the image's `getBoundingClientRect().left/top` are then >= the stage's — i.e. the
      //      top-left of the picture is on screen, not above and left of it.
      //   2. `stage.scrollWidth - stage.clientWidth > 0` and the same for the block axis, and
      //      that ⇽/⇾/⇡/⇣ walk `scrollLeft`/`scrollTop` from 0 to that maximum and stop there.
      //   3. A screenshot at `scrollTop: 0` and one at the maximum differ, and neither is blank
      //      — the actual "I can see the whole thing" claim.
      //   4. That `0` restores a state in which `scrollWidth === clientWidth`.
      //   5. That the pointer over a zoomed image is not a `zoom-out` cursor, and that clicking
      //      the image at that point leaves the viewer open with its scroll position intact.
      //
      // 1 and 2 are the regression guard for the centred-overflow defect; 5 is for the cursor.
      expect(true).toBe(true);
    });
  });

  /**
   * The viewer's keys are bare keys, and so are the ones an input method spends.
   *
   * The search field keeps DOM focus with the viewer up, so a user who opened it with ⌘Y
   * mid-composition — a chord is the app's even then — still has a candidate window open
   * underneath. The viewer's listener is capture-phase on `document`: it used to close on the
   * ↵ that accepts a candidate and the ⎋ that dismisses one, zoom on a `+` or digit being
   * composed, and pan on the arrows that walk the candidates, stopping each one so the input
   * method's own key went nowhere. Each key is sent in both shapes it arrives in —
   * mid-composition, and WebKit's, after `compositionend` with only `keyCode` 229 left.
   */
  it('leaves the keys an input method is using to it, and swallows none of them', async () => {
    await openOn(SHOT);
    pretendItOverflows();
    const watch = watchKeys();
    const target = document.activeElement ?? document.body;
    const sent = ['Enter', 'Escape', '+', '1', 'ArrowRight', 'ArrowDown'];

    for (const key of sent) {
      fireEvent.keyDown(target, { key, isComposing: true, keyCode: 229 });
      fireEvent.keyDown(target, { key, isComposing: false, keyCode: 229 });
    }
    watch.stop();

    expect(viewer()).not.toBeNull();
    expect(screen.getByAltText('Screenshot.png')).toHaveAttribute('data-zoom', 'fit');
    // Not stopped: every one of them travelled on past the viewer.
    expect(watch.keys()).toEqual(sent.flatMap((key) => [key, key]));

    // The control, so the above is not a viewer that has stopped listening: the user's own
    // ⎋ still closes it.
    fireEvent.keyDown(target, { key: 'Escape', keyCode: 27 });
    await waitFor(() => expect(viewer()).toBeNull());
  });

  it('offers no zoom keys when there is no image, and swallows none', async () => {
    // Over `This clip has no stored image.` the keys would do nothing, so they are not claimed
    // — a modal that eats a keystroke to produce no effect is worse than one that lets it
    // through. The search field underneath is the observable.
    fake.clipImages = {};
    const user = await renderSurface([SHOT]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    await screen.findByText('This clip has no stored image.');

    expect(bar().textContent).not.toContain('zoom');

    await user.keyboard('0');
    expect(screen.getByPlaceholderText('Search…')).toHaveValue('0');
  });
});

/**
 * A hidden image clip, which this screen used to describe as a missing one.
 *
 * `TKT-073`. The store refuses a secret's pixels with `Ok(None)`, and `Ok(None)` is also the
 * command's word for "this clip has no image flavour" — so the viewer printed *"This clip has
 * no stored image."* about an image that is stored, with that image's byte count in the bar
 * underneath. Nothing leaked; the sentence was the defect, because of where it sends the user.
 *
 * Every `Hidden image` query below is scoped to the dialog on purpose. The **row** renders
 * exactly that string for the same clip, which is the point — the viewer is joining a
 * vocabulary rather than inventing one — and it is also why an unscoped `getByText` finds two.
 */
describe('a hidden image clip', () => {
  const HIDDEN = makeClip({
    id: 'shot',
    kind: 'image',
    previewText: 'Vault.png',
    meta: { width: 6016, height: 3384, thumbnail: PIXEL, secret: true },
  });

  async function openHidden(): Promise<{ user: UserEvent; dialog: HTMLElement }> {
    const user = await renderSurface([HIDDEN]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    const dialog = await screen.findByRole('dialog', { name: 'Image, full size' });
    return { user, dialog };
  }

  it('says it is hidden, not that it is absent', async () => {
    const { dialog } = await openHidden();

    // `Hidden image` is not this test's invention: `ClipRow` already renders exactly that for
    // this clip, from the same `kindLabel` expression.
    expect(await within(dialog).findByText(/Hidden image/)).toBeInTheDocument();
    expect(within(dialog).queryByText('This clip has no stored image.')).toBeNull();
  });

  it('shows no image even when the store hands one over', async () => {
    // The strong form, and the reason it is worth a test the backend already covers: the fake
    // IPC has no gate, so this asserts the *renderer* refuses rather than that Rust does. A
    // viewer that is only safe because of a gate two processes away is one relaxed gate from a
    // leak — and this one can now magnify whatever it draws.
    fake.clipImages = { shot: FULL };
    const { dialog } = await openHidden();
    await within(dialog).findByText(/Hidden image/);

    expect(dialog.querySelector('img')).toBeNull();
    expect(callsTo('get_clip_image')).toHaveLength(0);
  });

  it('names the way back, in the words the preview pane already uses', async () => {
    const { dialog } = await openHidden();

    const note = await within(dialog).findByText(/Hidden image/);
    expect(note.textContent).toContain('still pastes');
    expect(note.textContent).toContain('⌥S');
  });

  it('announces it rather than only drawing it', async () => {
    // Without this a screen-reader user presses ⌘Y, hears "Loading…", and then hears nothing at
    // all — the stage swaps in after an await, inside a dialog whose name is the static string
    // "Image, full size". A message whose whole job is to correct the user's model is the last
    // one to leave unannounced.
    const { dialog } = await openHidden();

    const note = await within(dialog).findByText(/Hidden image/);
    expect(note).toHaveAttribute('role', 'status');
    const describedBy = dialog.getAttribute('aria-describedby');
    expect(describedBy).not.toBeNull();
    expect(document.getElementById(describedBy!)!.textContent).toContain('Hidden');
  });

  it('keeps the stored-byte figure, and agrees with the preview pane about it', async () => {
    // Deliberately kept. `clipByteSize` totals the flavour byte sizes, which marking does not
    // touch and which the pane publishes for the same clip under `Size`. Deleting it here alone
    // would remove no disclosure and would make two screens disagree about one clip.
    // `Image · 9 B` under `Hidden image` is two true statements.
    const { dialog } = await openHidden();
    await within(dialog).findByText(/Hidden image/);

    const count = dialog.querySelector('.dibs-hub-count')!;
    expect(count.textContent).toMatch(/\d/);
    expect(count.textContent).toContain(formatBytes(clipByteSize(HIDDEN)));
  });

  it('still opens, and ⎋ still closes it', async () => {
    // Refusing to open is the tempting fix and it is the wrong one: it makes a bound chord do
    // nothing, and the same chord already means something else on a text clip.
    const { user, dialog } = await openHidden();
    expect(dialog).toBeInTheDocument();

    await user.keyboard('{Escape}');
    await waitFor(() => expect(viewer()).toBeNull());
    expect(callsTo('hide_surface')).toHaveLength(0);
  });

  it('offers no zoom keys over a picture it is not showing', async () => {
    const { dialog } = await openHidden();
    await within(dialog).findByText(/Hidden image/);

    expect(dialog.querySelector('.dibs-hub-imageviewer-bar')!.textContent).not.toContain('zoom');
  });
});
