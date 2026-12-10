/**
 * The website's screenshots of Dibs, one per thing worth showing, in light and dark.
 *
 * Each shot drives the web harness (`npm run dev:web`: the real UI, the mock backend and the
 * 999-clip fixture history) the way a person would — chords and clicks, never by reaching into
 * state — so a shot is also a check that the route to it still works. Files land in
 * `tmp-screenshots/<light|dark>/<name>.png`; the workflow uploads that directory.
 *
 * To add one: a `shot()` call below. Keep the name stable — the website refers to it.
 */
import { mkdirSync } from 'node:fs';
import path from 'node:path';
import { expect, test, type Page } from '@playwright/test';

/** The BDD harness's clock (`features/_support/world.ts`), so "2 hours ago" is the same every run. */
const CLOCK = '2026-10-14T12:00:00.000Z';
// The repo root: Playwright runs from the config's directory, and this package is ESM, so
// there is no `__dirname` to lean on.
const OUT = path.resolve('tmp-screenshots');

/**
 * The harness's surfaces are translucent because the app's window frosts what is behind it
 * (`--dibs-vibrancy`, a backdrop-filter). Headless WebKit draws no backdrop-filter, so a
 * screenshot would show the list *through* the actions and Settings, sharp — which the app
 * never does. An opaque surface is the nearer picture of frosted glass.
 */
const OPAQUE_SURFACES = `
  :root { --dibs-bg: rgb(246 246 248); }
  @media (prefers-color-scheme: dark) { :root { --dibs-bg: rgb(24 24 27); } }
`;

/**
 * The URL the app's own lazy `import('./mock')` fetched (`src/ipc/client.ts`), per page — importing
 * that same URL in the page reaches the module instance the app is using, as the BDD suite's
 * bridge does (`features/_support/world.ts`). Read off the request, because `setFixedTime`
 * replaces `performance` and its resource entries come back empty.
 */
const mockUrls = new WeakMap<Page, string>();

async function open(page: Page): Promise<void> {
  page.on('request', (request) => {
    if (!mockUrls.has(page) && /\/src\/ipc\/mock\.ts(\?|$)/.test(request.url())) mockUrls.set(page, request.url());
  });
  // `setFixedTime` freezes `Date.now()` and leaves timers running, which the 60 ms search
  // debounce needs.
  await page.clock.setFixedTime(new Date(CLOCK));
  // A Mac, whatever this runs on. `accelerator.ts` reads `navigator.platform` once, at load, and
  // draws `CmdOrCtrl` as ⌘ on a Mac and ⌃ anywhere else — so a shot taken on the Linux builder
  // showed "⌃Y preview" and "⌃⇧V paste next", chords that do nothing in an app that only runs on
  // macOS. Before the page's own scripts, which is the only time it can be set.
  await page.addInitScript(() => {
    Object.defineProperty(Navigator.prototype, 'platform', { get: () => 'MacIntel', configurable: true });
  });
  // `?demo=1` (src/ipc/demo.ts): application icons, a build line and believable Ask answers
  // instead of the fixtures' test text. Rows, counts and behaviour are unchanged.
  await page.goto('/?demo=1', { waitUntil: 'load' });
  await page.addStyleTag({ content: OPAQUE_SURFACES });
  // All: the field with no scope chip, and the hint line under it (design G8 — the tab strip is
  // behind `ui.showTabs`, off as shipped).
  await expect(page.getByLabel('Search everything')).toBeVisible();
  await expect(page.locator('.dibs-hub-scopechip')).toHaveCount(0);
  await expect(page.getByRole('option').first()).toBeVisible();
}

/** Wait for fonts and a quiet frame, then write the picture. */
async function shot(page: Page, name: string): Promise<void> {
  await page.evaluate(() => document.fonts.ready);
  // Two frames: the one that applied the last state change, and one after it.
  await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  const dir = path.join(OUT, test.info().project.name);
  mkdirSync(dir, { recursive: true });
  await page.screenshot({ path: path.join(dir, `${name}.png`), animations: 'disabled', caret: 'hide' });
}

/**
 * What macOS says, not anything a person does in the window: Apple's on-device model is ready on
 * this Mac. `__setOnDeviceState` does what Rust does then (`ai::on_device::decide`) — Ask on and
 * Apple chosen, once, because no one switched Ask off or chose a provider — and announces it, so
 * the surfaces redraw as they would. The harness's Mac otherwise has Apple Intelligence off.
 */
