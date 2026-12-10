/**
 * `~` and `/` for the browser harness (`npm run dev:web`): a small file system in memory, shaped
 * like the owner's — Desktop, Documents, Downloads, a project in `~/src`, a OneDrive folder with
 * a file whose bytes are in the cloud, iCloud Drive, a volume, a vault — so the field's places,
 * fuzzy paths, file keys and file verbs can all be exercised in a tab.
 *
 * Mirrors `src-tauri/src/files/` in what the panel can see, and refuses what Rust refuses:
 *
 * - **A path is checked as `FileNoun::from_wire` checks it** ([`mockFileNoun`]): absolute, no
 *   `..`, there, never one of Dibs's own files.
 * - **Places** for `~` alone in Rust's order; **`~onedrive`** finds a place by its name.
 * - **Matching** by prefix, then the start of a word, then anywhere, then letters in order; a
 *   path whose folders are not there read as fuzzy segments, and never a guess into a cloud folder.
 * - **Nothing overwritten**: a move or copy into a folder with that name takes the next free one;
 *   a rename onto a taken name is refused, and inside the vault refused outright.
 * - **A placeholder is not read** without `download`; a key or an `.env` is never read at all.
 *
 * What it does not do is pretend to be macOS: Quick Look, a terminal and "Open with" are recorded
 * and answered, not shown — `mockFileOps()` is what a test reads.
 */
import type { FileHit } from '@dibs/api';
import { DEMO } from './demo';
import { FILE_LINK } from '../surfaces/ask/links';

/** The harness's home. */
export const MOCK_HOME = '/Users/me';
const OWN = `${MOCK_HOME}/Library/Application Support/com.ataiva.dibs`;
const VAULT = `${MOCK_HOME}/Notes`;
const CLOUD = `${MOCK_HOME}/Library/CloudStorage`;
const ICLOUD = `${MOCK_HOME}/Library/Mobile Documents/com~apple~CloudDocs`;
/**
 * The OneDrive folder, as File Provider names it: a work account at a made-up company
 * (`contoso.com`) in every test, whose corpora are written for it; a personal account under
 * `?demo=1` (src/ipc/demo.ts), the one a website screenshot of Places shows. `files::cloud` shows
 * `OneDrive-Personal` as *OneDrive (Personal)*, as it shows this one as *OneDrive (contoso.com)*.
 */
const ONEDRIVE = DEMO ? 'OneDrive-Personal' : 'OneDrive-contoso.com';

interface Entry {
  readonly dir: boolean;
  /** A file's text, when it has one. */
  readonly text?: string;
  /** Its bytes are in the cloud. */
  readonly dataless?: boolean;
}

