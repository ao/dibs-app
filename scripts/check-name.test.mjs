// @vitest-environment node
/**
 * `scripts/check-name.mjs`: every former product name — Magpie, Magpad, Ataiva HQ and the prefixes
 * and magic derived from them — refused in the whole tree, in the built web assets and in the built
 * bundle, except in the few places the 0.5.1 design names. Each case is the smallest input that
 * shows one rule, as the check sees it.
 */
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, describe, expect, it } from 'vitest';
import {
  EXCEPTED_PATHS,
  MARKER,
  REFUSED,
  allowedLiterals,
  bundleExceptions,
  frozenSpans,
  offending,
  scan,
  scanBundle,
  stringsOf,
} from './check-name.mjs';
import { makeApp } from './lib/fake-app.mjs';

const REPO = join(dirname(fileURLToPath(import.meta.url)), '..');
const CHECK = join(REPO, 'scripts', 'check-name.mjs');
const MIGRATIONS = 'src-tauri/src/store/migrations.rs';

const scratch = mkdtempSync(join(tmpdir(), 'check-name-'));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));
let trees = 0;
/** A fresh directory, with `files` (path → text or bytes) written into it. */
function tree(files = {}) {
  const root = join(scratch, `tree-${trees++}`);
  mkdirSync(root, { recursive: true });
  for (const [path, body] of Object.entries(files)) put(root, path, body);
  return root;
}
function put(root, path, body) {
  mkdirSync(dirname(join(root, path)), { recursive: true });
  writeFileSync(join(root, path), body);
}
const names = (path, text, options) => offending(path, text, options).map((hit) => hit.name);
const flagged = (path, text, options) => offending(path, text, options).length > 0;
const cli = (...args) => spawnSync(process.execPath, [CHECK, ...args], { encoding: 'utf8' });

/** A Rust `[u8; N]` constant spelling `text` as bytes only, as capture/pipeline.rs spells its tag. */
const byteConstant = (name, text) => {
  const bytes = [...Buffer.from(text, 'latin1')].map((b) => `0x${b.toString(16).padStart(2, '0')}`);
  return `const ${name}: [u8; ${bytes.length}] = [\n    ${bytes.join(', ')},\n];\n`;
};

