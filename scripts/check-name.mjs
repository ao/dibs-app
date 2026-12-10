#!/usr/bin/env node
/**
 * check-name.mjs — no former product name anywhere: not in the tree, not in the web assets a release
 * embeds, and not in the bundle it ships.
 *
 *   node scripts/check-name.mjs [ROOT]       every file of the tree (git's list, or a walk where there
 *                                            is no git, as in the gates' archive)
 *   node scripts/check-name.mjs --dir DIR    every file under DIR, a build's output (release.sh: dist/)
 *   node scripts/check-name.mjs --bundle APP every name, Info.plist and binary string of a built .app
 *
 * Prints `check-name: no stray former names.` and exits 0; or one line per hit, `path:line [name]:
 * text` (line 0 is the file's own name), then the count on stderr, and exits 1.
 *
 * Dibs was Magpie until 0.5.0, and was prepared as Magpad and as Ataiva HQ, names dropped before
 * anything was published. 0.5.1 removes all three from the app, its identity, its code and its
 * documents (docs/superpowers/specs/2026-12-08-dibs-0-5-1-one-name-design.md). The 0.5.0 check read
 * only a capitalised "Magpie" a person could see, because every identity name was still lower-case
 * `magpie`; now those are renamed too, so every spelling is a stray: in any case, inside a word, in a
 * file's name, and in what the old name gave its prefixes and magic (REFUSED).
 *
 * Where one may still stand is the design's list, each entry with its reason, and nothing else:
 *   - EXCEPTED_PATHS: this check and its test, the bridge from 0.5.0, the design and its plan;
 *   - the shipped migrations' text in store/migrations.rs (frozenSpans), never edited (AGENTS.md
 *     §1.6), because a database has already run it;
 *   - lines marked MARKER in the installer and its two test files, while the bridge exists;
 *   - git history, which no file scan reads;
 *   - in a built binary only, the bridge's and the migrations' own literals, and the three frozen
 *     hash constants (bundleExceptions), which have to ship: whole in the data, or, in x86_64
 *     code, eight bytes at a time as an instruction's immediate (carriedAsImmediate).
 */