function seed(): Map<string, Entry> {
  const fs = new Map<string, Entry>();
  const dir = (path: string) => fs.set(path, { dir: true });
  const file = (path: string, text = '', dataless = false) => fs.set(path, { dir: false, text, dataless });
  for (const d of [
    '/',
    '/Users',
    MOCK_HOME,
    `${MOCK_HOME}/Desktop`,
    `${MOCK_HOME}/Documents`,
    `${MOCK_HOME}/Documents/Clients`,
    `${MOCK_HOME}/Downloads`,
    `${MOCK_HOME}/src`,
    `${MOCK_HOME}/src/dibs`,
    `${MOCK_HOME}/src/dibs/docs`,
    `${MOCK_HOME}/src/mail`,
    `${MOCK_HOME}/.ssh`,
    `${MOCK_HOME}/Library`,
    `${MOCK_HOME}/Library/Application Support`,
    OWN,
    CLOUD,
    `${CLOUD}/${ONEDRIVE}`,
    `${CLOUD}/${ONEDRIVE}/Customers`,
    `${MOCK_HOME}/Library/Mobile Documents`,
    ICLOUD,
    VAULT,
    '/Volumes',
    '/Volumes/Backup',
    '/Applications',
    '/Applications/Safari.app',
  ]) {
    dir(d);
  }
  file(`${MOCK_HOME}/Desktop/Screenshot 2026-10-28.png`);
  file(`${MOCK_HOME}/Documents/Q3 report.pdf`, 'Quarterly revenue rose eight percent.');
  file(`${MOCK_HOME}/Documents/Clients/brief.md`, '# Brief\n\nShip in March.\n\npassword: hunter2hunter2\n\nBudget is fine.');
  file(`${MOCK_HOME}/Downloads/invoice.pdf`, 'Invoice 1042: 1,200 EUR.');
  file(`${MOCK_HOME}/Downloads/Installer.dmg`);
  file(`${MOCK_HOME}/src/dibs/README.md`, '# Dibs\n\nOne field for everything you copied.');
  file(`${MOCK_HOME}/src/dibs/Cargo.toml`, '[package]\nname = "dibs"');
  file(`${MOCK_HOME}/src/dibs/.env`, 'API_KEY=abc123');
  file(`${MOCK_HOME}/src/mail/notes.txt`, 'mail notes');
  file(`${MOCK_HOME}/.ssh/id_ed25519`, '-----BEGIN OPENSSH PRIVATE KEY-----');
  file(`${OWN}/dibs.db`, 'history');
  file(`${CLOUD}/${ONEDRIVE}/Customers/Q3 forecast.xlsx`, 'forecast', true);
  file(`${CLOUD}/${ONEDRIVE}/Customers/Kickoff notes.txt`, 'Kickoff: agree scope.');
  file(`${ICLOUD}/Shopping.txt`, 'eggs, tomatoes');
  file(`${VAULT}/Plan.md`, '# Plan');
  return fs;
}

let fs = seed();
let visits: string[] = [];
let pinned: string[] = [];

/** What the harness was asked to do that a tab cannot: Quick Look, a terminal, a paste, an app. */
export interface MockFileOp {
  readonly op: string;
  readonly path: string;
  readonly detail?: string;
}
let ops: MockFileOp[] = [];

/** Every file op the harness answered, oldest first. */
export function mockFileOps(): readonly MockFileOp[] {
  return ops;
}

/** For tests: the seeded file system again. */
export function __resetMockFiles(): void {
  fs = seed();
  visits = [];
  pinned = [];
  ops = [];
}

// ─── Paths ──────────────────────────────────────────────────────────────────

function parent(path: string): string {
  if (path === '/') return '/';
  const at = path.lastIndexOf('/');
  return at <= 0 ? '/' : path.slice(0, at);
}

function baseName(path: string): string {
  return path === '/' ? '/' : path.slice(path.lastIndexOf('/') + 1);
}

function join(dir: string, name: string): string {
  return dir === '/' ? `/${name}` : `${dir}/${name}`;
}

/** `path` read as `cd` reads it: `.` dropped, each `..` taking the name before it — `files::lexical`. */
function lexical(path: string): string {
  const out: string[] = [];
  for (const part of path.split('/')) {
    if (part === '' || part === '.') continue;
    if (part === '..') out.pop();
    else out.push(part);
  }
  return `/${out.join('/')}`;
}

/** The path a field's text names — `files::field_path`: `~` is home, `.` and `..` are `cd`'s. */
export function mockFieldPath(text: string): string {
  if (text === '~') return MOCK_HOME;
  if (text.startsWith('~/')) return lexical(`${MOCK_HOME}/${text.slice(2)}`);
  return text.startsWith('/') ? lexical(text) : text;
}

function children(dir: string): string[] {
  const prefix = dir === '/' ? '/' : `${dir}/`;
  return [...fs.keys()].filter((p) => p !== dir && p.startsWith(prefix) && !p.slice(prefix.length).includes('/'));
}

function tilde(path: string): string {
  if (path === MOCK_HOME) return '~';
  return path.startsWith(`${MOCK_HOME}/`) ? `~${path.slice(MOCK_HOME.length)}` : path;
}