describe('what the check refuses', () => {
  // The 0.5.0 check refused only a capitalised "Magpie" a person could read, because every
  // identity name was still lower-case `magpie`. 0.5.1 renames those too, so every spelling is a
  // stray: in any case, inside an identifier, and in a file's name, where a sed over contents
  // never looks.
  it('refuses every former name in any case, inside identifiers, and in file names', () => {
    expect(offending('src/x.ts', 'const said = "Magpie is great";')).toEqual([
      { line: 1, text: 'const said = "Magpie is great";', name: 'Magpie' },
    ]);
    for (const line of [
      'config_dir.join("magpie.db")',
      'MAGPIE_VERSION="${MAGPIE_VERSION:-}"',
      'if (holdsMagpiesData(path))',
      'fn magpies_own_folders() {}',
      'swift/MagpieNative/Probe.swift',
      'import { x } from "@magpie/api";',
      '[the clip](magpie://clip/42)',
    ]) {
      expect(names('src/x.ts', line), line).toEqual(['Magpie']);
    }
    for (const line of ['About Magpad', 'Mixed case: MagPad', 'MAGPAD_VERSION=1', 'https://github.com/ao/magpad-releases']) {
      expect(names('src/x.ts', line), line).toEqual(['Magpad']);
    }
    for (const line of [
      'About Ataiva HQ',
      'Ataiva-HQ.zip',
      'ATAIVA_HQ_VERSION="0.5.0"',
      'struct AtaivaHqInstall;',
      'pub const NEW_DIR: &str = "com.ataiva.hq";',
      'https://github.com/ao/hq-releases/releases/latest/download/latest.json',
      'https://github.com/ao/hq-app',
      // A regex literal escapes the dots and the space; it still names the old app.
      '/com\\.ataiva\\.hq/',
      '/Ataiva\\ HQ/',
    ]) {
      expect(names('src/x.ts', line), line).toEqual(['Ataiva HQ']);
    }
    // A file's own name is line 0, so a renamed folder is found even when every line in it is clean.
    expect(offending('src-tauri/swift/MagpieNative/Probe.swift', 'import Foundation\n')).toEqual([
      { line: 0, text: 'src-tauri/swift/MagpieNative/Probe.swift', name: 'Magpie' },
    ]);
    expect(offending('docs/superpowers/plans/2026-11-03-magpad-r1-rename.md', 'Magpad\n').map((h) => h.line)).toEqual([0, 1]);
    // The product's own name, its identifiers and its link scheme are what every one becomes.
    for (const line of ['About Dibs', '"identifier": "com.ataiva.dibs",', 'dibs://clip/42', 'config_dir.join("dibs.db")']) {
      expect(flagged('src/x.ts', line), line).toBe(false);
    }
  });

  // The prefixes are short, so each pattern carries a boundary: without it `bmp`, `temp-file` and
  // `amp-` would be strays, and the worklist would be noise nobody reads to the end.
  it('refuses the MAG- id prefix, the mpc-, mpa-, mps-, mpf- and mp- prefixes, with or without `--`, and MGPNEST, and not bmp, temp-, amp-, a bare HQ or mp', () => {
    for (const [line, name] of [
      ['Scenario: MAG-066 a pasted image keeps its caption', 'the MAG- id prefix'],
      ['// Spec: MAG-M42', 'the MAG- id prefix'],
      ['.mpc-rename { color: red; }', 'the mpc- prefix'],
      ['<div className="mpc-hub">', 'the mpc- prefix'],
      ['color: var(--mp-accent);', 'the mp- prefix'],
      // A custom property is `--` then the prefix. The boundary keeps `-` out so `x-mpc-` is no hit,
      // and a rule that forgot the `--` case let `--mpc-preview-w` through the first CSS rename.
      ['style={{ "--mpc-preview-w": w }}', 'the mpc- prefix'],
      ['height: var(--mpc-header-h);', 'the mpc- prefix'],
      ['.mpa-root { color: red; }', 'the mpa-, mps- and mpf- prefixes'],
      ['color: var(--mpa-hl-color);', 'the mpa-, mps- and mpf- prefixes'],
      ['<span className="mps-dot">', 'the mpa-, mps- and mpf- prefixes'],
      ['.mpf-choice { }', 'the mpa-, mps- and mpf- prefixes'],
      ['<li class="mp-row">', 'the mp- prefix'],
      // `\n` in a string literal is a line break to a reader; the prefix after it starts a word.
      ['const css = "a\\nmp-row";', 'the mp- prefix'],
      ['const MAGIC: &[u8] = b"MGPNEST";', 'MGPNEST'],
    ]) {
      expect(names('src/x.ts', line), line).toEqual([name]);
    }
    for (const line of [
      'icon.bmp',
      'mktemp -d temp-XXXX',
      'the amp-hour',
      '&amp-sign',
      'the HQ office',
      'mp',
      'mp3',
      'IMAG-1',
      'DIBS-066 and DIBS-M42',
      'var(--dibs-accent); .dibs-hub-rename',
      'var(--dibs-hub-preview-w); .dibs-actions-root; .dibs-sync-dot; .dibs-files-choice',
      'x-mpc-y and x-mpa-y and a-mps-b',
      'mpg-1 and mpa and mps_x',
      'DIBNEST',
    ]) {
      expect(flagged('src/x.ts', line), line).toBe(false);
    }
    // Every refused name is one entry with a name, so a hit says which it is.
    expect(new Set(REFUSED.map((r) => r.name)).size).toBe(REFUSED.length);
  });
});

