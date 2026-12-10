/**
 * Captures: the part of this harness that can refuse a screenshot.
 *
 * `40-validation/screenshot-policy.md` is a document about **failure** — every
 * one of its axes is there because a capture taken without it has two correct
 * values, so its baseline is a coin flip (§3). The two fields that matter most
 * are the two a runner is most likely to ignore:
 *
 *   * `must-not-pin` (§4) — the values this capture may not fix, because they
 *     are the output under test. Pinning `--dibs-row-height` on a criterion about
 *     the row height being *derived* makes it pass by construction, which is
 *     `AGENTS.md`'s "a test that cannot fail" in image form. This module refuses
 *     to run such a capture, and it goes further: for every `must-not-pin`
 *     variable it asserts the value is still coming from the route's own
 *     computation (`ClipboardSurface.tsx:2386`'s inline `textSizeStyle`), so
 *     deleting the derivation fails the capture rather than moving it.
 *   * `not-proof-of` (§8) — one thing the image cannot establish. Required, never
 *     empty, and echoed into the run report beside the pass, because the
 *     expensive failure here is a capture believed to cover a claim it does not
 *     touch. A pixel diff cannot see `role="status"` versus `role="alert"` and
 *     **will pass when one is swapped for the other** (`src/ui/Toast.tsx:20`).
 *
 * A harness that reads those two fields and does nothing with them is worse than
 * no harness, so nothing here is advisory: a declaration that cannot satisfy a
 * rule throws, and the message names the rule.
 */
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { expect, type TestInfo } from '@playwright/test';
import type { CaptureDecl } from './gherkin';
import { CAPTURE_SETTLE_MS, HARNESS_CLOCK, REPO_ROOT, World } from './world';

/**
 * Sixteen fields. Fifteen are `00-meta/capability-template.md`'s; `clock` is the
 * sixteenth and this harness adds it, because a clipboard row's timestamp is
 * rendered relative for its first seven days
 * (`src/surfaces/clipboard/format.ts:147-150`) and no axis in the policy covers
 * wall-clock drift. See FINDINGS — the policy should grow it.
 */
const REQUIRED = [
  'route',
  'viewport',
  'theme',
  'dpr',
  'media',
  'supports',
  'state',
  'caret',
  'clock',
  'crop',
  'pinned',
  'computed',
  'must-not-pin',
  'proves',
  'human sees',
  'not-proof-of',
] as const;

const NONE = new Set(['none', '(none)', '—', '-']);

function list(value: string): string[] {
  if (NONE.has(value.trim().toLowerCase())) return [];
  return value
    .split(';')
    .flatMap((part) => part.split(','))
    .map((part) => part.trim())
    .filter((part) => part !== '');
}

function pairs(value: string): [string, string][] {
  return list(value).map((entry) => {
    const at = entry.indexOf(':');
    if (at < 0) throw new Error(`"${entry}" is not a "property: value" pair`);
    return [entry.slice(0, at).trim(), entry.slice(at + 1).trim()];
  });
}

/** The shipped window, for the §3.2 check. `src-tauri/tauri.conf.json:18-19`. */
function shippedWindow(): { width: number; minWidth: number } {
  const conf = JSON.parse(
    readFileSync(path.join(REPO_ROOT, 'src-tauri/tauri.conf.json'), 'utf8'),
  ) as { app: { windows: { label: string; width: number; minWidth?: number }[] } };
  const clipboard = conf.app.windows.find((w) => w.label === 'clipboard');
  if (clipboard === undefined) throw new Error('no clipboard window in src-tauri/tauri.conf.json');
  return { width: clipboard.width, minWidth: clipboard.minWidth ?? clipboard.width };
}