function cloudOf(path: string): string | null {
  if (path.startsWith(`${CLOUD}/`)) {
    const root = path.slice(CLOUD.length + 1).split('/')[0] ?? '';
    const [provider, ...account] = root.split('-');
    const names: Record<string, string> = { OneDrive: 'OneDrive', GoogleDrive: 'Google Drive', Dropbox: 'Dropbox' };
    const name = names[provider ?? ''] ?? provider ?? root;
    return account.length > 0 ? `${name} (${account.join('-')})` : name;
  }
  return path.startsWith(`${MOCK_HOME}/Library/Mobile Documents`) ? 'iCloud Drive' : null;
}

function friendly(path: string): string {
  const cloud = cloudOf(path);
  if (cloud === null) return tilde(path);
  const root = path.startsWith(ICLOUD) ? ICLOUD : `${CLOUD}/${path.slice(CLOUD.length + 1).split('/')[0]}`;
  const rest = path.slice(root.length).split('/').filter(Boolean);
  return [cloud, ...rest].join(' › ');
}

const RUNNABLE = /\.(app|dmg|pkg|command|sh|webloc|scpt)$/iu;

function hit(path: string, source: string, place?: FileHit['place'], name?: string, label?: string): FileHit {
  const entry = fs.get(path);
  const isDir = entry?.dir ?? false;
  const field = isDir ? `${tilde(path).replace(/\/$/u, '')}/`.replace(/^\/\/$/u, '/') : tilde(path);
  const cloud = cloudOf(path);
  return {
    path,
    display: label ? `${friendly(path)} · ${label}` : friendly(path),
    name: name ?? baseName(path),
    isDir,
    reveals: RUNNABLE.test(path),
    source,
    ...(place ? { place } : {}),
    ...(cloud ? { cloud } : {}),
    ...(entry?.dataless ? { dataless: true } : {}),
    field,
  };
}

// ─── Matching, as `files::matcher` ──────────────────────────────────────────

type Tier = 0 | 1 | 2 | 3 | 4;

function tier(name: string, typed: string): Tier | null {
  const hay = name.toLowerCase();
  const needle = typed.toLowerCase();
  if (needle === '') return 1;
  if (hay === needle) return 0;
  if (hay.startsWith(needle)) return 1;
  const words = [...name.matchAll(/(?:^|[\s\-_.()[\]])(\w)|(?<=[a-z])([A-Z])/gu)].map((m) => m.index + (m[1] ? m[0].length - 1 : 0));
  if (words.some((at) => at > 0 && hay.startsWith(needle, at))) return 2;
  if (hay.includes(needle)) return 3;
  let i = 0;
  for (const c of hay) if (c === needle[i]) i += 1;
  return i === needle.length ? 4 : null;
}

function matching(dir: string, typed: string, dirsOnly: boolean): string[] {
  const hidden = typed.startsWith('.');
  return children(dir)
    .filter((p) => (hidden || !baseName(p).startsWith('.')) && (!dirsOnly || fs.get(p)?.dir))
    .map((p) => ({ p, t: tier(baseName(p), typed) }))
    .filter((m): m is { p: string; t: Tier } => m.t !== null)
    .sort((a, b) => a.t - b.t || Number(fs.get(b.p)?.dir) - Number(fs.get(a.p)?.dir) || a.p.localeCompare(b.p))
    .map((m) => m.p);
}

function completePath(dirPath: string, partial: string): string[] {
  if (fs.get(dirPath)?.dir) return matching(dirPath, partial, false);
  // Fuzzy segments from the deepest folder that exists; never a guess inside a cloud folder.
  const parts = dirPath.split('/').filter(Boolean);
  let base = '/';
  let at = 0;
  for (; at < parts.length; at += 1) {
    const next = join(base, parts[at] ?? '');
    if (!fs.get(next)?.dir) break;
    base = next;
  }
  let frontier = [base];
  for (const segment of parts.slice(at)) {
    const next: string[] = [];
    for (const folder of frontier) {
      if (cloudOf(folder) !== null && folder !== CLOUD) continue;
      next.push(...matching(folder, segment, true).slice(0, 3));
    }
    if (next.length === 0) return frontier.filter((f) => cloudOf(f) !== null);
    frontier = next.slice(0, 3);
  }
  return frontier.flatMap((folder) => (cloudOf(folder) !== null && folder !== dirPath ? [folder] : matching(folder, partial, false)));
}