async function appleModelReady(page: Page): Promise<void> {
  await expect.poll(() => mockUrls.get(page) ?? null, { message: 'the app never imported src/ipc/mock.ts' }).not.toBeNull();
  await page.evaluate(async (url) => {
    const mock = (await import(/* @vite-ignore */ url)) as { __setOnDeviceState: (state: string) => void };
    mock.__setOnDeviceState('available');
  }, mockUrls.get(page) ?? '');
}

/**
 * ⌘5, then "Turn on Ask AI" pressed as a person presses it: on a card that has stopped moving.
 *
 * The off card is drawn in two answers. `get_settings` puts it up (`ClipboardSurface`), then
 * `ask_on_device_status` adds Apple's model's state (`OnDeviceStatusPanel`) above the switch, about
 * 120 px of it. At gate run 4 (0.5.1, light) that answer landed inside the click: Playwright's
 * hit-target check passed on the pointerdown, the panel was drawn, the mouseup landed on the panel,
 * and the button never had a click — Ask stayed off. The panel is the last thing that moves the
 * switch, so this waits for the switch to be where the click lands; it does not retry the click.
 *
 * Then Ask itself, by what only Ask on draws: the composer, labelled "Ask AI" exactly. The check
 * this replaces, `getByLabel('Ask AI')`, is a substring match that "Ask AI is off" satisfies too,
 * so it passed with Ask still off.
 */
async function turnAskOn(page: Page): Promise<void> {
  await page.keyboard.press('Meta+5');
  const off = page.getByRole('region', { name: 'Ask AI is off', exact: true });
  await expect(off.getByRole('region', { name: 'Apple on-device model', exact: true })).toBeVisible();
  await off.getByRole('button', { name: 'Turn on Ask AI', exact: true }).click();
  await expect(page.getByRole('textbox', { name: 'Ask AI', exact: true })).toBeVisible();
  await expect(off).toHaveCount(0);
}

/** The scope chip at the field's left, which says which tab a chord reached. */
const chip = (page: Page) => page.locator('.dibs-hub-scopechip .dibs-hub-scopelabel');

test('the five tabs', async ({ page }) => {
  await open(page);
  await shot(page, '1-all');

  await page.keyboard.press('Meta+2');
  await expect(chip(page)).toHaveText('Clips');
  await shot(page, '2-clips');

  await page.keyboard.press('Meta+3');
  await expect(chip(page)).toHaveText('Apps');
  // Every icon drawn: they arrive one by one, and the light shot at 0.4.0's first run came out
  // with the last three rows bare. Thirteen images — Cap has none, and draws the fallback.
  await expect
    .poll(() =>
      page
        .locator('img.dibs-hub-appicon')
        .evaluateAll((imgs) => (imgs as HTMLImageElement[]).filter((i) => i.complete && i.naturalWidth > 0).length),
    )
    .toBeGreaterThanOrEqual(13);
  await shot(page, '3-launcher');

  await page.keyboard.press('Meta+4');
  await expect(chip(page)).toHaveText('Notes');
  // The vault's notes are answered after the app's own, so a shot taken on the chip alone could
  // come out without the Obsidian section (the light one did, at 0.3.0's first run).
  await expect(page.getByRole('option', { name: /Dibs roadmap/ })).toBeVisible();
  await shot(page, '4-notes');

  // Ask AI ships off where Apple's model cannot answer — the harness's Mac has Apple Intelligence
  // off — so this is what a new install shows on ⌘5 there: the way to turn it on, and the switch.
  await page.keyboard.press('Meta+5');
  await expect(page.getByRole('region', { name: 'Ask AI is off' })).toBeVisible();
  // The keyboard is on the card, not its switch, so a stray ↵ cannot turn Ask AI on.
  await expect(page.getByRole('button', { name: 'Turn on Ask AI' })).not.toBeFocused();
  await shot(page, '5-ask-off');
});

test('searching, and acting on a clip', async ({ page }) => {
  await open(page);
  await page.keyboard.press('Meta+2');
  const selected = page.getByRole('option', { selected: true });
  const unfiltered = await selected.textContent();
  // 'https': a word the fixtures really contain, so the list is links from four sites. 'json' was
  // in no clip, and the fuzzy matcher answered with SQL — a picture of search looking broken.
  await page.getByRole('combobox', { name: 'Search clipboard history' }).fill('https');
  // The search has answered when the selected row is no longer the unfiltered list's first.
  // Not the footer: "200 items of 999" — the unfiltered page — matches /items of N/ too, and
  // a probe on CI showed → landing in exactly that window.
  await expect(selected).not.toHaveText(unfiltered ?? '');
  await shot(page, '6-search');

  // → opens the verbs for the selected clip.
  await page.keyboard.press('ArrowRight');
  await expect(page.getByLabel('Search actions')).toBeVisible();
  await shot(page, '7-actions');
});

