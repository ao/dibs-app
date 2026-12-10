/**
 * Warm the dev server before the first scenario, and fail loudly if it cannot be
 * warmed.
 *
 * `npm run dev:web` is `vite` with no pre-bundle step, so the first page load
 * transforms the whole module graph on demand. Measured: against a
 * just-started server, two workers racing that first load took **longer than
 * 15 seconds** to reach `src/ipc/client.ts`'s lazy `import('./mock')`, and both
 * scenarios failed with "the app never imported src/ipc/mock.ts" — a cold cache
 * wearing a broken-harness costume. One throwaway page pays that cost once,
 * outside any scenario's timeout, and every worker after it gets a warm server.
 *
 * It is also the suite's smoke test: if the panel does not reach 999 rows here,
 * nothing downstream is worth running and the message says so once rather than
 * fourteen times.
 */
import { chromium, type FullConfig } from '@playwright/test';

export default async function warm(config: FullConfig): Promise<void> {
  const baseURL = config.projects[0]?.use.baseURL;
  if (typeof baseURL !== 'string') throw new Error('no baseURL in playwright.config.ts');

  const browser = await chromium.launch();
  try {
    const page = await browser.newPage({ viewport: { width: 860, height: 800 } });
    const started = Date.now();
    await page.goto(`${baseURL}/?surface=clipboard&mode=clips`, { waitUntil: 'load', timeout: 120_000 });
    // Waited for, not asserted on first paint. The footer renders **"0 items"**
    // before the first `list_clips` answers — measured here, on the first attempt
    // at this check — so a one-shot read of `.dibs-hub-count` catches the empty frame
    // on a cold server and reads as "dev:web is not serving the fixtures".
    await page.locator('.dibs-hub-count').waitFor({ state: 'visible', timeout: 120_000 });
    let count: string | undefined;
    const deadline = Date.now() + 120_000;
    do {
      count = (await page.locator('.dibs-hub-count').textContent())?.trim();
      if (count === '999 items') break;
      await page.waitForTimeout(250);
    } while (Date.now() < deadline);
    if (count !== '999 items') {
      throw new Error(
        `the harness warmed up to ".dibs-hub-count" = "${count}", not "999 items". Either dev:web is not ` +
          'serving src/fixtures/clips.json or the footer changed — check before reading any failure below.',
      );
    }
    process.stdout.write(`Tier 1: dev server warm in ${Math.round((Date.now() - started) / 100) / 10}s, 999 clips\n`);
  } finally {
    await browser.close();
  }
}