// ─── Places, as `files::places` ─────────────────────────────────────────────

interface Place {
  readonly path: string;
  readonly name: string;
  readonly kind: NonNullable<FileHit['place']>;
}

function places(): Place[] {
  const out: Place[] = [];
  const add = (path: string, name: string, kind: Place['kind']) => {
    if (fs.get(path)?.dir && !out.some((p) => p.path === path)) out.push({ path, name, kind });
  };
  for (const path of pinned) add(path, baseName(path), 'pinned');
  add(MOCK_HOME, 'Home', 'home');
  for (const name of ['Desktop', 'Documents', 'Downloads']) add(`${MOCK_HOME}/${name}`, name, 'standard');
  add(`${CLOUD}/${ONEDRIVE}`, DEMO ? 'OneDrive (Personal)' : 'OneDrive (contoso.com)', 'cloud');
  add(ICLOUD, 'iCloud Drive', 'cloud');
  add(`${CLOUD}/${ONEDRIVE}/Customers`, 'Customers', 'favourite');
  const often = [...new Set(visits)].sort((a, b) => visits.filter((v) => v === b).length - visits.filter((v) => v === a).length);
  for (const path of often.slice(0, 8)) add(path, baseName(path), 'frequent');
  add('/Volumes/Backup', 'Backup', 'volume');
  add(VAULT, 'Notes (Obsidian)', 'vault');
  return out;
}

const LABELS: Record<Place['kind'], string> = {
  here: 'where you just were',
  pinned: 'pinned',
  home: 'home',
  standard: 'folder',
  cloud: 'cloud',
  favourite: 'Finder favourite',
  frequent: 'often',
  recent: 'recent in Finder',
  volume: 'volume',
  vault: 'Obsidian vault',
};

function placeHit(place: Place): FileHit {
  return hit(place.path, 'place', place.kind, place.name, LABELS[place.kind]);
}

/** `files_search`, as `Files::search` answers it. */
export function mockFilesSearch(query: string, spotlight: boolean): FileHit[] {
  const text = query.replace(/[\r\n]+$/u, '');
  let found: FileHit[] = [];
  let cap = 12;
  if (text === '~') {
    cap = 24;
    found = places().map(placeHit);
  } else if (text.startsWith('~/') || text.startsWith('/')) {
    // Read as `cd` reads it, as Rust's `lexical` does: `~/src/../Documents/` is `~/Documents/`.
    const folder = text.endsWith('/');
    const path = mockFieldPath(text);
    const dir = folder ? path : parent(path);
    const partial = folder ? '' : baseName(path);
    found = completePath(dir, partial).map((p) => hit(p, 'path'));
    // An empty folder is still somewhere: its own row, saying why there is nothing in it.
    if (found.length === 0 && partial === '' && fs.get(dir)?.dir) {
      const own = hit(dir, 'path');
      const hidden = [...fs.keys()].some((p) => parent(p) === dir);
      found = [{ ...own, display: `${own.display} · ${hidden ? 'nothing but hidden files' : 'empty'}` }];
    }
  } else if (text.startsWith('~')) {
    const name = text.slice(1);
    if (!/^\s/u.test(name) && name.trim() !== '') {
      found = places()
        .map((place) => ({ place, t: Math.min(tier(place.name, name.trim()) ?? 9, tier(baseName(place.path), name.trim()) ?? 9) }))
        .filter((m) => m.t < 9)
        .sort((a, b) => a.t - b.t)
        .map((m) => placeHit(m.place));
    }
    if (spotlight && name.trim().length >= 2) {
      const needle = name.trim().toLowerCase();
      found.push(...[...fs.keys()].filter((p) => p.startsWith(MOCK_HOME) && baseName(p).toLowerCase().includes(needle) && !p.startsWith(OWN)).slice(0, 12).map((p) => hit(p, 'spotlight')));
    }
  }
  const seen = new Set<string>();
  return found.filter((h) => !seen.has(h.path) && seen.add(h.path)).slice(0, cap);
}