test('Ask, turned on and in a conversation', async ({ page }) => {
  await open(page);
  await turnAskOn(page);

  // The web harness's Ask backend (src/surfaces/ask/devBackend.ts) has a key stored for the
  // shipped provider, Anthropic, so Ask is ready at once and the "add your key" card does not
  // appear here. On a real install with no key, it would — see `setupNeed` in
  // src/surfaces/ask/models.ts. Ready is when the model pill names a provider: drawn only once the
  // catalogue has answered and a model resolved, which is when `setupNeed` has decided. Counted
  // before that, as it was, the card was absent whatever Ask was about to draw.
  await expect(page.locator('.ask-model-pill-provider')).toBeVisible();
  await expect(page.getByRole('region', { name: 'Set up Ask' })).toHaveCount(0);
  await shot(page, '8-ask');

  // A past conversation (devBackend.ts's `seed`), resumed — from the Recent column by its heading:
  // the saved prompts under it are `.ask-empty-row`s too, and they come with the catalogue, which
  // is asked for before the recents are. With the recents a second late, the first such row was
  // "Translate to French", and the click put its keyword in the composer instead of opening a
  // thread.
  const recent = page
    .locator('.ask-empty-section', { has: page.getByRole('heading', { name: /^Recent/ }) })
    .locator('.ask-empty-row')
    .first();
  await expect(recent).toBeVisible();
  await recent.click();
  await expect(page.locator('.ask-empty')).toBeHidden();
  await shot(page, '9-ask-thread');
});

test('Settings', async ({ page }) => {
  await open(page);
  await page.keyboard.press('Meta+,');
  await expect(page.getByRole('heading').first()).toBeVisible();
  await shot(page, '10-settings');
});

test('Settings › Ask, with every provider and its key', async ({ page }) => {
  await open(page);
  // The providers are drawn only while Ask is on, so a press of the switch that was lost failed
  // this one later, at the radiogroup, with Ask still off on the page.
  await turnAskOn(page);
  await page.keyboard.press('Meta+,');
  await page.locator('.dibs-set-sidebar').getByRole('tab', { name: 'Ask', exact: true }).click();
  await expect(page.getByRole('radiogroup', { name: 'Provider Ask uses' })).toBeVisible();
  await shot(page, '11-settings-ask');
});

test('a shell command, run from the field', async ({ page }) => {
  await open(page);
  // Shell commands ship off, and only a yes in a dialog turns them on: macOS's own in the app,
  // `window.confirm` in the harness (`shell_enable` in src/ipc/mock.ts). This is that yes.
  page.once('dialog', (dialog) => void dialog.accept());
  // `!` as the first key makes the Shell chip; with the shell off, its one row turns it on.
  await page.keyboard.type('!');
  await expect(chip(page)).toHaveText('Shell');
  await expect(page.getByRole('option', { name: /Turn on shell commands/ })).toBeVisible();
  await page.keyboard.press('Enter');
  await expect(page.locator('.dibs-hub-shell-empty')).toBeVisible();

  // `!cd` moves the folder beside the field; no command runs.
  await page.keyboard.type('cd ~/src');
  await expect(page.getByRole('option', { name: /Move to/ })).toBeVisible();
  await page.keyboard.press('Enter');
  await expect(page.locator('.dibs-hub-cwdchip')).toHaveText('~/src');

  // The harness runs `echo` and nothing else (src/ipc/mockShell.ts) — a browser cannot run a
  // command, and this picture does not pretend to. What `echo` prints here is what it prints on a Mac.
  await page.keyboard.type('echo "Hello from Dibs"');
  await page.keyboard.press('Enter');
  await expect(page.locator('.dibs-hub-shellstatus')).toContainText('✓ in');
  await expect(page.locator('.dibs-hub-shellout')).toContainText('Hello from Dibs');
  // The "Shell commands are on" toast has had its 2.5 s.
  await expect(page.locator('.dibs-toast')).toHaveCount(0, { timeout: 10_000 });
  await shot(page, '12-shell');
});

test('Places, at ~', async ({ page }) => {
  await open(page);
  // `~` alone: the places a person goes, before they have typed where (`files::places`), above
  // everything else under a Files header. `?demo=1` names the OneDrive folder a personal one.
  await page.keyboard.type('~');
  await expect(page.getByRole('option', { name: /iCloud Drive/ })).toBeVisible();
  // The OneDrive folder, and a Finder favourite inside it.
  await expect(page.getByRole('option', { name: /OneDrive \(Personal\) · cloud/ })).toBeVisible();
  await shot(page, '13-places');
});

