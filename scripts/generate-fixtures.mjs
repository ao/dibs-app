#!/usr/bin/env node
// Generates realistic clip fixtures so UI work needs no Rust build and no
// clipboard — the whole point of the dev harness (see src/ipc/mock.ts).
//
// Deterministic (seeded PRNG) so regenerating does not churn the diff.
//
// Real clipboard content is hostile: multi-line text, huge pastes, near-dupes
// that differ only in whitespace, RTL scripts, emoji, CJK, and single tokens
// hundreds of characters long with nowhere to break. A fixture set that only
// contains tidy one-line ASCII strings cannot catch the layout bugs those
// cause, so a fixed slice of this file's output is hostile on purpose.
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..');
const CLIP_KIND_PATH = join(ROOT, 'packages/api/src/generated/ClipKind.ts');
const OUT_PATH = join(ROOT, 'src/fixtures/clips.json');
const APPS_PATH = join(ROOT, 'src/fixtures/apps.json');
const CONVERSATIONS_PATH = join(ROOT, 'src/fixtures/conversations.json');
const LATCHES_PATH = join(ROOT, 'src/fixtures/latches.json');
const TOTAL = 999;

// The one clock in this file. Every timestamp below is derived from it, because a
// fixture that called `Date.now()` would rewrite itself on every run and turn
// "regenerate the fixtures" into a diff nobody can review.
const NOW = Date.parse('2026-09-14T12:00:00Z');
const hoursBefore = (h) => new Date(NOW - h * 3_600_000).toISOString();