import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, lstatSync, readdirSync, readFileSync } from 'node:fs';
import { basename, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

/**
 * Every former name, one entry each, so a hit says which. The prefixes are short, so each carries a
 * boundary: unbounded, `bmp`, `temp-file` and `amp-` would be hits, and a bare "HQ" or "mp" is not
 * refused at all, for the same reason (the design).
 */
export const REFUSED = [
  { name: 'Magpie', re: /magpie/i },
  { name: 'Magpad', re: /magpad/i },
  // Every spelling and token of the other dropped name, explicit so that an edit cannot quietly let
  // `com.ataiva.hq`, `hq-releases` or an identifier through.
  { name: 'Ataiva HQ', re: /ataiva[ _-]?hq|com\.ataiva\.hq|hq-releases|hq-app/i },
  // The spec suite's ids, `MAG-066` and `MAG-M42` (now `DIBS-…`).
  { name: 'the MAG- id prefix', re: /\bMAG-M?\d/ },
  // The hub's CSS classes and the design tokens (now `dibs-hub-`, `dibs-` and `--dibs-`).
  // `(?:--)?` because a custom property is `--` then the prefix, and `-` is in the boundary class.
  { name: 'the mpc- prefix', re: /(?<![\w-])(?:--)?mpc-/ },
  // The actions panel, the sync surface and the file sheet (now `dibs-actions-`, `dibs-sync-`, `dibs-files-`).
  { name: 'the mpa-, mps- and mpf- prefixes', re: /(?<![\w-])(?:--)?mp[asf]-[a-z]/ },
  { name: 'the mp- prefix', re: /(?<![\w-])(?:--)?mp-[a-z]/ },
  // The sync pack's magic (now `DIBNEST`).
  { name: 'MGPNEST', re: /MGPNEST/ },
];

/** The files that may say any former name throughout, and why. Exact paths: a copy beside one is not it. */
export const EXCEPTED_PATHS = [
  { path: 'scripts/check-name.mjs', why: 'the check itself: a guard has to know what it guards against' },
  { path: 'scripts/check-name.test.mjs', why: "the check's test, which spells every name the check refuses" },
  {
    path: 'src-tauri/src/bridge_0_5_0.rs',
    why: 'the bridge from 0.5.0, with its tests: every name 0.5.1 moves from, in the one module 0.5.2 deletes',
  },
  {
    path: 'docs/superpowers/specs/2026-12-08-dibs-0-5-1-one-name-design.md',
    why: 'the design, which has to name what it removes',
  },
  { path: 'docs/superpowers/plans/2026-12-08-dibs-0-5-1-one-name.md', why: 'its implementation plan, for the same reason' },
];
const EXCEPTED = new Set(EXCEPTED_PATHS.map((entry) => entry.path));

const BRIDGE = 'src-tauri/src/bridge_0_5_0.rs';
const MIGRATIONS_RS = 'src-tauri/src/store/migrations.rs';

/**
 * The marker for a line that is the bridge's job outside the bridge: install.sh accepting a 0.5.0
 * Dibs.app by its old bundle id, and the two test files that build one. It allows the 0.5.0 name,
 * never a dropped one, and only in those files and only while the bridge exists: a marker anywhere
 * else, or one left behind when 0.5.2 deletes the bridge, would keep an old name for good.
 */
export const MARKER = 'bridge-0.5.0:';
const MARKER_PATHS = new Set(['scripts/install.sh', 'scripts/install.test.mjs', 'scripts/lib/fake-app.mjs']);
const MARKER_ALLOWS = 'Magpie';

/**
 * The three constants a built binary has to carry under the earlier name. Each is a hash's domain
 * stored per clip: the image-with-caption identity (renamed, every image clip would get a new
 * identity and leave its boards) and the two rebuilt-TIFF digests (renamed, paste could no longer
 * check a rebuilt TIFF, and the TIFF is lost). The source spells them only as bytes, so no readable
 * old name is left in it; the bundle check reads those bytes here, so the check and the constants
 * cannot disagree (the 0.5.1 plan's pre-flight F1, and the controller's ruling of Task 7).
 */
export const FROZEN_CONSTANTS = [
  { file: 'src-tauri/src/capture/pipeline.rs', name: 'IMAGE_PAIR_TAG', why: "the frozen image identity tag, the spec's own decision" },
  {
    file: 'src-tauri/src/capture/rebuild.rs',
    name: 'MEANING_DOMAIN',
    why: 'the frozen domain of a rebuilt TIFF’s meaning digest, stored per clip and checked at every paste',
  },
  {
    file: 'src-tauri/src/capture/rebuild.rs',
    name: 'RENDERING_DOMAIN',
    why: 'the frozen domain of a rebuilt TIFF’s rendering digest, stored per clip and checked at every paste',
  },
];

/** The first entry of REFUSED that `text` holds, other than `allowed`; or undefined. */
function refusedIn(text, allowed) {
  return REFUSED.find((entry) => entry.name !== allowed && entry.re.test(text))?.name;
}

/**
 * The line as a reader takes it: a string literal's `\n`, `\t` or `\r` as the space it stands for,
 * and a regex literal's escaped dot, space, hyphen, colon or slash as the character it matches.
 * Unread, `"a\nmp-row"` hides a prefix behind the `n`, and `com\.ataiva\.hq` hides a bundle id.
 */
function normalized(line) {
  return line.replace(/\\[ntr]/g, ' ').replace(/\\([ ._:/-])/g, '$1');
}

/**
 * 1-based, inclusive line spans of the shipped migrations' text in store/migrations.rs: from `const
 * MIGRATIONS` to its closing `)];`, and from `const PRERELEASE_10` to its `];`. A span whose end is
 * not found is not one.
 */
export function frozenSpans(text) {
  const lines = text.split('\n');
  const spans = [];
  for (const [name, end] of [
    ['MIGRATIONS', ')];'],
    ['PRERELEASE_10', '];'],
  ]) {
    const start = new RegExp(`^\\s*(?:pub(?:\\([^)]*\\))?\\s+)?const ${name}\\b`);
    const from = lines.findIndex((line) => start.test(line));
    if (from < 0) continue;
    const to = lines.findIndex((line, i) => i > from && line.trim() === end);
    if (to > from) spans.push([from + 1, to + 1]);
  }
  return spans;
}

/**
 * `[{ line, text, name }]` for the file at `path` (relative, with `/`) holding `text`: line 0 when
 * its name holds a former name, then every line that does where it may not. `bridgeExists` says
 * whether the marker is honoured (MARKER); default no, the stricter answer.
 */
export function offending(path, text, { bridgeExists = false } = {}) {
  if (EXCEPTED.has(path)) return [];
  const out = [];
  const inName = refusedIn(path);
  if (inName) out.push({ line: 0, text: path, name: inName });
  const spans = path === MIGRATIONS_RS ? frozenSpans(text) : [];
  const marks = bridgeExists && MARKER_PATHS.has(path);
  text.split('\n').forEach((raw, i) => {
    const line = i + 1;
    if (spans.some(([from, to]) => line >= from && line <= to)) return;
    const name = refusedIn(normalized(raw), marks && raw.includes(MARKER) ? MARKER_ALLOWS : undefined);
    if (name) out.push({ line, text: raw.trim(), name });
  });
  return out;
}

const BINARY = /\.(png|icns|ico|jpe?g|gif|webp|pdf|woff2?|ttf|otf|db|sqlite|gz|tgz|zip|dmg|tar|car|nib|tiff?|wasm|node)$/i;
/** Build output and dependencies, for a tree with no git to ask. dist/ is read by `--dir`. */
const SKIP_DIRS = new Set(['.git', 'node_modules', 'target', 'dist', 'dist-ssr', 'gen', 'release', 'test-results', 'playwright-report', 'blob-report', 'coverage']);

/** Every regular file under `dir`, relative with `/`, sorted; `skip` names directories left out. */
function walk(root, skip, dir = root, out = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.isDirectory()) {
      if (!skip.has(entry.name)) walk(root, skip, join(dir, entry.name), out);
    } else if (entry.isFile()) {
      out.push(relative(root, join(dir, entry.name)).split(sep).join('/'));
    }
  }
  return out;
}

