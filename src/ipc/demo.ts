/**
 * The web harness's demo mode — `?demo=1` — for the website's screenshots and nothing else.
 *
 * The fixtures are test data first: their rows exist to make claims checkable, and some of the
 * text says so ("An archived answer to …"). That is right for a test and wrong in a picture of
 * the product. Demo mode changes only what a screenshot shows and no test reads: the Launcher's
 * icons (the fixtures' are a 16×16 checkerboard), the build line in the footer, the version About
 * and the updater name, the text of two notes, and the text of the archived Ask conversations. Every row, id, count and behaviour stays the fixtures', so a
 * demo screenshot is still the real UI over the real harness.
 *
 * Read once, at module load, from the page URL. Under vitest (jsdom) there is no `?demo`, so it is
 * off in every test.
 */
import { version } from '../../package.json';

export const DEMO: boolean =
  typeof location !== 'undefined' && new URLSearchParams(location.search).has('demo');

/** Twelve hues that read well on white and on near-black. */
const HUES = [214, 199, 262, 330, 12, 28, 45, 142, 168, 186, 238, 290];

/**
 * A plain application tile: a rounded square in a colour derived from the id, with the name's
 * initial. Deliberately not a likeness of any real application's icon.
 */
export function demoAppIcon(id: string, title: string): string {
  let hash = 0;
  for (const ch of id) hash = (hash * 31 + ch.charCodeAt(0)) >>> 0;
  const hue = HUES[hash % HUES.length];
  const letter = (title.trim()[0] ?? '?').toUpperCase();
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">` +
    `<defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1">` +
    `<stop offset="0" stop-color="hsl(${hue} 80% 60%)"/><stop offset="1" stop-color="hsl(${hue} 75% 42%)"/>` +
    `</linearGradient></defs>` +
    `<rect width="64" height="64" rx="14" fill="url(#g)"/>` +
    `<text x="32" y="43" text-anchor="middle" font-family="-apple-system, Helvetica, sans-serif" ` +
    `font-size="30" font-weight="700" fill="#fff">${letter}</text></svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

/**
 * The release, in demo mode, wherever the app names its version: About's "Version …" line and the
 * updater's "Dibs … is up to date". Outside demo mode the harness answers `0.1.0-dev` there on
 * purpose, so that a picture of it cannot pass for the app; a website screenshot is the one picture
 * that has to name the release, and the footer already did while About still said `0.1.0-dev`.
 */
export const DEMO_VERSION: string = version;

/**
 * What the footer and About show for the build, in demo mode — the version being shipped, read
 * from `package.json` so a screenshot never shows an old one (they all said 0.1.2 until 0.1.7).
 *
 * A screenshot taken before a version bump still says the old one, which is how the website came
 * to show 0.1.7 under the 0.1.9 release notes: the label was right and the pictures were stale.
 * Re-run `npm run screenshots` after every bump.
 */
export const DEMO_BUILD_LABEL = `Dibs ${DEMO_VERSION}`;

/**
 * The notes' text, by id, where the fixture's is written for a test rather than for a person.
 *
 * `src/fixtures/notes.json` exists to rank: "Pinned scratch" holds the single word `deploy` and
 * "Shopping" ends "and a note to deploy nothing", so that a search for "deploy" has an answer to
 * order. In a picture of Dibs they read as placeholders. Ids, pins, dates and order stay the
 * fixture's; the two notes that already read as notes are left alone.
 */
export const DEMO_NOTES: Readonly<Record<string, { readonly title: string; readonly body: string }>> = {
  // Short, because it is the pinned one and so is also a row in All, where a title and body that
  // do not fit are both cut ("Releas… Bump the version, run the…").
  'NOTE-RANK-SCRATCH': { title: 'Release', body: 'gates, tag, notes, ship' },
  'NOTE-RANK-SHOPPING': {
    title: 'Shopping',
    body: 'Milk, bread, coffee beans, and batteries for the keyboard.',
  },
};

/** Answers for the archived Ask conversations, by title. */
export const DEMO_ANSWERS: Readonly<Record<string, string>> = {
  'Why is my NSPanel stealing focus?':
    'An `NSPanel` becomes key when it is shown unless it is told not to. For a panel that should ' +
    'take keystrokes without activating your app, make it a **non-activating panel** and let it ' +
    'become key only when it needs to:\n\n' +
    '```swift\nlet panel = NSPanel(\n    contentRect: frame,\n    styleMask: [.nonactivatingPanel, .titled, .fullSizeContentView],\n' +
    '    backing: .buffered,\n    defer: false\n)\npanel.becomesKeyOnlyIfNeeded = true\npanel.hidesOnDeactivate = false\n```\n\n' +
    'Then show it with `orderFrontRegardless()` rather than `makeKeyAndOrderFront(_:)`, which ' +
    'activates the app and takes focus from whatever the user was typing in.',
  'Rewrite this changelog entry':
    '**Fixed:** pressing → on a clip while a search was still loading no longer closes the ' +
    'actions a moment later. The panel now stays on the clip you chose.',
  'Explain SQLite WAL mode':
    'In WAL (write-ahead log) mode, SQLite appends changes to a separate `-wal` file instead of ' +
    'rewriting the database in place. Readers keep reading the last committed state while a writer ' +
    'appends, so reads and a write no longer block each other. A checkpoint later copies the log ' +
    'back into the main file.',
  'Translate the release note to French':
    '**Corrigé :** appuyer sur → sur un élément pendant qu’une recherche se charge ne ferme plus ' +
    'les actions un instant plus tard. Le panneau reste sur l’élément choisi.',
  'jq to flatten nested arrays':
    '```sh\njq \'[.. | numbers]\'        # every number, at any depth\njq \'flatten\'               # one level of nesting, fully\n```',
};