export async function takeCapture(
  world: World,
  decl: CaptureDecl,
  testInfo: TestInfo,
  domain: string,
): Promise<void> {
  const field = (name: string): string => {
    const value = decl.fields.get(name);
    if (value === undefined || value.trim() === '') {
      throw new Error(
        `capture "${decl.name}" (${world.testInfo.file}:${decl.line}) has no "${name}:" field. ` +
          `All of ${REQUIRED.join(', ')} are required — screenshot-policy.md §3 and §8.`,
      );
    }
    return value.trim();
  };
  for (const name of REQUIRED) field(name);

  // ── §10.2: no bulk refresh ───────────────────────────────────────────────
  if (testInfo.config.updateSnapshots !== 'none') {
    const allowed = (process.env['DIBS_BASELINE'] ?? '')
      .split(',')
      .map((entry) => entry.trim())
      .filter((entry) => entry !== '');
    if (!allowed.includes(decl.name)) {
      throw new Error(
        `refusing to write the baseline for "${decl.name}": --update-snapshots requires ` +
          `DIBS_BASELINE to name each capture being regenerated (screenshot-policy.md §10.2 — ` +
          `the runner has no --update-all). Currently allowed: ${allowed.length === 0 ? '(none)' : allowed.join(', ')}`,
      );
    }
  }

  // ── §4: the pin the criterion is about ───────────────────────────────────
  const mustNotPin = list(field('must-not-pin'));
  const pinned = pairs(field('pinned'));
  if (mustNotPin.length === 0 && pinned.length > 0) {
    throw new Error(
      `capture "${decl.name}" pins ${pinned.length} value(s) and declares must-not-pin: none. ` +
        'A capture that pins anything has to say what it may not pin (screenshot-policy.md §4).',
    );
  }
  for (const [property] of pinned) {
    if (mustNotPin.includes(property)) {
      throw new Error(
        `capture "${decl.name}" pins ${property}, which its own must-not-pin field forbids ` +
          '(screenshot-policy.md §4: the capture would pass by construction).',
      );
    }
  }
  if (list(field('not-proof-of')).length === 0) {
    throw new Error(
      `capture "${decl.name}" declares not-proof-of: none. Every capture states one thing its own ` +
        'image cannot establish (screenshot-policy.md §8).',
    );
  }

  // ── the axes are asserted against the page, not trusted ──────────────────
  const [declaredWidth, declaredHeight] = field('viewport')
    .split(/x|×/)
    .map((part) => Number(part.trim()));
  const viewport = world.page.viewportSize();
  expect(viewport, 'the page has no viewport').not.toBeNull();
  expect(
    { width: viewport!.width, height: viewport!.height },
    `capture "${decl.name}" declares viewport ${field('viewport')}`,
  ).toEqual({ width: declaredWidth, height: declaredHeight });
  const shipped = shippedWindow();
  if (declaredWidth! < shipped.minWidth && decl.fields.get('narrow-layout-under-test') !== 'yes') {
    throw new Error(
      `capture "${decl.name}" declares ${declaredWidth}px, below the shipped window's minWidth ` +
        `${shipped.minWidth} (src-tauri/tauri.conf.json). The app cannot reach that width by dragging, so the ` +
        'capture is of a layout it never renders. Add "narrow-layout-under-test: yes" if that is the point ' +
        '(screenshot-policy.md §3.2).',
    );
  }

  const declaredDpr = Number(field('dpr'));
  const declaredTheme = field('theme');
  const declaredMedia = field('media');
  const engine = await world.page.evaluate(
    ({ media, supportsDecl }) => ({
      dpr: window.devicePixelRatio,
      dark: window.matchMedia('(prefers-color-scheme: dark)').matches,
      mediaMatches: media === 'none' ? null : window.matchMedia(`(${media})`).matches,
      supports: supportsDecl.map(([property, value]) => CSS.supports(property, value)),
      now: Date.now(),
    }),
    {
      media: declaredMedia,
      supportsDecl: pairs(field('supports')).map(([property, rest]) => {
        const at = rest.lastIndexOf('=');
        return [property, at < 0 ? rest : rest.slice(0, at).trim()] as [string, string];
      }),
    },
  );
  expect(engine.dpr, `capture "${decl.name}" declares dpr ${declaredDpr}`).toBe(declaredDpr);
  expect(engine.dark ? 'dark' : 'light', `capture "${decl.name}" declares theme ${declaredTheme}`).toBe(declaredTheme);
  if (engine.mediaMatches !== null) {
    expect(engine.mediaMatches, `capture "${decl.name}" declares media ${declaredMedia}, which does not match`).toBe(
      true,
    );
  }

  // §3.7: a feature-gated rule has two correct baselines. The declaration says
  // which engine answer it was taken under, and that is checked — so the day
  // Chromium starts supporting `corner-shape`, the capture fails and asks to be
  // re-read rather than silently changing what it proves.
  pairs(field('supports')).forEach(([property, rest], index) => {
    const at = rest.lastIndexOf('=');
    if (at < 0) {
      throw new Error(
        `capture "${decl.name}" declares supports "${property}: ${rest}" with no "= true|false". ` +
          'A supports axis has to say which of the two renderings this baseline is (screenshot-policy.md §3.7).',
      );
    }
    const declared = rest.slice(at + 1).trim() === 'true';
    expect(
      engine.supports[index],
      `capture "${decl.name}" declares supports(${property}) = ${declared} in this engine`,
    ).toBe(declared);
  });

  // The sixteenth axis. A row is `Nd ago` for seven days after the fixture
  // clock (`format.ts:147-150`), so the gap is the thing to assert, not the date.
  expect(engine.now, `capture "${decl.name}" declares clock ${field('clock')}`).toBe(Date.parse(field('clock')));
  expect(Date.parse(field('clock'))).toBe(Date.parse(HARNESS_CLOCK));
  const gapDays = (Date.parse(field('clock')) - World.fixtureClock()) / 86_400_000;
  expect(
    gapDays,
    'the harness clock is within seven days of the fixture clock, so a row renders a relative ' +
      'time that changes with the wall clock (src/surfaces/clipboard/format.ts:149)',
  ).toBeGreaterThan(7);

  // §3.8 — all four sub-axes stated, and the pointer actually parked. A parked
  // pointer is not passive: `src/ui/List.tsx` moves the selection on mousemove.
  const state = field('state');
  for (const axis of ['scroll', 'pointer', 'focus', 'elapsed']) {
    if (!state.includes(axis)) {
      throw new Error(
        `capture "${decl.name}" state field does not state "${axis}" (screenshot-policy.md §3.8 — ` +
          `all four of scroll, pointer, focus, elapsed).`,
      );
    }
  }
  const parked = /pointer parked at (\d+),(\d+)/.exec(state);
  if (parked === null) {
    throw new Error(
      `capture "${decl.name}" state must say "pointer parked at <x>,<y>" so the capture is not at the ` +
        "mercy of wherever the previous step left the mouse (screenshot-policy.md §3.8).",
    );
  }
  await world.page.mouse.move(Number(parked[1]), Number(parked[2]));

  // ── §5: computed values are read back, never pinned ──────────────────────
  const rootSelector = '.dibs-root';
  const computed = pairs(field('computed'));
  const resolved = await world.page.evaluate(
    ({ selector, properties }) => {
      const root = document.querySelector(selector);
      if (root === null) return null;
      const style = getComputedStyle(root);
      const inline = (root as HTMLElement).style;
      return {
        values: properties.map((property) => style.getPropertyValue(property).trim()),
        inline: properties.map((property) => inline.getPropertyValue(property).trim()),
      };
    },
    { selector: rootSelector, properties: [...computed.map(([property]) => property), ...mustNotPin] },
  );
  expect(resolved, `no ${rootSelector} on the page`).not.toBeNull();
  computed.forEach(([property, expected], index) => {
    expect(resolved!.values[index], `capture "${decl.name}" computed ${property}`).toBe(expected);
  });
  // The other half of §4: a must-not-pin variable has to still be arriving from
  // the route's own inline style. If `textSizeStyle` stops being applied the
  // value falls back to `src/ui/tokens.css` (44px for the row) and this fails —
  // which is the whole point of not pinning it.
  mustNotPin.forEach((property, offset) => {
    const index = computed.length + offset;
    expect(
      resolved!.inline[index],
      `capture "${decl.name}" declares must-not-pin ${property}, so the route has to be computing it ` +
        `(ClipboardSurface.tsx:2386). It is absent from ${rootSelector}'s inline style, which means the ` +
        'capture would be showing the token-file fallback instead of the derivation.',
    ).not.toBe('');
  });

  // ── §9: the caret ────────────────────────────────────────────────────────
  const caret = field('caret');
  const crop = field('crop');
  const rect =
    crop === 'full'
      ? null
      : (() => {
          const parts = crop.split(',').map((part) => Number(part.trim()));
          if (parts.length !== 4 || parts.some((part) => Number.isNaN(part))) {
            throw new Error(`capture "${decl.name}" crop must be "x,y,w,h" absolute or "full" (§6): got "${crop}"`);
          }
          return { x: parts[0]!, y: parts[1]!, width: parts[2]!, height: parts[3]! };
        })();

  if (caret === 'suppressed') {
    // One style injection, no layout change. `rg -n 'caret-color' src/` → no
    // matches, so nothing in the app does this for us.
    await world.page.addStyleTag({ content: '* { caret-color: transparent !important; }' });
  } else if (caret === 'cropped out') {
    if (rect === null) {
      throw new Error(`capture "${decl.name}" says caret: cropped out but takes a full-frame capture (§9).`);
    }
    const focused = await world.page.evaluate(() => {
      const active = document.activeElement;
      if (active === null || active === document.body) return null;
      const box = active.getBoundingClientRect();
      return { x: box.x, y: box.y, width: box.width, height: box.height, tag: active.tagName };
    });
    if (focused !== null) {
      const overlaps =
        focused.x < rect.x + rect.width &&
        focused.x + focused.width > rect.x &&
        focused.y < rect.y + rect.height &&
        focused.y + focused.height > rect.y;
      expect(
        overlaps,
        `capture "${decl.name}" says caret: cropped out, but the focused ${focused.tag} at ` +
          `${Math.round(focused.x)},${Math.round(focused.y)} ${Math.round(focused.width)}×${Math.round(focused.height)} ` +
          `overlaps the crop ${crop}. Every clipboard-route capture contains a blinking caret by default ` +
          '(screenshot-policy.md §9).',
      ).toBe(false);
    }
  } else if (caret === 'under test') {
    throw new Error(
      `capture "${decl.name}" says caret: under test. There is no CSS route to freezing a UA text caret, ` +
        'so this answer needs a harness mechanism that does not exist (screenshot-policy.md §9 answer 3, ' +
        'open question 3). Write the criterion as a relation over two captures 500 ms apart, or crop it out.',
    );
  } else {
    throw new Error(
      `capture "${decl.name}" caret: "${caret}" — the three allowed answers are suppressed, cropped out, ` +
        'under test (screenshot-policy.md §9).',
    );
  }

  // An absolute crop is also an assertion about position (§6). `contains:` makes
  // that assertion legible: if a regression moves the element out of the crop the
  // failure says so, instead of the diff going blank.
  const contains = decl.fields.get('contains');
  if (contains !== undefined && contains !== '' && rect !== null) {
    const box = await world.page.locator(contains).first().boundingBox();
    expect(box, `capture "${decl.name}" contains: ${contains} — not on the page`).not.toBeNull();
    const inside =
      box!.x >= rect.x - 1 &&
      box!.y >= rect.y - 1 &&
      box!.x + box!.width <= rect.x + rect.width + 1 &&
      box!.y + box!.height <= rect.y + rect.height + 1;
    expect(
      inside,
      `capture "${decl.name}" declares crop ${crop}, but ${contains} is at ` +
        `${Math.round(box!.x)},${Math.round(box!.y)} ${Math.round(box!.width)}×${Math.round(box!.height)} — ` +
        'partly or wholly outside it (screenshot-policy.md §6: a crop is an assertion about position too).',
    ).toBe(true);
  }

  // §7.12: a settled frame. The wire is already quiet by the time a capture step
  // runs; this is the paint after it.
  await world.page.waitForTimeout(CAPTURE_SETTLE_MS);

  // The axes are in the filename (screenshot-policy §10.1): a light and a dark
  // baseline of one capture are two files whose difference is legible in
  // `git status`.
  //
  // The platform is one of them. The glyphs are the system's: San Francisco on a
  // Mac, fontconfig's answer (DejaVu Sans) on the Linux builder, so the same
  // capture taken on each differs in every letter and neither is wrong. With one
  // file for both, tier 1 on the builder failed DIBS-066 #1 on a good tree. So the
  // Mac baseline keeps the name it has always had, and any other platform's
  // carries a suffix: `…--dpr2--linux.png`. Each is made the same way, on its own
  // platform (`DIBS_BASELINE=… -- --update-snapshots`), and neither stands in
  // for the other.
  const platform = process.platform === 'darwin' ? '' : `--${process.platform}`;
  const file = `${decl.name}--${declaredTheme}--dpr${declaredDpr}${platform}.png`;

  // Echoed into the report so a green capture is never read as more than it is.
  testInfo.annotations.push({ type: 'not-proof-of', description: `${decl.name}: ${field('not-proof-of')}` });

  await expect(world.page).toHaveScreenshot([domain, '__baselines__', file], {
    ...(rect === null ? {} : { clip: rect }),
    // §6: exact for a crop, a compromise for a full frame.
    ...(rect === null ? { maxDiffPixelRatio: 0.001, maxDiffPixels: undefined } : { maxDiffPixels: 0 }),
    animations: 'disabled',
    caret: 'hide',
  });
}