/**
 * Every file to look at under `root`: git's list when `root` is a checkout's top (a `.git` there),
 * else a walk. Only at the top: asked from inside a checkout, git lists none of an ignored folder's
 * files, and a check of dist/ that way passes every time.
 */
function files(root) {
  if (existsSync(join(root, '.git'))) {
    try {
      const listed = execFileSync('git', ['ls-files', '-z'], { cwd: root, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'], maxBuffer: 1 << 28 });
      return listed.split('\0').filter(Boolean).sort();
    } catch {
      // no git to ask: walk it, as below
    }
  }
  return walk(root, SKIP_DIRS).sort();
}

/** A file's text, or '' for a binary one, whose name alone is read; null when it is not a file. */
function textOf(full, path) {
  try {
    if (!lstatSync(full).isFile()) return '';
    if (BINARY.test(path)) return '';
    const bytes = readFileSync(full);
    return bytes.subarray(0, 8192).includes(0) ? '' : bytes.toString('utf8');
  } catch {
    return null; // listed by git and deleted in the working tree
  }
}

/**
 * `[{ path, line, text, name }]` for the tree under `root`. With `dir`, every file under it, from a
 * walk that skips nothing: `--dir`'s folder is build output by definition.
 */
export function scan(root, { dir = false } = {}) {
  const bridgeExists = existsSync(join(root, BRIDGE));
  const found = [];
  for (const path of dir ? walk(root, new Set()).sort() : files(root)) {
    if (EXCEPTED.has(path)) continue;
    const text = textOf(join(root, path), path);
    if (text === null) continue;
    for (const hit of offending(path, text, { bridgeExists })) found.push({ path, ...hit });
  }
  return found;
}

// ── The built bundle ───────────────────────────────────────────────────────────────────────────

const PRINTABLE = (b) => b === 0x09 || (b >= 0x20 && b <= 0x7e);

/** `[{ at, text }]`: the printable runs (tab, and 0x20–0x7e) of at least `min` bytes in `bytes`, and where each starts. */
function runsOf(bytes, min = 6) {
  const buf = Buffer.isBuffer(bytes) ? bytes : Buffer.from(bytes);
  const out = [];
  let start = -1;
  for (let i = 0; i <= buf.length; i++) {
    if (i < buf.length && PRINTABLE(buf[i])) {
      if (start < 0) start = i;
    } else if (start >= 0) {
      if (i - start >= min) out.push({ at: start, text: buf.toString('latin1', start, i) });
      start = -1;
    }
  }
  return out;
}

/** The printable runs of at least `min` bytes in `bytes`, as strings(1) reads a binary. */
export function stringsOf(bytes, min = 6) {
  return runsOf(bytes, min).map((run) => run.text);
}

const read = (path) => (existsSync(path) ? readFileSync(path, 'utf8') : null);

/** A Rust string literal's escapes, read: `\n`, `\x41`, `\u{2014}`, and a line continuation. */
function unescapeRust(body) {
  const simple = { n: '\n', t: '\t', r: '\r', 0: '\0', '\\': '\\', '"': '"', "'": "'" };
  return body.replace(/\\(?:\r?\n[ \t\r\n]*|x([0-9a-fA-F]{2})|u\{([0-9a-fA-F]{1,6})\}|([\s\S]))/g, (_, hex, uni, ch) => {
    if (hex) return String.fromCharCode(parseInt(hex, 16));
    if (uni) return String.fromCodePoint(parseInt(uni, 16));
    if (ch === undefined) return '';
    return simple[ch] ?? ch;
  });
}

/**
 * Every string literal in Rust source `src`, its escapes read: plain, raw (`r#"…"#`) and byte or C
 * strings. Comments are skipped, and so are char literals, so that `'"'` does not open a string.
 */
function rustStrings(src) {
  const out = [];
  const RAW = /(?:b|c)?r(#*)"/y;
  const PLAIN = /(?:b|c)?"/y;
  const CHAR = /b?'(?:[^'\\\n]|\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F]{1,6}\}|.))'/y;
  let i = 0;
  while (i < src.length) {
    if (src.startsWith('//', i)) {
      const end = src.indexOf('\n', i);
      i = end < 0 ? src.length : end;
      continue;
    }
    if (src.startsWith('/*', i)) {
      let depth = 1;
      i += 2;
      while (i < src.length && depth > 0) {
        if (src.startsWith('/*', i)) {
          depth += 1;
          i += 2;
        } else if (src.startsWith('*/', i)) {
          depth -= 1;
          i += 2;
        } else {
          i += 1;
        }
      }
      continue;
    }
    // A prefix letter that ends an identifier is not a prefix.
    const prefixed = i === 0 || !/[A-Za-z0-9_]/.test(src[i - 1]);
    RAW.lastIndex = i;
    const raw = prefixed ? RAW.exec(src) : null;
    if (raw) {
      const close = `"${raw[1]}`;
      const start = i + raw[0].length;
      const end = src.indexOf(close, start);
      if (end < 0) break;
      out.push(src.slice(start, end));
      i = end + close.length;
      continue;
    }
    PLAIN.lastIndex = i;
    const plain = src[i] === '"' ? ['"'] : prefixed ? PLAIN.exec(src) : null;
    if (plain) {
      let j = i + plain[0].length;
      const start = j;
      while (j < src.length && src[j] !== '"') j += src[j] === '\\' ? 2 : 1;
      out.push(unescapeRust(src.slice(start, j)));
      i = j + 1;
      continue;
    }
    if (src[i] === "'" || (src[i] === 'b' && src[i + 1] === "'" && prefixed)) {
      CHAR.lastIndex = i;
      const char = CHAR.exec(src);
      i = char ? i + char[0].length : i + 1; // not a char literal: a lifetime's quote
      continue;
    }
    i += 1;
  }
  return out;
}