// ─── The noun check, as `FileNoun::from_wire` ───────────────────────────────

export interface MockFileNoun {
  readonly path: string;
  readonly isDir: boolean;
}

/** A path from the page, checked as Rust checks it — or the refusal Rust gives. */
export function mockFileNoun(path: string): MockFileNoun {
  if (!path.startsWith('/')) throw new Error('That is not a full path to a file.');
  if (path.split('/').includes('..')) throw new Error('A path that climbs with `..` is not accepted.');
  const clean = path.length > 1 ? path.replace(/\/+$/u, '') : path;
  if (clean === OWN || clean.startsWith(`${OWN}/`)) throw new Error("That is one of Dibs's own files, and its verbs do not act on those.");
  const entry = fs.get(clean);
  if (!entry) throw new Error('That file is not there any more.');
  return { path: clean, isDir: entry.dir };
}

function isSecret(path: string): boolean {
  const name = baseName(path).toLowerCase();
  return path.startsWith(`${MOCK_HOME}/.ssh`) || path.startsWith(`${MOCK_HOME}/.aws`) || name === '.env' || name.startsWith('.env.') || /\.(pem|keychain|keychain-db|p12)$/u.test(name);
}

function holdsDibsData(path: string): boolean {
  return OWN === path || OWN.startsWith(`${path === '/' ? '' : path}/`);
}

/** `guard::holds_vault`: the vault, or a folder holding it. */
function holdsVault(path: string): boolean {
  return VAULT === path || VAULT.startsWith(`${path === '/' ? '' : path}/`);
}

/** `guard::in_vault`: the vault or something in it. */
function inVault(path: string): boolean {
  return path === VAULT || path.startsWith(`${VAULT}/`);
}

const HOLDS_VAULT = 'That folder is or holds your Obsidian vault, so this does not act on it.';
const VAULT_MOVE = 'That would move a note into or out of your Obsidian vault and break the links to it: move it in Obsidian, which updates them.';
const MOVE_IN_VAULT = 'Move notes inside the vault in Obsidian, so it can update the links.';
const NOTE_MOVE = 'That note is in your Obsidian vault: move it in Obsidian, which updates the links to it.';

/**
 * Whether the file verb `id` is for `noun` — `fileverbs::FileVerb::applies_by_id`. Extensions and
 * kinds only, as in Rust: no verb is offered that its run would refuse for being the wrong noun.
 */
export function mockFileVerbApplies(id: string, noun: MockFileNoun): boolean {
  const ext = noun.isDir ? '' : (baseName(noun.path).split('.').pop() ?? '').toLowerCase();
  switch (id) {
    case 'files.copyContents':
    case 'files.openWith':
    case 'files.sha256':
      return !noun.isDir;
    case 'files.summary':
    case 'files.pin':
      return noun.isDir;
    case 'files.ocr':
      return !noun.isDir && ['png', 'jpg', 'jpeg', 'heic', 'tiff', 'gif', 'webp'].includes(ext);
    case 'files.pdfText':
      return !noun.isDir && ext === 'pdf';
    case 'files.eject':
      return noun.isDir && parent(noun.path) === '/Volumes';
    default:
      return true;
  }
}