describe('where a former name may stand', () => {
  // The design's list (§ "How a stray name is kept out") and nothing else. The places the 0.5.0
  // check let the old name stand — dated documents, release notes, the spec suite's copies, the
  // baselines, the identity pins — are refused now: each is renamed by a later task of the plan.
  it('allows a former name only in the check, the bridge, the shipped migrations, the design and its plan', () => {
    const every = 'Magpie, magpad, Ataiva HQ, MAG-066, .mpc-x, --mpc-x, --mp-x, .mpa-x, --mpa-x, mps-x, mpf-x, MGPNEST';
    for (const { path, why } of EXCEPTED_PATHS) {
      expect(offending(path, every), path).toEqual([]);
      expect(why, path).toMatch(/\w{3}/);
    }
    for (const path of [
      'docs/superpowers/plans/2026-09-17-x.md',
      'docs/superpowers/specs/2026-11-03-magpad-0.5.0-design.md',
      'docs/superpowers/HANDOFF.md',
      'release/v0.5.0/notes.md',
      'spec-trace.tsv',
      'baselines/v0.4.0/vitest.json',
      'src-tauri/tests/identity.rs',
      'src-tauri/src/bridge_0_5_0_tests.rs',
      'scripts/check-name.mjs.orig',
    ]) {
      expect(flagged(path, every), path).toBe(true);
    }

    // A shipped migration is never edited (AGENTS.md §1.6): its text, comments included, may keep
    // what it said. The rest of migrations.rs is living code and is renamed like any other.
    const text = [
      '/// Every migration Magpie ran.', // 1: outside
      'const MIGRATIONS: &[(u32, &str)] = &[(', // 2
      '    1,',
      '    r#"',
      '    -- The search index Magpie actually queries.', // 5: inside
      '    "#,',
      '), (',
      '    // 13 rewrites the old links in the five columns that can hold one.',
      '    13,',
      "    r#\"UPDATE notes SET body = replace(body, 'magpie://clip/', 'dibs://clip/');\"#,", // 10: inside
      ')];', // 11
      '',
      '/// A note Magpie writes.', // 13: outside
      'pub(super) const PRERELEASE_10: [(&str, &str); 1] = [', // 14
      '    ("da000c3", r#"CREATE TABLE magpie_sync (x);"#),', // 15: inside
      '];', // 16
      'const COPY_CHILD_DB: &str = "MAGPIE_COPY_CHILD_DB";', // 17: outside
    ].join('\n');
    expect(frozenSpans(text)).toEqual([
      [2, 11],
      [14, 16],
    ]);
    expect(offending(MIGRATIONS, text).map((h) => h.line)).toEqual([1, 13, 17]);
    // The spans are migrations.rs's alone: the same text anywhere else is refused throughout.
    expect(offending('src-tauri/src/store/notes.rs', text).map((h) => h.line)).toEqual([1, 5, 10, 13, 15, 17]);
    // The premise, on the real file: both spans are found, and migration 13's SQL is inside one.
    const real = frozenSpans(readFileSync(join(REPO, MIGRATIONS), 'utf8'));
    expect(real).toHaveLength(2);
  });

  // install.sh accepts a 0.5.0 Dibs.app by its old bundle id, which is the bridge's job and goes
  // with it in 0.5.2; the three files that do it mark those lines. A marker anywhere else, or one
  // left behind once the bridge is deleted, would be a way to keep any old name for good.
  it('honours the bridge marker only in the installer and its tests, and nowhere once the bridge is gone', () => {
    const line = `if [ "$id" = dev.magpie.app ]; then # ${MARKER} a 0.5.0 Dibs.app carries the old bundle id`;
    for (const path of ['scripts/install.sh', 'scripts/install.test.mjs', 'scripts/lib/fake-app.mjs']) {
      expect(flagged(path, line, { bridgeExists: true }), path).toBe(false);
      expect(flagged(path, line, { bridgeExists: false }), path).toBe(true);
    }
    for (const path of ['scripts/release.sh', 'src/x.ts', 'src-tauri/src/lib.rs']) {
      expect(flagged(path, line, { bridgeExists: true }), path).toBe(true);
    }
    // Only the marked line, and only the 0.5.0 name: the bridge never needed the dropped ones.
    expect(offending('scripts/install.sh', `${line}\nsay "Magpie installed."`, { bridgeExists: true })).toEqual([
      { line: 2, text: 'say "Magpie installed."', name: 'Magpie' },
    ]);
    expect(flagged('scripts/install.sh', `MAGPAD_APP=x # ${MARKER} the old bundle`, { bridgeExists: true })).toBe(true);

    // And the scan asks the tree whether the bridge is there, rather than taking it on trust.
    const root = tree({ 'scripts/install.sh': `${line}\n`, 'src-tauri/src/bridge_0_5_0.rs': '//! the bridge\n' });
    expect(scan(root)).toEqual([]);
    rmSync(join(root, 'src-tauri/src/bridge_0_5_0.rs'));
    expect(scan(root).map((h) => `${h.path}:${h.line}`)).toEqual(['scripts/install.sh:1']);
  });
});