/**
 * Every string literal in the bridge and in the shipped migrations' text, split where a binary's
 * printable run would break (a line break, a NUL, any byte outside tab and 0x20–0x7e) and trimmed:
 * the pieces a built binary holds them as.
 */
export function allowedLiterals(root) {
  const sources = [];
  const bridge = read(join(root, BRIDGE));
  if (bridge !== null) sources.push(bridge);
  const migrations = read(join(root, MIGRATIONS_RS));
  if (migrations !== null) {
    const lines = migrations.split('\n');
    for (const [from, to] of frozenSpans(migrations)) sources.push(lines.slice(from - 1, to).join('\n'));
  }
  const out = new Set();
  for (const literal of sources.flatMap(rustStrings)) {
    for (const piece of literal.split(/[^\t\x20-\x7e]+/)) {
      const trimmed = piece.trim();
      if (trimmed) out.add(trimmed);
    }
  }
  return [...out];
}

/** The bytes of `const NAME: [u8; N] = [ … ];` in Rust source `src`, or null when it is not there whole. */
function byteConstant(src, name) {
  const m = new RegExp(`\\bconst ${name}\\s*:\\s*\\[u8;\\s*(\\d+)\\]\\s*=\\s*\\[([^\\]]*)\\]`).exec(src);
  if (!m) return null;
  const bytes = m[2]
    .split(',')
    .map((s) => s.trim())
    .filter(Boolean)
    .map((s) => Number(s.replace(/_/g, '').replace(/u8$/, '')));
  if (bytes.length !== Number(m[1]) || bytes.some((b) => !Number.isInteger(b) || b < 0 || b > 255)) return null;
  return Buffer.from(bytes);
}