/** What `run_action` answers for a file verb in a tab — the same refusals Rust makes, then a toast. */
export function mockRunFileVerb(id: string, title: string, noun: MockFileNoun, download: boolean): unknown {
  if (!mockFileVerbApplies(id, noun)) throw new Error(`${title} does not apply to that.`);
  const entry = fs.get(noun.path);
  const reads = ['files.copyContents', 'files.sha256', 'files.pdfText', 'files.ocr', 'files.quickLook'];
  if (['files.zip', 'files.moveTo', 'files.copyTo', 'files.trash', 'files.duplicate', 'files.rename'].includes(id) && noun.isDir && holdsDibsData(noun.path)) {
    throw new Error("That folder holds Dibs's own data, so this does not act on it.");
  }
  // The vault and a folder holding it, as Dibs's own folders: never moved, renamed or trashed.
  if (['files.moveTo', 'files.trash', 'files.rename'].includes(id) && noun.isDir && holdsVault(noun.path)) throw new Error(HOLDS_VAULT);
  if (id === 'files.moveTo' && inVault(noun.path)) throw new Error(NOTE_MOVE);
  if (['files.copyContents', 'files.pdfText'].includes(id) && isSecret(noun.path)) {
    throw new Error('That holds keys or passwords, so Dibs does not read it out.');
  }
  if (reads.includes(id) && entry?.dataless && !download) return { type: 'reveal', view: `files:download:${id}` };
  switch (id) {
    case 'files.ask':
      return { type: 'reveal', view: 'files:ask' };
    case 'files.pasteAs':
      return { type: 'reveal', view: 'files:pasteAs' };
    case 'files.moveTo':
      return { type: 'reveal', view: 'files:moveTo' };
    case 'files.copyTo':
      return { type: 'reveal', view: 'files:copyTo' };
    case 'files.openWith':
      return { type: 'reveal', view: 'files:openWith' };
    case 'files.rename':
      if (noun.isDir && holdsDibsData(noun.path)) throw new Error("That folder holds Dibs's own data, so this does not act on it.");
      if (noun.path === VAULT || noun.path.startsWith(`${VAULT}/`)) {
        throw new Error('That note is in your Obsidian vault: rename it in Obsidian, which updates the links to it.');
      }
      return { type: 'reveal', view: 'files:rename' };
    case 'files.copyContents':
      return { type: 'newClip', text: entry?.text ?? '' };
    case 'files.copyPath':
      return { type: 'newClip', text: noun.path };
    case 'files.quickLook':
      ops.push({ op: 'quickLook', path: noun.path });
      return { type: 'none' };
    case 'files.trash':
      // Rust asks in an alert of macOS's own, which a tab cannot draw; the harness says so.
      ops.push({ op: 'trashAsked', path: noun.path, detail: cloudOf(noun.path) ?? undefined });
      return { type: 'toast', message: `${baseName(noun.path)} was left where it is: the Trash asks in a macOS alert, which the browser harness cannot show.`, variant: 'info' };
    default:
      ops.push({ op: id, path: noun.path });
      return { type: 'toast', message: `${title} runs in Rust — there is no Finder, Terminal or Quick Look in a browser tab.`, variant: 'info' };
  }
}

// ─── `files_op`, as `files::commands` ───────────────────────────────────────

function freeName(dir: string, name: string, isDir: boolean): string {
  const dot = isDir ? -1 : name.lastIndexOf('.');
  const [stem, ext] = dot > 0 ? [name.slice(0, dot), name.slice(dot)] : [name, ''];
  for (let n = 1; n < 1000; n += 1) {
    const candidate = join(dir, n === 1 ? `${stem}${ext}` : `${stem} ${n}${ext}`);
    if (!fs.has(candidate)) return candidate;
  }
  throw new Error('every name was taken');
}

function relocate(from: string, to: string, copy: boolean): void {
  for (const [path, entry] of [...fs.entries()]) {
    if (path === from || path.startsWith(`${from}/`)) {
      fs.set(to + path.slice(from.length), entry);
      if (!copy) fs.delete(path);
    }
  }
}

const done = (message: string | null = null, path: string | null = null, close = false) => ({ kind: 'done', message, path, close });

