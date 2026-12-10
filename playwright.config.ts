import { defineConfig } from '@playwright/test';

/**
 * Tier 1 — Gherkin over `npm run dev:web`, in a real browser.
 *
 * `40-validation/strategy.md` §7 is the contract this file implements; every
 * number below cites the item it satisfies. Run it with `npm run test:web`
 * (which is `scripts/tier1.sh`), never with a bare `npx playwright test`: the
 * wrapper is what pins the worker count and prints the tag breakdown §7.7
 * requires.
 *
 * ## Why a second runner exists at all
 *
 * vitest already runs 1,030 tests in jsdom and it carries every claim that can
 * be made about the renderer's *logic*. It cannot carry this tier: jsdom has no
 * layout engine, so it has no `getComputedStyle` that resolves a `calc()`, no
 * device pixel ratio, no `prefers-reduced-motion` to emulate and no pixels to
 * capture. `40-validation/screenshot-policy.md` is entirely about pixels, and
 * §3.5's `dpr` axis alone rules jsdom out. Vitest's own browser mode would
 * bring this same Playwright dependency plus a layer in between, so the cheaper
 * honest answer is Playwright Test for this tier and vitest for the other.
 */
export default defineConfig({
  testDir: './features',

  // Results, traces and the failure screenshots of §2 of the screenshot policy.
  // `/tmp-*` is already gitignored at `.gitignore:40`, so nothing here can be
  // swept into somebody else's commit — which is the hazard `AGENTS.md` §1.9
  // exists for. The policy's preferred home is `features/__traces__/`; that
  // needs a `.gitignore` line this stream does not own (see FINDINGS).
  outputDir: './tmp-tier1/results',

  // Baselines live beside the feature file that takes them, one directory per
  // domain (screenshot-policy §10.1). The template keeps Playwright from
  // appending a platform suffix, because the axes that matter are declared in
  // the capture block and spelled into the filename by `captures.ts`.
  snapshotDir: './features',
  snapshotPathTemplate: '{snapshotDir}/{arg}{ext}',

  // strategy.md §7.9. `AGENTS.md` §4 makes `-j 2` / `--maxWorkers=2` mandatory
  // because this machine is memory-starved, and a browser-per-worker suite has
  // no exemption from that.
  workers: 2,
  fullyParallel: true,
  forbidOnly: true,
  retries: 0, // A flake is a missing axis (screenshot-policy §10.3), not a retry.

  // One throwaway page load before the first scenario, so no scenario pays
  // vite's cold-transform cost inside its own timeout. See the measurement in
  // features/_support/warm.ts.
  globalSetup: './features/_support/warm.ts',

  // strategy.md §7.10 budgets the whole run at under 4 minutes; a single
  // scenario that needs more than 60 s is not slow, it is stuck.
  timeout: 60_000,
  expect: {
    timeout: 7_000,
    // screenshot-policy §6: a crop small enough to be evidence is small enough
    // to be exact. `full` captures may loosen this per capture, and every one
    // that does has to answer §1 again.
    toHaveScreenshot: { maxDiffPixels: 0, animations: 'disabled', caret: 'hide' },
  },

  // A missing baseline is a hard failure, not something the run quietly writes.
  // Creating one is an explicit act: `DIBS_BASELINE=<capture> npm run
  // test:web -- --update-snapshots`, enforced per capture in
  // `features/_support/captures.ts` (screenshot-policy §10.2's "no
  // --update-all").
  updateSnapshots: 'none',

  reporter: [['list'], ['json', { outputFile: 'tmp-tier1/results.json' }]],

  use: {
    baseURL: 'http://localhost:1425',
    // screenshot-policy §3.2: the shipped clipboard window is 860 × 800
    // (`src-tauri/tauri.conf.json:18-19`). 450 × 800 is the list column, it is
    // below the 760px breakpoint at `src/surfaces/clipboard/clipboard.css:648`,
    // and a capture there is of a stacked layout the app never renders.
    viewport: { width: 860, height: 800 },
    // screenshot-policy §3.5: 2 is what this machine renders.
    deviceScaleFactor: 2,
    colorScheme: 'light',
    // screenshot-policy §3.6: two correct renderings exist, so the run names
    // the one it takes. `reduce` is the floor at `src/ui/tokens.css:493-501`.
    //
    // Inside `contextOptions`: a top-level `reducedMotion` in `use` is not a Playwright test
    // option (1.61's types reject it) and was dropped without a word — so until 2026-10-19
    // this suite ran with motion *on*, whatever this comment said.
    contextOptions: { reducedMotion: 'reduce' },
    // The trace artefact of screenshot-policy §2: written on failure, read by a
    // human, never diffed.
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
    video: 'off',
  },

  /**
   * Port 1425, not 1420.
   *
   * `vite.config.ts` pins 1420 with `strictPort`, and another stream commonly
   * has a dev server there already — `lsof -iTCP:1420 -sTCP:LISTEN` found one
   * while this file was being written. Taking a port of our own means the suite
   * neither fights that server nor silently tests whatever checkout it was
   * started from.
   */
  webServer: {
    command: 'npm run dev:web -- --port 1425 --strictPort',
    // `localhost`, not 127.0.0.1: vite binds the IPv6 loopback only, so a curl at
    // 127.0.0.1:1425 answers nothing while localhost answers 200. Polling the
    // wrong one is a 90-second timeout with a started server in the log.
    url: 'http://localhost:1425',
    reuseExistingServer: true,
    timeout: 90_000,
    stdout: 'ignore',
    stderr: 'pipe',
  },
});