/**
 * `[{ text, why }]`: the printable bytes of each FROZEN_CONSTANTS entry, decoded from the constant's
 * own bytes in the tree under `root`. Throws when one cannot be read: the check would otherwise
 * stop allowing it without saying why.
 */
export function bundleExceptions(root) {
  return FROZEN_CONSTANTS.flatMap(({ file, name, why }) => {
    const src = read(join(root, file));
    const bytes = src === null ? null : byteConstant(src, name);
    if (!bytes) throw new Error(`check-name: cannot read the bytes of ${name} in ${file}; the bundle check allows exactly them`);
    return stringsOf(bytes, 1).map((text) => ({ text, why }));
  });
}

/** Every entry under `dir` (files, folders and links; links not followed), relative with `/`. */
function entries(dir, base = dir, out = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    out.push({ rel: relative(base, full).split(sep).join('/'), full, name: entry.name, file: entry.isFile() });
    if (entry.isDirectory()) entries(full, base, out);
  }
  return out;
}

/** An Info.plist's text. A binary one is converted by plutil on a Mac; elsewhere its strings are read. */
function plistText(full) {
  const bytes = readFileSync(full);
  if (bytes.subarray(0, 6).toString('latin1') !== 'bplist') return bytes.toString('utf8');
  const xml = spawnSync('plutil', ['-convert', 'xml1', '-o', '-', full], { encoding: 'utf8' });
  return xml.status === 0 ? xml.stdout : stringsOf(bytes, 4).join('\n');
}

/**
 * What is left of a binary's string run once every allowed literal and frozen constant is cut out:
 * the pieces between the cuts. The linker lays literals back to back, so one run often holds
 * several and is a substring of none (pre-flight F2). A cut leaves a break rather than joining its
 * neighbours, so a cut cannot make a name out of the two sides; and only cuts that themselves hold
 * a former name are made, since cutting any other could split a stray name and hide it.
 *
 * That is a literal in the data, whole. A short one that x86_64 code builds in place is in the
 * instructions eight bytes at a time, never whole, and is carriedAsImmediate's.
 */