export function mockFilesOp(
  request: Record<string, unknown>,
  newClip?: (text: string) => unknown,
): unknown {
  const op = String(request.op ?? '');
  const path = typeof request.path === 'string' ? request.path : '';
  switch (op) {
    case 'visit': {
      const noun = mockFileNoun(path);
      if (noun.isDir) visits.push(noun.path);
      return done();
    }
    case 'quickLook': {
      const noun = mockFileNoun(path);
      if (fs.get(noun.path)?.dataless) throw new Error(`That file is in ${cloudOf(noun.path) ?? 'the cloud'} and not on this Mac — reading it downloads it.`);
      ops.push({ op: 'quickLook', path: noun.path });
      return done();
    }
    case 'quickLookClose':
      ops.push({ op: 'quickLookClose', path: '' });
      return done();
    case 'terminal':
      ops.push({ op: 'terminal', path: mockFileNoun(path).path });
      return done(null, null, true);
    case 'pasteForms': {
      const noun = mockFileNoun(path);
      const name = baseName(noun.path);
      const forms = [
        ['path', 'Path', noun.path],
        ['tilde', 'Path from ~', tilde(noun.path)],
        ['quoted', 'Quoted path, for a shell', `'${noun.path.replace(/'/gu, "'\\''")}'`],
        ['file', 'The file itself', noun.path],
        ['markdown', 'Markdown link', `[${name}](file://${encodeURI(noun.path).replace(/'/gu, '%27')})`],
        ['wiki', '[[Link]]', noun.path.startsWith(`${VAULT}/`) ? `[[${noun.path.slice(VAULT.length + 1).replace(/\.md$/u, '')}]]` : `[[${name.replace(/\.md$/u, '')}]]`],
      ];
      return { kind: 'forms', forms: forms.map(([form, label, preview]) => ({ form, label, preview })) };
    }
    case 'pasteAs':
      ops.push({ op: 'pasteAs', path: mockFileNoun(path).path, detail: String(request.form ?? '') });
      return done();
    case 'transfer': {
      const noun = mockFileNoun(path);
      // `commands::destination`: the field's own text when it names a folder that is there
      // (`~/Documents/`), read as Rust reads it; else the folder row under the cursor; else why not.
      const text = String(request.into ?? '');
      const named = /^[~/]/u.test(text) ? mockFieldPath(text) : null;
      const row = typeof request.row === 'string' ? request.row : null;
      const there = named !== null && fs.get(named)?.dir === true ? named : row;
      if (there === null) throw new Error(named === null ? 'That is not a folder.' : `No folder is at ${text.trimEnd()} — go into the one you mean with →, then press ↵.`);
      const into = mockFileNoun(there);
      if (!into.isDir) throw new Error('That is not a folder.');
      if (noun.isDir && holdsDibsData(noun.path)) throw new Error("That folder holds Dibs's own data, so this does not act on it.");
      if (request.copy !== true) {
        if (holdsVault(noun.path)) throw new Error(HOLDS_VAULT);
        if (inVault(noun.path) && inVault(into.path)) throw new Error(MOVE_IN_VAULT);
        if (inVault(noun.path) || inVault(into.path)) throw new Error(VAULT_MOVE);
      }
      if (into.path === noun.path || into.path.startsWith(`${noun.path}/`)) throw new Error('a folder cannot go inside itself');
      const copy = request.copy === true;
      // A copy reads every byte: a placeholder, or a folder holding one, is refused as in Rust.
      const placeholders = [...fs.entries()].some(([p, e]) => e.dataless === true && (p === noun.path || p.startsWith(`${noun.path}/`)));
      if (copy && placeholders) throw new Error(`${baseName(noun.path)} is not all on this Mac — copying it would download it. Download it in Finder first.`);
      if (parent(noun.path) === into.path && !copy) return done(null, noun.path);
      const to = freeName(into.path, baseName(noun.path), noun.isDir);
      relocate(noun.path, to, copy);
      const renamed = baseName(to) !== baseName(noun.path);
      return done(
        `${copy ? 'Copied' : 'Moved'} ${baseName(noun.path)} to ${friendly(into.path)}${renamed ? ` as ${baseName(to)} — a file there had its name` : ''}.`,
        to,
      );
    }
    case 'rename': {
      const noun = mockFileNoun(path);
      if (noun.isDir && holdsDibsData(noun.path)) throw new Error("That folder holds Dibs's own data, so this does not act on it.");
      if (holdsVault(noun.path)) throw new Error(HOLDS_VAULT);
      if (inVault(noun.path)) throw new Error('That note is in your Obsidian vault: rename it in Obsidian, which updates the links to it.');
      const name = String(request.name ?? '').trim();
      if (name === '' || name === '.' || name === '..') throw new Error('Give it a name.');
      if (name.includes('/')) throw new Error('A name cannot hold a “/”.');
      const to = join(parent(noun.path), name);
      if (to !== noun.path && fs.has(to)) throw new Error(`There is already a ${name} there.`);
      relocate(noun.path, to, false);
      return done(`Renamed to ${name}.`, to);
    }
    case 'openWithApps':
      mockFileNoun(path);
      return {
        kind: 'apps',
        apps: [
          { name: 'Preview', path: '/System/Applications/Preview.app', default: true },
          { name: 'Safari', path: '/Applications/Safari.app', default: false },
        ],
      };
    case 'openWith': {
      const noun = mockFileNoun(path);
      const app = String(request.app ?? '');
      if (!['/System/Applications/Preview.app', '/Applications/Safari.app'].includes(app)) throw new Error('That application does not open this file.');
      ops.push({ op: 'openWith', path: noun.path, detail: app });
      return done(null, null, true);
    }
    case 'runDownloading': {
      const noun = mockFileNoun(path);
      const verb = String(request.verb ?? '');
      if (!verb.startsWith('files.')) throw new Error('Only a file verb downloads a file.');
      const result = mockRunFileVerb(verb, verb, noun, true) as {
        type?: unknown;
        text?: unknown;
      };
      if (result.type === 'newClip') {
        if (newClip === undefined) {
          throw new Error('mock IPC: files_op — downloaded new clips need the history outcome');
        }
        return {
          kind: 'action',
          result: newClip(String(result.text ?? '')),
        };
      }
      return { kind: 'action', result };
    }
    default:
      throw new Error(`mock IPC: files_op — no op '${op}'`);
  }
}

