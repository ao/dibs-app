#!/usr/bin/env node
/**
 * weak-links.mjs — fail a binary that links a too-new framework strongly.
 *
 *   otool -arch all -l "Dibs.app/Contents/MacOS/Dibs" | node scripts/lib/weak-links.mjs - FoundationModels Translation
 *
 * Dibs's minimum macOS is 13 (`bundle.macOS.minimumSystemVersion`). FoundationModels (macOS 26)
 * and Translation (macOS 15) are newer, so they have to be LC_LOAD_WEAK_DYLIB: dyld refuses to
 * start a binary whose LC_LOAD_DYLIB names a framework that is not on the Mac, before any of
 * the app's code runs. A weak link resolves to null instead, which the Swift bridge checks.
 *
 * otool starts each slice with the binary's path. A caller may keep the app below a folder whose
 * name has spaces, so headers are matched to the end of the line rather than on non-space text.
 *
 * The check is inactive — it says so and passes — until a framework is linked at all, which is the
 * case before the 0.3.0 bridge lands. Exit 1 on a strong link, 2 on unreadable input.
 */
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const ARCH_HEADER = /^(.*) \(architecture (\S+)\):$/;
const THIN_HEADER = /^(\/\S.*):$/;

/** { slices: [{ arch, links: { fw: 'weak'|'strong'|'absent' } }], active, problems } */
export function checkWeakLinks(text, frameworks) {
  const slices = [];
  let current = null;
  let cmd = null;
  let sawCommand = false;
  const open = (arch) => {
    current = { arch, links: Object.fromEntries(frameworks.map((fw) => [fw, 'absent'])) };
    slices.push(current);
  };
  for (const line of text.split('\n')) {
    let m;
    if ((m = ARCH_HEADER.exec(line))) {
      open(m[2]);
      continue;
    }
    if (current === null && THIN_HEADER.test(line)) {
      open('only');
      continue;
    }
    if ((m = /^\s+cmd (\S+)$/.exec(line))) {
      cmd = m[1];
      sawCommand = true;
      continue;
    }
    if ((m = /^\s+name (\S+) \(offset \d+\)$/.exec(line)) && current !== null && cmd !== null) {
      for (const fw of frameworks) {
        // The framework's own directory, so `MyTranslation.framework` is not `Translation`.
        if (!m[1].split('/').includes(`${fw}.framework`)) continue;
        const kind = cmd === 'LC_LOAD_WEAK_DYLIB' ? 'weak' : 'strong';
        // One strong load command anywhere in the slice is enough to stop dyld.
        if (current.links[fw] !== 'strong') current.links[fw] = kind;
        if (kind === 'strong') current.strongCmd = { ...(current.strongCmd ?? {}), [fw]: cmd };
      }
    }
  }
  if (!sawCommand || slices.length === 0) return { slices: [], active: false, problems: ['no load commands in the otool output'] };
  const problems = [];
  for (const slice of slices) {
    for (const fw of frameworks) {
      if (slice.links[fw] === 'strong') {
        problems.push(
          `${slice.arch}: ${fw} is linked strongly (${slice.strongCmd[fw]}); macOS before it existed would refuse to launch Dibs`,
        );
      }
    }
  }
  const active = slices.some((slice) => frameworks.some((fw) => slice.links[fw] !== 'absent'));
  return { slices: slices.map(({ arch, links }) => ({ arch, links })), active, problems };
}

function main([file, ...frameworks]) {
  if (!file || frameworks.length === 0) {
    console.error('usage: weak-links.mjs OTOOL_OUTPUT|- FRAMEWORK...');
    return 2;
  }
  const result = checkWeakLinks(readFileSync(file === '-' ? 0 : file, 'utf8'), frameworks);
  if (result.slices.length === 0) {
    console.error(`weak-links: ${result.problems.join('; ')}`);
    return 2;
  }
  if (!result.active) {
    console.log(`ok: weak links — inactive: none of ${frameworks.join(', ')} is linked yet`);
    return 0;
  }
  for (const slice of result.slices) {
    console.log(`  ${slice.arch}: ${frameworks.map((fw) => `${fw} ${slice.links[fw]}`).join(', ')}`);
  }
  for (const problem of result.problems) console.error(`FAIL: ${problem}`);
  if (result.problems.length === 0) console.log(`ok: weak links — ${frameworks.join(', ')} weak wherever linked`);
  return result.problems.length === 0 ? 0 : 1;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) process.exit(main(process.argv.slice(2)));