function leftOver(run, cuts) {
  let pieces = [run];
  for (const cut of cuts) pieces = pieces.flatMap((piece) => piece.split(cut));
  return pieces;
}

/**
 * x86_64 code often writes a short literal into its destination rather than copying it from the
 * data: `movabs r64, imm64` (a REX.W prefix, 0x48–0x4F; the opcode 0xB8 plus the register; then
 * eight bytes) loads eight of its bytes, and the next instruction stores them. strings(1) reads
 * those eight bytes and runs on into the next instruction's own REX.W prefix, a printable 'H' to
 * 'O', as far as its opcode (0x89, the store), which is not printable. The signed 0.5.1 build at
 * 9ba19df8 failed this check on four such runs in its x86_64 slice: `magpie: H`, the frozen image
 * tag's first eight bytes; `magpie tH` twice, rebuild.rs's two domains; and `magpie.dI`, the
 * bridge's `magpie.db`, whose ninth byte is a separate one-byte store. Its arm64 slice holds the
 * same literals whole in the data: arm64 immediates are sixteen bits, never eight contiguous bytes.
 *
 * Only the eight-byte form is admitted. An imm32 is four bytes, and no four bytes of an allowed
 * literal name a former product (the shortest name they hold, `magpie`, is six), so it never needs
 * one; a two-byte or one-byte store is shorter still.
 */
const REX_W = (b) => b >= 0x48 && b <= 0x4f;
const MOVABS = (b) => b >= 0xb8 && b <= 0xbf;

/** Every eight consecutive bytes of a cut, at any offset, that themselves name a former product. */
function immediateWindows(cuts) {
  const out = new Set();
  for (const cut of cuts) {
    for (let i = 0; i + 8 <= cut.length; i++) {
      const window = cut.slice(i, i + 8);
      if (refusedIn(window)) out.add(window);
    }
  }
  return out;
}

/**
 * Whether the printable run `text`, starting at `at` in `bytes`, is one movabs's immediate and
 * nothing more: the two bytes before it are the instruction's REX.W prefix and opcode, so it is an
 * operand and not data; its eight bytes are a window of an allowed literal or frozen constant
 * (`windows`); and after them comes at most one byte, the next instruction's REX.W prefix. A stray
 * name in the same shape (`magpie x` and 'H') is no window of one, and a window with a name glued
 * on is longer than nine. Last, the run may name nothing its window does not: no refused name ends
 * in 'H' to 'O' today, so that one byte completes none, and the clause keeps it so if REFUSED
 * gains one that does.
 */
function carriedAsImmediate(bytes, at, text, windows) {
  const window = text.slice(0, 8);
  return (
    at >= 2 &&
    REX_W(bytes[at - 2]) &&
    MOVABS(bytes[at - 1]) &&
    windows.has(window) &&
    (text.length === 8 || (text.length === 9 && REX_W(text.charCodeAt(8)))) &&
    REFUSED.every((entry) => !entry.re.test(text) || entry.re.test(window))
  );
}

/** At most a readable window of `text` around its first hit of `name`. */
function around(text, name) {
  if (text.length <= 200) return text;
  const at = Math.max(0, text.search(REFUSED.find((r) => r.name === name).re));
  return `${at > 80 ? '…' : ''}${text.slice(Math.max(0, at - 80), at + 120)}${at + 120 < text.length ? '…' : ''}`;
}

/**
 * `[{ path, text, name }]` for the built bundle `app`, reading what it may carry from the tree under
 * `root`. Three things: every entry's own name, so every path under the bundle; the text of every
 * Info.plist; and the strings of every file under Contents/MacOS and Contents/Frameworks (the
 * executable, the frameworks and what they hold, every file there and not only a Mach-O: a stand-in
 * or a script is read too), less the allowed literals and the frozen constants: whole in the data
 * (leftOver), or eight bytes at a time as an x86_64 instruction's immediate (carriedAsImmediate),
 * both read from the one list of cuts. The webview's assets are embedded compressed, so the binary
 * shows none of their text: `--dir dist` reads them.
 */