// --- Deterministic PRNG (mulberry32) --------------------------------------
// Small, seeded, good enough for fixtures. Same seed in ⇒ same file out, so
// running this script never produces a spurious diff.
function mulberry32(a) {
  return function rand() {
    a |= 0;
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
const rand = mulberry32(42);
const pick = (arr) => arr[Math.floor(rand() * arr.length)];
const int = (min, max) => min + Math.floor(rand() * (max - min + 1));

// --- ClipKind, read from the generated contract, not hardcoded ------------
// Task 2 generates packages/api/src/generated/ClipKind.ts from the Rust enum.
// Reading the variant list out of it (instead of hand-copying the union
// here) is what guarantees these fixtures cannot drift from the Rust source
// of truth: add a variant on the Rust side and this script fails loudly
// until a generator for it exists, rather than silently shipping fixtures
// that leave a renderer branch untested.
function readClipKinds() {
  let source;
  try {
    source = readFileSync(CLIP_KIND_PATH, 'utf8');
  } catch {
    throw new Error(
      `generate-fixtures: could not read ${CLIP_KIND_PATH}. ` +
        `Run 'cargo test contracts' in src-tauri/ to generate the TypeScript contracts first.`,
    );
  }
  const match = source.match(/export type ClipKind = (.+);/);
  if (!match) {
    throw new Error(`generate-fixtures: could not parse a ClipKind union out of ${CLIP_KIND_PATH}.`);
  }
  return match[1].split('|').map((s) => s.trim().replace(/^"|"$/g, ''));
}

const KINDS = readClipKinds();

const APPS = [
  ['com.apple.Safari', 'Safari'],
  ['com.microsoft.VSCode', 'Code'],
  ['com.apple.Terminal', 'Terminal'],
  ['com.tinyspeck.slackmacgap', 'Slack'],
  ['com.figma.Desktop', 'Figma'],
  ['md.obsidian', 'Obsidian'],
];

// One generator per ClipKind. Asserted below to cover every variant Rust
// declares — never just the ones this file happened to remember.
const GENERATORS = {
  url: () =>
    pick([
      'https://github.com/tauri-apps/tauri/issues/9382',
      'https://docs.rs/rusqlite/latest/rusqlite/struct.Connection.html',
      'https://news.ycombinator.com/item?id=41203401',
      'https://example.com/checkout?utm_source=newsletter&utm_campaign=q3&ref=twitter',
    ]),
  json: () =>
    JSON.stringify({ userId: int(1, 9999), email: 'a@b.co', roles: ['admin'], active: true }, null, 2),
  code: () =>
    pick([
      'const total = items.reduce((acc, i) => acc + i.price * i.qty, 0);',
      'impl Clipboard for MacClipboard {\n    fn change_count(&self) -> u64 {',
      'SELECT c.id, c.preview_text FROM clips c\n  JOIN clips_fts f ON c.rowid = f.rowid\n WHERE clips_fts MATCH ?1',
      'export async function retry<T>(fn: () => Promise<T>, n = 3): Promise<T> {',
    ]),
  color: () => pick(['#1E40AF', '#f43f5e', 'rgb(34 197 94)', 'hsl(258 90% 66%)']),
  email: () => pick(['ops-oncall@example.com', 'no-reply@notifications.example.org']),
  'git-sha': () => createHash('sha1').update(String(rand())).digest('hex'),
  base64: () => Buffer.from('the quick brown fox ' + int(1, 999)).toString('base64'),
  number: () => String(int(1000, 99999999)),
  file: () =>
    pick(['/Users/you/Downloads/invoice-2026-Q3.pdf', '/Users/you/src/dibs/src-tauri/Cargo.toml']),
  image: () => 'Screenshot 2026-09-14 at 11.04.22.png',
  rtf: () => 'Quarterly summary (bold, 14pt) — revenue up 12% QoQ',
  html: () => '<p>Shipping to <strong>Berlin</strong> on Tuesday</p>',
  text: () =>
    pick([
      'Remember to rotate the staging credentials before Friday.',
      'Flat 4, 1 Fictional Lane, Nowhere ZZ1 1ZZ',
      'The migration takes about 40 minutes on a warm cache, longer if the FTS index has to be rebuilt from scratch, which happens whenever the tokenizer changes.',
    ]),
};

for (const kind of KINDS) {
  if (typeof GENERATORS[kind] !== 'function') {
    throw new Error(
      `generate-fixtures: ClipKind '${kind}' has no fixture generator. ` +
        `Add one to GENERATORS in scripts/generate-fixtures.mjs — the Rust enum just grew a variant this file doesn't know about.`,
    );
  }
}

// --- Hostile content --------------------------------------------------------
// Deliberately awkward clips, inserted at fixed positions (see the build loop
// below) so they are always present, not left to chance in the random tail.
const LONG_TEXT_TARGET_LEN = 8192;
function buildLongText() {
  const paragraph =
    'The migration takes about 40 minutes on a warm cache, and considerably ' +
    'longer if the FTS index has to be rebuilt from scratch, which happens ' +
    'whenever the tokenizer changes or a column is added to the schema. ';
  let text = '';
  while (text.length < LONG_TEXT_TARGET_LEN) text += paragraph;
  return text.slice(0, LONG_TEXT_TARGET_LEN);
}

const HOSTILE = [
  {
    kind: 'text',
    previewText:
      'Postmortem — clipboard poller stalled\n' +
      'Root cause: a race between the change-count poller and the FTS writer.\n\n' +
      '\tMitigation shipped in v0.3.2.\n' +
      'Follow-up: still need a regression test for the race itself.',
  },
  // 8000+ chars, unsliced — proves the list truncates for display while
  // Detail (spec: "nothing here is truncated") gets the whole thing.
  { kind: 'text', previewText: buildLongText() },
  // Three clips whose *visible* text is identical and whose bytes are not —
  // trailing newline, doubled interior space, and padding whitespace. Exists
  // to catch code that dedupes/renders by trimmed text and silently drops
  // two of the three.
  { kind: 'text', previewText: 'Deploy window: Tuesdays 14:00–16:00 UTC.' },
  { kind: 'text', previewText: 'Deploy window: Tuesdays 14:00–16:00 UTC.\n' },
  { kind: 'text', previewText: '  Deploy  window: Tuesdays 14:00–16:00 UTC.  ' },
  // RTL — bidi rendering has its own class of layout bug.
  {
    kind: 'text',
    previewText: 'مرحباً، هذا اختبار للنص العربي من اليمين إلى اليسار في التطبيق.',
  },
  // Emoji, including a ZWJ sequence, to stress grapheme-cluster handling.
  { kind: 'text', previewText: '🎉🚀✨ Shipped v1.0! 🔥💯 Great work everyone 🙌🧑‍💻🐦‍⬛ #ship' },
  // A single unbroken 300+ char token — nothing for line-wrapping to grab
  // onto, the classic overflow bug.
  {
    kind: 'url',
    previewText:
      'https://example.com/api/v2/objects?token=' +
      Array.from({ length: 300 }, () => 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789'[int(0, 61)]).join(''),
  },
  // CJK — Han, Hiragana/Katakana, and Hangul in one clip.
  {
    kind: 'text',
    previewText:
      '这是中文测试文本用于验证换行与字体渲染。これは日本語のテストテキストです。이것은 한국어 테스트 텍스트입니다。',
  },
];

// --- Build the fixture set --------------------------------------------------
const clips = [];
const now = Date.parse('2026-09-14T12:00:00Z');

for (let i = 0; i < TOTAL; i++) {
  let kind;
  let text;

  if (i < KINDS.length) {
    // Guarantee one clip of every ClipKind first, so a renderer branch can
    // never go untested for lack of data.
    kind = KINDS[i];
    text = GENERATORS[kind]();
  } else if (i < KINDS.length + HOSTILE.length) {
    const hostile = HOSTILE[i - KINDS.length];
    kind = hostile.kind;
    text = hostile.previewText;
  } else {
    kind = pick(KINDS);
    text = GENERATORS[kind]();
  }

  const [bundleId, appName] = pick(APPS);
  const ageMs = int(0, 1000 * 60 * 60 * 24 * 30);
  const first = new Date(now - ageMs).toISOString();
  const copies = rand() < 0.15 ? int(2, 40) : 1;

  clips.push({
    id: `0192f8c1-0000-7000-8000-${String(i).padStart(12, '0')}`,
    kind,
    hash: createHash('sha256').update(text + i).digest('hex'),
    // Deliberately NOT sliced: the real backend truncates previewText before
    // it ever reaches the wire, but these fixtures need at least one
    // untruncated 8000+ char clip to prove the list truncates for display
    // while Detail does not (spec: Detail renders full content).
    previewText: text,
    flavors: [{ uti: 'public.utf8-plain-text', byteSize: Buffer.byteLength(text), inline: true }],
    source: { bundleId, appName },
    firstCopiedAt: first,
    lastCopiedAt: new Date(now - Math.floor(ageMs * rand())).toISOString(),
    copyCount: copies,
    pinned: i < 6,
    pinAlias: i < 6 ? 'abcdef'[i] : null,
    meta: kind === 'image' ? { width: 1512, height: 982 } : {},
  });
}

// Pinned first, then by first-copied descending — the shipped default sort
// (spec §7.4: sort by first-copied).
clips.sort(
  (a, b) => Number(b.pinned) - Number(a.pinned) || Date.parse(b.firstCopiedAt) - Date.parse(a.firstCopiedAt),
);

mkdirSync(dirname(OUT_PATH), { recursive: true });
writeFileSync(OUT_PATH, JSON.stringify(clips, null, 2) + '\n');

const kindsCovered = new Set(clips.map((c) => c.kind)).size;
const longest = Math.max(...clips.map((c) => c.previewText.length));
console.log(
  `wrote ${OUT_PATH.replace(ROOT + '/', '')} — ${clips.length} clips, ${kindsCovered}/${KINDS.length} kinds, ` +
    `${HOSTILE.length} hostile-content fixtures, longest previewText ${longest} chars`,
);

// ═══ Applications, conversations and latches ════════════════════════════════
//
// The other three things `src/ipc/mock.ts` has to answer for, and the reason they
// are here rather than hand-written in the mock: a literal in a double is a second
// source of truth with nothing checking it, and these three feed the Launcher
// scope, the conversation rows and the learned ordering — the slices of the product
// that could not be exercised in `npm run dev:web` at all (decision D4).
//
// **The ⌘K verb catalogue is deliberately not here.** It is generated from the real
// registry by `cargo test export_action_catalog_fixture`, because Rust is the source
// of truth for what verbs exist and a hand-copied roster in JavaScript would drift
// the first time one was renamed. Applications *cannot* come from Rust the same way:
// they are whatever is installed on the machine, so a fixture is the only stable
// answer and this is where it belongs.

/**
 * Installed applications, as `list_apps` and a filtered `list_actions` return them.
 *
 * Small on purpose — fourteen, not six hundred — because the interesting properties
 * are collisions rather than volume:
 *
 * - `Calendar`, `Calculator` and `Cap` all match `cal`, which is the exact query in
 *   Sol #315 / Cerebro #313: a learned preference for *Cap* must not outrank an
 *   exact prefix match on *Calendar*. `latches.json` below latches it deliberately
 *   so that bug is reproducible in a browser tab instead of only in a bug report.
 * - `Slack` carries an alias, so `appsOnly`'s alias column has something to draw.
 * - `Safari` and `Sublime Text` share a prefix, so `s` is a ranking question.
 *
 * `kind` is `'global'`, not `'app'`, and that is Rust's choice rather than a
 * simplification here (`actions/apps.rs`'s `LaunchApp::kind` explains why): an
 * application is reachable with nothing selected, so `ActionContext::supports` must
 * always admit it. `source: 'discovered'` is the field `launcherIpc::appsOnly`
 * filters on, and the only thing that tells an application row from a verb.
 */
const APP_SEEDS = [
  // [title, alias, frecency score]. The score is `ranking::frecency::factor`'s
  // output for a plausible history; it rides along for a debug view and the *order*
  // of the file is the answer, exactly as `RankedAction`'s own docs say.
  ['Safari', null, 1.84],
  ['Visual Studio Code', 'Code', 1.71],
  ['Slack', 'Slack Beta', 1.52],
  ['Terminal', null, 1.4],
  ['Figma', null, 1.22],
  ['Obsidian', null, 1.18],
  ['Calendar', null, 1.12],
  ['Mail', null, 1.09],
  ['Notes', null, 1.05],
  ['Sublime Text', null, 1.0],
  ['Calculator', null, 1.0],
  ['Cap', null, 1.0],
  ['System Settings', null, 1.0],
  ['Finder', null, 1.0],
];

const apps = APP_SEEDS.map(([title, alias, score]) => ({
  // `app.<slug>` — the id shape `actions::apps` mints and the one `run_action`
  // resolves against its own catalogue. Never a path: the webview may not name a
  // directory for `app.trash` to move (`ipc::commands::action_context`).
  id: `app.${title.toLowerCase().replace(/[^a-z0-9]+/g, '-')}`,
  title,
  keywords: alias === null ? [] : [alias],
  icon: 'app',
  kind: 'global',
  needs: ['shell'],
  destructive: false,
  source: 'discovered',
  tier: 'matched',
  score,
  reason: title,
  appliesToKinds: [],
})).sort((a, b) => b.score - a.score || a.title.localeCompare(b.title));

writeFileSync(APPS_PATH, JSON.stringify(apps, null, 2) + '\n');
console.log(`wrote ${APPS_PATH.replace(ROOT + '/', '')} — ${apps.length} applications`);

/**
 * The Ask archive, plus the keyword prompts.
 *
 * Shaped as `store::conversations` returns them: whole threads with their messages,
 * previews derived on the way out. A store of summaries could not answer
 * `get_conversation`, and resuming a thread is the half of the archive worth looking
 * at in a browser.
 *
 * `messages` carries `conversationId` and `usage` because `StoredMessage` does. The
 * webview reads neither today, and that is precisely why they are here: a fixture
 * trimmed to what the current UI happens to use is a fixture that hides the next
 * field a surface starts reading.
 */
const CONVERSATION_SEEDS = [
  ['Why is my NSPanel stealing focus?', 'anthropic', 'claude-opus-5'],
  ['Rewrite this changelog entry', 'openai', 'gpt-5'],
  ['Explain SQLite WAL mode', 'compatible', 'llama3.3:70b'],
  ['Translate the release note to French', 'anthropic', 'claude-haiku-4-5-20251001'],
  ['jq to flatten nested arrays', 'compatible', 'qwen2.5-coder:32b'],
  ['What does kAXSelectedTextAttribute return for a web view?', 'anthropic', 'claude-sonnet-5'],
];

const conversations = CONVERSATION_SEEDS.map(([title, provider, model], i) => {
  const id = `conv-${String(i + 1).padStart(4, '0')}`;
  const at = hoursBefore(i + 1);
  return {
    id,
    title,
    provider,
    model,
    createdAt: at,
    updatedAt: at,
    messages: [
      {
        id: `${id}-msg-1`,
        conversationId: id,
        role: 'user',
        content: title,
        createdAt: at,
        usage: null,
      },
      {
        id: `${id}-msg-2`,
        conversationId: id,
        role: 'assistant',
        content:
          `An archived answer to **${title}**\n\n` +
          'Resuming a thread replays it from `get_conversation`, so this text is what the ' +
          'composer opens with.',
        createdAt: at,
        usage: { inputTokens: 128, outputTokens: 96 },
      },
    ],
  };
});

/** Keyword-invoked prompts — `store::conversations::SavedPrompt`. */
const savedPrompts = [
  {
    id: 'prompt-tr',
    keyword: 'tr',
    title: 'Translate to French',
    template: 'Translate the following into French. Reply with the translation only.\n\n{{query}}',
    provider: null,
    model: null,
  },
  {
    id: 'prompt-ex',
    keyword: 'ex',
    title: 'Explain this selection',
    template: 'Explain this concisely, for a working engineer:\n\n{{selection}}',
    provider: null,
    model: null,
  },
  {
    id: 'prompt-sql',
    keyword: 'sql',
    title: 'Write SQL',
    // Pinned to a provider, so the picker's "this prompt overrides your default"
    // path has something to show. `SavedPrompt::provider` is `Option` for exactly
    // this reason.
    template: 'Write a single SQL query for: {{query}}\n\nReturn only the query in a code block.',
    provider: 'compatible',
    model: 'qwen2.5-coder:32b',
  },
];

writeFileSync(
  CONVERSATIONS_PATH,
  JSON.stringify({ conversations, savedPrompts }, null, 2) + '\n',
);
console.log(
  `wrote ${CONVERSATIONS_PATH.replace(ROOT + '/', '')} — ${conversations.length} conversations, ` +
    `${savedPrompts.length} saved prompts`,
);

/**
 * Learned query preferences, as rows of `query_latches`.
 *
 * Raw records rather than answers: `mock.ts` applies the containment rule and the
 * decay to them, so `record_query_choice` in a browser tab actually changes what the
 * next `list_query_latches` says. A fixture of pre-computed `LatchedTarget`s could
 * not do that, and learned ordering is one of the four things decision D4 exists to
 * make testable.
 *
 * `ca` and `c` both latch *Cap*, which is the row `apps.json` puts **last** of the
 * three that match `ca` — so typing `ca` in the harness shows learned ordering doing
 * something, and typing `cap` shows the containment rule doing something (a query
 * inherits from every prefix of itself). Two rows for one target also exercise
 * `Scored::beats`: the more specific key wins, so `ca` is reported as what `ca`
 * learned rather than what `c` did.
 */
const latches = [
  { query: 'ca', kind: 'app', targetId: 'app.cap', choiceCount: 4, chosenAt: hoursBefore(3) },
  { query: 'c', kind: 'app', targetId: 'app.cap', choiceCount: 2, chosenAt: hoursBefore(30) },
  { query: 's', kind: 'app', targetId: 'app.slack', choiceCount: 7, chosenAt: hoursBefore(2) },
  { query: 'sub', kind: 'app', targetId: 'app.sublime-text', choiceCount: 3, chosenAt: hoursBefore(26) },
  // A clip, so the kinds are not all applications: the ranker compares across kinds
  // and a fixture of one kind could not exercise that. The id is `HOSTILE[2]`'s —
  // "Deploy window: Tuesdays 14:00–16:00 UTC." — reached deterministically because
  // every clip id is derived from its index, so this latches something `dep`
  // actually finds rather than a row the query never returns.
  {
    query: 'dep',
    kind: 'clip',
    targetId: `0192f8c1-0000-7000-8000-${String(KINDS.length + 2).padStart(12, '0')}`,
    choiceCount: 2,
    chosenAt: hoursBefore(8),
  },
  // A verb, and the oldest row: used a lot, eighty days ago. `weight`'s decay is the
  // only thing that stops it outranking the recent picks above, so a fixture with no
  // old row could not show the decay doing anything.
  //
  // Eighty and not a hundred and twenty, because `latch::MAX_AGE_DAYS` is 90 and
  // `prune` deletes anything older: a fixture row the real store cannot hold would be
  // this double accepting what production refuses (AGENTS.md §1.5).
  {
    query: 'json',
    kind: 'action',
    targetId: 'json.pretty',
    choiceCount: 40,
    chosenAt: hoursBefore(24 * 80),
  },
];

writeFileSync(LATCHES_PATH, JSON.stringify(latches, null, 2) + '\n');
console.log(`wrote ${LATCHES_PATH.replace(ROOT + '/', '')} — ${latches.length} learned preferences`);