test('Settings › Ask, answered on this Mac by Apple\'s model', async ({ page }) => {
  await open(page);
  await appleModelReady(page);
  await page.keyboard.press('Meta+,');
  await page.locator('.dibs-set-sidebar').getByRole('tab', { name: 'Ask', exact: true }).click();
  await expect(page.getByRole('region', { name: 'Apple on-device model' })).toContainText('Ask is on, answered on this Mac');
  await shot(page, '14-settings-ask-on-device');
});

test('the next meeting, from the field', async ({ page }) => {
  await open(page);
  // `@calendar` and a space make the Calendar chip; "next meeting" is one of its phrases.
  await page.keyboard.type('@calendar ');
  await expect(chip(page)).toHaveText('Calendar');
  await page.keyboard.type('next meeting');
  const row = page.getByRole('option', { name: /Next meeting/ });
  await expect(row).toBeVisible();
  await expect(row).toHaveAttribute('aria-selected', 'true');
  // Nothing is read until ↵, and macOS asks the first time — yes, in this harness
  // (`src/ipc/mockAgenda.ts`, whose day is stopped at 10:00 on a Tuesday).
  await page.keyboard.press('Enter');
  // The card, not the list's own region, which the Calendar chip also names "Calendar".
  await expect(page.locator('.dibs-hub-agendacard')).toContainText('Standup');
  await shot(page, '15-next-meeting');
});

// ── 0.4.0 ───────────────────────────────────────────────────────────────────────────────────────

/**
 * One of the harness's own modules, as the app imported it: `mock.ts` imports its neighbours by
 * path with no query, so the same path from the page reaches the same instance (and its state).
 */
async function withMockModule(page: Page, file: string, call: string, args: unknown[]): Promise<void> {
  await expect.poll(() => mockUrls.get(page) ?? null, { message: 'the app never imported src/ipc/mock.ts' }).not.toBeNull();
  const recorded = mockUrls.get(page) ?? '';
  const url = file === 'mock.ts' ? recorded : new URL(`/src/ipc/${file}`, recorded).href;
  await page.evaluate(
    async ([u, fn, a]) => {
      const mod = (await import(/* @vite-ignore */ u as string)) as Record<string, (...x: unknown[]) => unknown>;
      await mod[fn as string]!(...(a as unknown[]));
    },
    [url, call, args] as const,
  );
}

/**
 * What a lone Mac's sync is before anyone sets it up, as Rust says it (`SyncService::start` with no
 * key: `NoticeKind::Ready`, nothing in the folder, no Mac listed). The harness's seed is two Macs
 * already syncing — the state of the everyday tests, not of a new install.
 */
async function syncReadyOnALoneMac(page: Page): Promise<void> {
  await withMockModule(page, 'mockSync.ts', 'setMockSyncStatus', [
    {
      state: 'off',
      devices: [],
      hasKey: false,
      keptHere: {},
      lastRoundAt: null,
      noticeKind: 'ready',
      notice: 'Sync is ready. Nothing from your history leaves this Mac until another of your Macs joins it.',
    },
  ]);
}

async function openSyncSettings(page: Page): Promise<void> {
  await page.keyboard.press('Meta+,');
  await page.locator('.dibs-set-sidebar').getByRole('tab', { name: 'Sync', exact: true }).click();
}

/** Centre an element in Settings' scrolling pane, so what is around it shows too. */
async function centre(page: Page, selector: string): Promise<void> {
  await page.locator(selector).first().evaluate((el) => el.scrollIntoView({ block: 'center' }));
}

test('Settings › Sync, ready on a Mac of its own', async ({ page }) => {
  await open(page);
  await syncReadyOnALoneMac(page);
  await openSyncSettings(page);
  const row = page.locator('[data-kind=syncStatus]');
  await expect(row).toContainText('Sync is ready. Nothing from your history leaves this Mac');
  await expect(row.getByRole('button', { name: 'Show recovery code' })).toBeVisible();
  await centre(page, '[data-kind=syncStatus]');
  await shot(page, '16-settings-sync');
});

test('Settings › Sync, choosing where your Macs meet', async ({ page }) => {
  await open(page);
  await syncReadyOnALoneMac(page);
  await openSyncSettings(page);
  const row = page.locator('[data-kind=syncStatus]');
  // On a Mac with no key, "Show recovery code" asks where first (`SyncFolderPicker`); nothing is
  // made until Continue.
  await row.getByRole('button', { name: 'Show recovery code' }).click();
  const picker = page.getByRole('group', { name: 'Where your Macs meet' });
  await expect(picker).toContainText('Choose where your Macs meet');
  await expect(picker.getByRole('list', { name: 'What happens there' })).toContainText('Dibs will make a folder');
  await centre(page, '.dibs-sync-picker');
  await shot(page, '17-sync-folder-picker');
});