describe('the built bundle', () => {
  it("reads a binary's printable runs as strings(1) does, tabs included, six bytes or more", () => {
    const bytes = Buffer.concat([Buffer.from('ab\0'), Buffer.from('abc\tdef'), Buffer.from([0x01, 0xe2]), Buffer.from('xyz12')]);
    expect(stringsOf(bytes)).toEqual(['abc\tdef']);
    expect(stringsOf(bytes, 2)).toEqual(['ab', 'abc\tdef', 'xyz12']);
  });

  // The web assets are embedded compressed, so the bundle's own strings show only what Rust and
  // Swift put there: a symbol, a literal, the signature's identifier. The bridge's literals and the
  // three frozen hash constants have to ship, and the linker lays literals back to back, so one
  // printable run often holds several and is a substring of none (pre-flight F1, F2).
  it("finds a former name in a built bundle's file names, Info.plist and binary strings, except the bridge's own literals and the frozen image tag", () => {
    const tag = 'magpie: a fixture image tag';
    const root = tree({
      'src-tauri/src/bridge_0_5_0.rs': [
        '//! The bridge. A "magpie-in-a-comment" is not a literal.',
        'pub const OLD_BUNDLE_ID: &str = "dev.magpie.app";',
        'pub const OLD_HISTORY: &str = "magpie.db";',
        "const QUOTE: char = '\"';",
        'const NOTE: &str = "no former name here";',
      ].join('\n'),
      [MIGRATIONS]: [
        'const MIGRATIONS: &[(u32, &str)] = &[(',
        '    13,',
        '    r#"',
        "    UPDATE notes SET body = replace(body, 'magpie://clip/', 'dibs://clip/');",
        '    "#,',
        ')];',
        'pub(super) const PRERELEASE_10: [(&str, &str); 0] = [',
        '];',
      ].join('\n'),
      'src-tauri/src/capture/pipeline.rs': `/// The tag, as bytes only.\n${byteConstant('IMAGE_PAIR_TAG', `${tag}\0`)}`,
      'src-tauri/src/capture/rebuild.rs':
        byteConstant('MEANING_DOMAIN', 'magpie fixture meaning 1\0') + byteConstant('RENDERING_DOMAIN', 'magpie fixture rendering 2\0'),
    });
    // The premise: the literals and the exceptions are read from the tree, not from a list.
    const literals = allowedLiterals(root);
    expect(literals).toEqual(
      expect.arrayContaining([
        'dev.magpie.app',
        'magpie.db',
        // After a char literal that is a quote: a lexer that took it for a string's start would be
        // inside out from here on.
        'no former name here',
        "UPDATE notes SET body = replace(body, 'magpie://clip/', 'dibs://clip/');",
      ]),
    );
    expect(literals.some((l) => l.includes('magpie-in-a-comment'))).toBe(false);
    expect(bundleExceptions(root)).toEqual([
      { text: tag, why: "the frozen image identity tag, the spec's own decision" },
      { text: 'magpie fixture meaning 1', why: expect.stringMatching(/meaning/) },
      { text: 'magpie fixture rendering 2', why: expect.stringMatching(/rendering/) },
    ]);

    const app = makeApp(join(scratch, 'apps'), { archs: [], sign: 'none', identifier: 'dev.magpie.app' });
    const exe = join(app, 'Contents', 'MacOS', 'Dibs');
    const binary = (...runs) => Buffer.concat([Buffer.from([0xcf, 0xfa, 0xed, 0xfe]), ...runs.map((r) => Buffer.from(`\0${r}\0`, 'latin1'))]);
    writeFileSync(exe, binary('_magpie_eventkit_access', 'dev.magpie.appmagpie.db', `x7${tag}`, 'magpie fixture meaning 1magpie fixture rendering 2'));
    put(app, 'Contents/Resources/magpie.icns', 'icon');
    // A framework's Info.plist in binary form: plutil reads it on a Mac, its strings are read elsewhere.
    put(app, 'Contents/Frameworks/Native.framework/Resources/Info.plist', Buffer.from('bplist00\x5eMagpieNative\x08\x0b', 'latin1'));

    const found = scanBundle(app, root);
    expect(found).toContainEqual({
      path: 'Dibs.app/Contents/Info.plist',
      text: '<key>CFBundleIdentifier</key><string>dev.magpie.app</string>',
      name: 'Magpie',
    });
    expect(found).toContainEqual({ path: 'Dibs.app/Contents/Resources/magpie.icns', text: 'Dibs.app/Contents/Resources/magpie.icns', name: 'Magpie' });
    expect(found.filter((h) => h.path.endsWith('Native.framework/Resources/Info.plist')).map((h) => h.name)).toEqual(['Magpie']);
    // The stray symbol is reported; the back-to-back literals, the tag and the domains are not.
    const inExe = () => scanBundle(app, root).filter((h) => h.path === 'Dibs.app/Contents/MacOS/Dibs');
    expect(inExe()).toEqual([{ path: 'Dibs.app/Contents/MacOS/Dibs', text: '_magpie_eventkit_access', name: 'Magpie' }]);

    // The same run with a stray `magpie` left between the literals once they are cut; and a stray
    // prefix right after one, which a cut that joined its two sides would hide behind the `7`.
    writeFileSync(exe, binary('dev.magpie.appmagpiemagpie.db', 'id7dev.magpie.appmp-row'));
    expect(inExe()).toEqual([
      { path: 'Dibs.app/Contents/MacOS/Dibs', text: 'magpie', name: 'Magpie' },
      { path: 'Dibs.app/Contents/MacOS/Dibs', text: 'mp-row', name: 'the mp- prefix' },
    ]);
  });

  // The signed 0.5.1 build at 9ba19df8 passed every identity and signature check and then failed
  // this scan on four runs of its x86_64 slice, and nowhere in its arm64 one. These are the bytes
  // around each, copied from that slice's disassembly at the address given. x86_64 code builds a
  // short literal in place: `movabs rax, imm64` holds eight of its bytes in the instruction, and the
  // run goes on into the next instruction's REX.W prefix ('H', 'I') as far as its opcode, 0x89.
  // Without the rule for that shape the release cannot pass; with a loose one, a stray name in the
  // same shape would ship.
  const hex = (...parts) => Buffer.from(parts.join('').replace(/\s/g, ''), 'hex');
  const ascii = (text) => Buffer.from(text, 'latin1').toString('hex');
  const BUILT = [
    // 0x1002c0dee: mov qword [rbp-0x48], 0; movabs rax, "magpie: "; mov [rbp-0x80], rax;
    // movabs rax, "a flavou"; mov [rbp-0x78], rax. The frozen image identity tag's first sixteen bytes.
    hex('48c745b800000000 48b8 6d61677069653a20 48894580 48b8 6120666c61766f75 48894588'),
    // 0x10031e0ae: the same, for "magpie t" "iff mean" "aning 1\0": rebuild.rs's meaning domain,
    // its tail stored overlapping at [rbp-0x72], so the third window starts at byte 14, not 16.
    hex('48c745b800000000 48b8 6d61677069652074 48894580 48b8 696666206d65616e 48894588 48b8 616e696e67203100 4889458e'),
    // 0x10031ed2e: "magpie t" "iff rend" "ering 2\0", the rendering domain, stored at [rbp-0x90].
    hex('48c745a800000000 48b8 6d61677069652074 48898570ffffff 48b8 6966662072656e64 48898578ffffff 48b8 6572696e67203200 48894580'),
    // 0x10091b4fe: mov r12, rax; movabs rax, "magpie.d"; mov [r12], rax; mov byte [r12+8], 'b'.
    // The bridge's `magpie.db`, nine bytes into a fresh allocation; the REX.W here is 0x49, 'I'.
    hex('4989c4 48b8 6d61677069652e64 49890424 41c644240862'),
  ];
  /** A bundle whose executable is `parts`, laid end to end as the linker would lay code. */
  const bundleOf = (...parts) => {
    const root = tree({ 'Dibs.app/Contents/MacOS/Dibs': Buffer.concat([Buffer.from([0xcf, 0xfa, 0xed, 0xfe]), ...parts]) });
    return join(root, 'Dibs.app');
  };
  const exeHits = (app, root = REPO) => scanBundle(app, root).filter((h) => h.path === 'Dibs.app/Contents/MacOS/Dibs');

  it("allows an allowed literal's eight bytes where x86_64 code carries them as a movabs immediate, as the 0.5.1 build at 9ba19df8 does four times", () => {
    const app = bundleOf(...BUILT);
    // The premise: these bytes hold exactly the four runs the gate stopped on, in its order.
    const named = stringsOf(readFileSync(join(app, 'Contents/MacOS/Dibs'))).filter((run) => REFUSED.some((r) => r.re.test(run)));
    expect(named).toEqual(['magpie: H', 'magpie tH', 'magpie tH', 'magpie.dI']);
    // Each is eight bytes of the real tree's allowed literals: the image tag, the two domains and
    // the bridge's history file. So the real build passes.
    expect(exeHits(app)).toEqual([]);
  });

  // The rule must be the encoding and nothing looser. A stray name eight bytes long in the very
  // same instruction is not a window of an allowed literal; a window in the data rather than after
  // a movabs opcode is not an immediate; a run longer than the window and one REX.W prefix holds
  // more than the encoding explains.
  it("refuses a former name in that shape when the eight bytes are not an allowed literal's, or are not an immediate, or run on past the next prefix", () => {
    for (const [bytes, text, name] of [
      [hex('48b8', ascii('magpie x'), '48894580'), 'magpie xH', 'Magpie'],
      [hex('48b8', ascii('magpad: '), '48894580'), 'magpad: H', 'Magpad'],
      [hex('48b8', ascii('MGPNEST2'), '49890424'), 'MGPNEST2I', 'MGPNEST'],
      [hex('48b8', ascii('mp-row: '), '48894580'), 'mp-row: H', 'the mp- prefix'],
      // The image tag's first eight bytes, then 'H', but laid in the data: no movabs before it.
      [hex('00', ascii('magpie: H'), '00'), 'magpie: H', 'Magpie'],
      // The same immediate, then two printable bytes ('H', 'c' as a movsxd would start).
      [hex('48b8', ascii('magpie: '), '4863c0'), 'magpie: Hc', 'Magpie'],
    ]) {
      expect(exeHits(bundleOf(bytes)), text).toEqual([{ path: 'Dibs.app/Contents/MacOS/Dibs', text, name }]);
    }
  });

  // An allowed window is allowed as itself, never as cover: a former name glued on after it is
  // reported, and the windows are the tree's own literals, so one the tree no longer has is not one.
  it('refuses an allowed window with another former name glued on, and a window of a literal the tree does not have', () => {
    expect(exeHits(bundleOf(hex('48b8', ascii('magpie.d'), ascii('magpad'), '00')))).toEqual([
      { path: 'Dibs.app/Contents/MacOS/Dibs', text: 'magpie.dmagpad', name: 'Magpie' },
    ]);
    expect(exeHits(bundleOf(hex('48b8', ascii('magpie: '), ascii('mp-row'), '00')))).toEqual([
      { path: 'Dibs.app/Contents/MacOS/Dibs', text: 'magpie: mp-row', name: 'Magpie' },
    ]);
    // A tree whose bridge says only `dev.magpie.app`: "v.magpie" is eight of its bytes, at any
    // offset, and is allowed; "magpie.d" is no longer anyone's, and is refused.
    const root = tree({
      'src-tauri/src/bridge_0_5_0.rs': 'pub const OLD_BUNDLE_ID: &str = "dev.magpie.app";\n',
      'src-tauri/src/capture/pipeline.rs': byteConstant('IMAGE_PAIR_TAG', 'magpie: a fixture image tag\0'),
      'src-tauri/src/capture/rebuild.rs':
        byteConstant('MEANING_DOMAIN', 'magpie fixture meaning 1\0') + byteConstant('RENDERING_DOMAIN', 'magpie fixture rendering 2\0'),
    });
    expect(exeHits(bundleOf(hex('48b8', ascii('v.magpie'), '48894580')), root)).toEqual([]);
    expect(exeHits(bundleOf(BUILT[3]), root)).toEqual([{ path: 'Dibs.app/Contents/MacOS/Dibs', text: 'magpie.dI', name: 'Magpie' }]);
  });

  // The three constants are read from their own bytes, so a later edit to one cannot leave the
  // check allowing the old text (pre-flight F1; the controller's ruling on rebuild.rs's domains).
  it('reads the three frozen constants and migration 13 from the real tree', () => {
    expect(bundleExceptions(REPO).map((e) => e.text.length)).toEqual([41, 21, 23]);
    for (const { text } of bundleExceptions(REPO)) {
      expect(REFUSED.some((r) => r.re.test(text)), 'the premise: each holds the earlier name').toBe(true);
    }
    const literals = allowedLiterals(REPO);
    expect(literals).toContain('dev.magpie.app');
    expect(literals).toContain("WHERE content LIKE '%magpie://%';");
  });
});

