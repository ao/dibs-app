/**
 * Website screenshots — `npm run screenshots`, and `.github/workflows/screenshots.yml`.
 *
 * Not a test suite. `playwright.config.ts` is the BDD suite (`features/`), whose captures are
 * *evidence* and obey `40-validation/screenshot-policy.md`; these are pictures of the app for
 * people deciding whether to install it, so nothing here asserts a pixel. They exist to be
 * reproducible: the same fixture history (`src/fixtures/`), the same clock, the shipped window
 * size, and WebKit — the engine the macOS app's window is drawn with.
 *
 * Best taken on a Mac, where the text is San Francisco. They can be taken on the Linux builder
 * (`scripts/ec2/builder.sh run 'screenshots/linux-fonts.sh npm run screenshots'`), and since
 * 2026-10-26 they are, because nothing heavy runs on the Mac: there the text is Inter, the nearest
 * free face — `screenshots/linux-fonts.sh` says why it is not DejaVu Sans — and the spec reports a
 * Mac platform so every chord is drawn as the app draws it.
 *
 * What they are not: the native window. The macOS frame, its translucency and the menu bar
 * item are drawn by AppKit, not by the webview, so they are not in these images.
 */
import { defineConfig } from '@playwright/test';

// Not 1425: `test:web` owns that port with `reuseExistingServer`, and a run that reused the
// other suite's server would photograph whatever state that server was left in.
const PORT = 1426;

export default defineConfig({
  testDir: './screenshots',
  outputDir: './tmp-screenshots/results',
  workers: 1,
  retries: 0,
  timeout: 60_000,
  reporter: [['list']],
  use: {
    baseURL: `http://localhost:${PORT}`,
    // The shipped hub window (`src-tauri/tauri.conf.json`), at Retina density.
    viewport: { width: 860, height: 800 },
    deviceScaleFactor: 2,
    // The host's own zone otherwise, so a "First copied" time moved by four hours between the Mac
    // and the builder. The fixtures' address is in London.
    timezoneId: 'Europe/London',
    // Inside `contextOptions`: a top-level `reducedMotion` in `use` is not a Playwright test
    // option (1.61's types reject it) and is dropped without a word.
    contextOptions: { reducedMotion: 'reduce' },
    trace: 'retain-on-failure',
  },
  projects: [
    { name: 'light', use: { browserName: 'webkit', colorScheme: 'light' } },
    { name: 'dark', use: { browserName: 'webkit', colorScheme: 'dark' } },
  ],
  webServer: {
    command: `npm run dev:web -- --port ${PORT} --strictPort`,
    url: `http://localhost:${PORT}`,
    reuseExistingServer: false,
    timeout: 90_000,
    stdout: 'ignore',
  },
});