/** `files_open`: ↵ opens, ⌘R reveals, and anything that would run is revealed. */
export function mockFilesOpen(path: string, reveal: boolean): boolean {
  const noun = mockFileNoun(path);
  const revealed = reveal || RUNNABLE.test(noun.path);
  ops.push({ op: revealed ? 'reveal' : 'open', path: noun.path });
  if (noun.isDir) visits.push(noun.path);
  return revealed;
}

/** `ask_attachment` kind `file` (`files::attach`). */
export function mockFileAttachment(path: string, download: boolean): unknown[] {
  const noun = mockFileNoun(path);
  if (isSecret(noun.path)) throw new Error('That holds keys or passwords, so Dibs does not read it out.');
  const entry = fs.get(noun.path);
  if (entry?.dataless && !download) throw new Error(`That file is in ${cloudOf(noun.path) ?? 'the cloud'} and not on this Mac — reading it downloads it.`);
  let text: string;
  let withheld = 0;
  if (noun.isDir) {
    if (holdsDibsData(noun.path)) throw new Error("That folder holds Dibs's own data, so this does not act on it.");
    const files = [...fs.keys()].filter((p) => p.startsWith(`${noun.path}/`) && !fs.get(p)?.dir);
    text = `${baseName(noun.path)} — ${files.length} ${files.length === 1 ? 'file' : 'files'}`;
  } else {
    const passages = (entry?.text ?? '').split('\n\n');
    const kept = passages.filter((p) => !/password\s*[:=]\s*\S{6,}/iu.test(p));
    withheld = passages.length - kept.length;
    text = kept.join('\n\n');
  }
  if (text.trim() === '') throw new Error('That file has no text Dibs can read — try Image text for a picture, or open it.');
  const detail = withheld === 0 ? `${friendly(noun.path)} · text` : `${friendly(noun.path)} · text · ${withheld} passage left out: it looks like a password or key`;
  return [{ cite: `${FILE_LINK}${encodeURI(noun.path)}`, label: baseName(noun.path), detail, text, chars: text.length, truncated: withheld > 0 }];
}