export function scanBundle(app, root) {
  const top = basename(app);
  const cuts = [...allowedLiterals(root).filter((literal) => refusedIn(literal)), ...bundleExceptions(root).map((e) => e.text)].sort(
    (a, b) => b.length - a.length,
  );
  const windows = immediateWindows(cuts);
  const found = [];
  const own = refusedIn(top);
  if (own) found.push({ path: top, text: top, name: own });
  for (const { rel, full, name: fileName, file } of entries(app)) {
    const path = `${top}/${rel}`;
    const inName = refusedIn(fileName);
    if (inName) found.push({ path, text: path, name: inName });
    if (!file) continue;
    if (fileName === 'Info.plist') {
      for (const line of plistText(full).split('\n')) {
        const name = refusedIn(line);
        if (name) found.push({ path, text: around(line.trim(), name), name });
      }
    } else if (/^Contents\/(MacOS|Frameworks)\//.test(rel)) {
      const bytes = readFileSync(full);
      for (const { at, text: run } of runsOf(bytes)) {
        if (!refusedIn(run) || carriedAsImmediate(bytes, at, run, windows)) continue;
        for (const piece of leftOver(run, cuts)) {
          const name = refusedIn(piece);
          if (name) found.push({ path, text: around(piece.trim(), name), name });
        }
      }
    }
  }
  return found;
}

// ── The command ────────────────────────────────────────────────────────────────────────────────

/**
 * Prints the hits, then the count on stderr once stdout has taken them. Into a pipe, stdout is
 * written asynchronously: exiting at once cut the list short (3,485 lines found, about 2,960
 * printed, in the Ataiva HQ rename), and a count written straight away could overtake the list it
 * ends, where the plan's Task 11 reads it as the last line (pre-flight F27).
 */
function report(hits, counted) {
  if (hits.length === 0) {
    process.stdout.write('check-name: no stray former names.\n');
    return;
  }
  process.exitCode = 1;
  const body = hits.map((hit) => `${hit.path}${hit.line === undefined ? '' : `:${hit.line}`} [${hit.name}]: ${around(hit.text, hit.name)}`);
  process.stdout.write(`${body.join('\n')}\n`, () => {
    process.stderr.write(
      `\ncheck-name: ${counted(hits.length)} a former product name. The product is Dibs; ` +
        `the only places one may stand are listed in scripts/check-name.mjs.\n`,
    );
  });
}

const lines = (n) => `${n} line${n === 1 ? ' still uses' : 's still use'}`;

function main([mode, arg, ...rest]) {
  const repo = join(fileURLToPath(new URL('.', import.meta.url)), '..');
  const usage = () => {
    process.stderr.write('usage: check-name.mjs [ROOT] | --dir DIR | --bundle APP\n');
    process.exitCode = 2;
  };
  if (rest.length > 0) return usage();
  if (mode === '--dir' || mode === '--bundle') {
    if (!arg) return usage();
    const target = resolve(arg);
    if (!existsSync(target)) {
      process.stderr.write(`check-name: ${arg} does not exist\n`);
      process.exitCode = 2;
      return;
    }
    if (mode === '--bundle') {
      const where = basename(target);
      return report(scanBundle(target, repo), (n) =>
        n === 1 ? `1 name or string in ${where} still uses` : `${n} names or strings in ${where} still use`,
      );
    }
    const label = arg.replace(/\/+$/, '');
    const hits = scan(target, { dir: true }).map((hit) => ({ ...hit, path: `${label}/${hit.path}`, text: hit.line === 0 ? `${label}/${hit.text}` : hit.text }));
    return report(hits, lines);
  }
  if (mode?.startsWith('-') || arg !== undefined) return usage();
  return report(scan(mode ?? repo), lines);
}

if (process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1])) main(process.argv.slice(2));