describe('the tree and the web assets', () => {
  it('walks a tree with no git — the archive the gates run in — skipping build output, and reading a binary by its name only', () => {
    const root = tree({
      'src/a.ts': 'ok\nconst x = "magpie";\n',
      'node_modules/dep/magpie.js': 'Magpie\n',
      'src-tauri/target/debug/x.txt': 'Magpie\n',
      'dist/assets/index.js': 'Magpie\n',
      'src-tauri/icons/icon.png': 'Magpie\n',
      'src-tauri/icons/magpie.png': 'png',
      'src/b.bin': Buffer.from([0x4d, 0x00, 0x6d, 0x61, 0x67, 0x70, 0x69, 0x65]),
    });
    expect(scan(root)).toEqual([
      { path: 'src-tauri/icons/magpie.png', line: 0, text: 'src-tauri/icons/magpie.png', name: 'Magpie' },
      { path: 'src/a.ts', line: 2, text: 'const x = "magpie";', name: 'Magpie' },
    ]);
  });

  // dist/ is build output, so the tree walk leaves it out; `--dir` is how release.sh reads it. A
  // dist/ inside a checkout is ignored by git, and asking git for its files lists none — a check
  // that passed every time.
  it('reads a dist folder as it reads a tree', () => {
    const root = tree({
      '.gitignore': 'dist\n',
      'dist/index.html': '<title>Dibs</title>\n',
      'dist/assets/index-abc.js': 'const a="Dibs";var b="var(--mp-accent)";\n',
      'dist/assets/magpie-logo.svg': '<svg/>\n',
    });
    expect(spawnSync('git', ['init', '-q'], { cwd: root }).status).toBe(0);
    expect(existsSync(join(root, '.git'))).toBe(true);
    const run = cli('--dir', join(root, 'dist'));
    expect(run.status).toBe(1);
    expect(run.stdout.trim().split('\n').sort()).toEqual([
      `${join(root, 'dist')}/assets/index-abc.js:1 [the mp- prefix]: const a="Dibs";var b="var(--mp-accent)";`,
      `${join(root, 'dist')}/assets/magpie-logo.svg:0 [Magpie]: ${join(root, 'dist')}/assets/magpie-logo.svg`,
    ]);
    const clean = tree({ 'dist/index.html': '<title>Dibs</title>\n' });
    const ok = cli('--dir', join(clean, 'dist'));
    expect([ok.status, ok.stdout.trim()]).toEqual([0, 'check-name: no stray former names.']);
  });

  // Step 3 of the plan's Task 11 reads the count as the last line of stdout and stderr in one pipe
  // (pre-flight F27). Into a pipe, stdout is written asynchronously: the count could overtake the
  // list, and exiting at once once cut the list short (3,485 lines found, about 2,960 printed).
  it('prints each hit as path:line [name]: text, then the count, last, into one pipe', () => {
    const root = tree({ 'src/many.ts': Array.from({ length: 4000 }, (_, i) => `const n${i} = "magpie";`).join('\n') });
    const piped = spawnSync('sh', ['-c', `"${process.execPath}" "${CHECK}" "${root}" 2>&1 | cat`], { encoding: 'utf8', maxBuffer: 1 << 26 });
    const lines = piped.stdout.trimEnd().split('\n');
    expect(lines[0]).toBe('src/many.ts:1 [Magpie]: const n0 = "magpie";');
    expect(lines.filter((l) => l.startsWith('src/many.ts:'))).toHaveLength(4000);
    expect(lines.at(-1)).toMatch(/^check-name: 4000 lines still use a former product name\. /);
    expect(cli(root).status).toBe(1);
  });
});