test('a note, made sticky', async ({ page }) => {
  // A sticky is a window of its own (`?surface=sticky&note=<id>`, made by `stickies::commands`)
  // at its default size, `stickies::DEFAULT_SIZE`, 260 × 220 points.
  await page.setViewportSize({ width: 260, height: 220 });
  await page.clock.setFixedTime(new Date(CLOCK));
  await page.addInitScript(() => {
    Object.defineProperty(Navigator.prototype, 'platform', { get: () => 'MacIntel', configurable: true });
  });
  // What ⌥⌘S on the note did, in the panel, before this window opened: the note is a sticky. The
  // harness keeps its state per page, so the sticky is made in this one, before the harness's
  // backend answers the window's first question — as Rust has made it before the window asks.
  let ready!: () => void;
  const made = new Promise<void>((done) => (ready = done));
  await page.route(/\/src\/ipc\/mock\.ts(\?|$)/, async (route) => {
    await made;
    await route.continue();
  });
  await page.goto('/?demo=1&surface=sticky&note=NOTE-RANK-SHOPPING', { waitUntil: 'domcontentloaded' });
  await page.evaluate(async () => {
    const m = (await import(/* @vite-ignore */ '/src/ipc/mockStickies.ts')) as { mockStickyMade: (id: string) => void };
    m.mockStickyMade('NOTE-RANK-SHOPPING');
  });
  ready();
  await expect(page.locator('.stk-header[aria-label^="Sticky: "]')).toBeVisible();
  await expect(page.locator('.stk-root')).toContainText('Milk');
  await shot(page, '18-sticky');
});

test('System Settings, from the field', async ({ page }) => {
  await open(page);
  // A pane by its own name (`settings_panes`): Displays is the first row, and → lists its pages.
  await page.keyboard.type('display');
  const pane = page.getByRole('option', { name: /^Displays/ }).first();
  await expect(pane).toBeVisible();
  await expect(pane).toHaveAttribute('aria-selected', 'true');
  await page.keyboard.press('ArrowRight');
  await expect(page.getByRole('option', { name: /Night Shift/ })).toBeVisible();
  await shot(page, '19-system-settings');
});

test('a board of clips', async ({ page }) => {
  await open(page);
  // "Add to board…" has no chord as shipped (→ or ⌘K reach it, and in this harness the verb's
  // run is Rust's); a person who uses boards sets one in Settings › Hotkeys. This is that setting.
  await withMockModule(page, 'mock.ts', 'mockInvoke', ['set_setting', { key: 'hotkey.addToBoard', value: 'Alt+B' }]);
  // Three clips onto a board named "Launch": the code, the migration note and the checkout link.
  for (const [down, created] of [[1, true], [2, false], [2, false]] as const) {
    for (let i = 0; i < down; i++) await page.keyboard.press('ArrowDown');
    await page.keyboard.press('Alt+B');
    const find = page.getByLabel('Find a board, or name a new one');
    await expect(find).toBeVisible();
    await find.fill('Launch');
    const boards = page.getByRole('listbox', { name: 'Boards' });
    await expect(boards.getByRole('option', { name: created ? /New board/ : /Launch/ }).first()).toBeVisible();
    if (!created) await expect(boards.getByRole('option').first()).not.toContainText('New board');
    await page.keyboard.press('Enter');
    await expect(page.locator('.dibs-toast')).toContainText('Added to Launch');
    // Each add's own toast, not the one before it.
    await expect(page.locator('.dibs-toast')).toHaveCount(0, { timeout: 10_000 });
  }
  // `@boa` and ⇥: the Boards chip; ↵ opens the board.
  await page.getByLabel('Search everything').fill('');
  await page.keyboard.type('@boa');
  await page.keyboard.press('Tab');
  await expect(chip(page)).toHaveText('Boards');
  await expect(page.getByRole('option', { name: /Launch/ }).first()).toBeVisible();
  await page.keyboard.press('Enter');
  await expect(chip(page)).toContainText('Launch');
  await shot(page, '20-board');
});

test('snippets, with ;', async ({ page }) => {
  await open(page);
  // `;` typed first makes the Snippets chip, listing the snippets by name.
  await page.keyboard.press(';');
  await expect(page.locator('.dibs-hub-scopechip[data-scope=snippets]')).toBeVisible();
  await expect(page.locator('[data-type=snippet]').first()).toBeVisible();
  await shot(page, '21-snippets');
});
