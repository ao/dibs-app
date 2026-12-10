// @vitest-environment node
/**
 * `scripts/lib/weak-links.mjs`: a framework newer than Dibs's minimum macOS (13) has to be
 * weak-linked, or dyld refuses to start the app on every Mac without it — before a line of
 * it runs, so no log, no crash report, just an icon that bounces once. FoundationModels and
 * Translation (the 0.3.0 Swift bridge) are the two. The check reads `otool -arch all -l`.
 *
 * Synthetic output first, then — on macOS — real Mach-Os linked each way, so the parser is
 * checked against what otool actually prints.
 */
import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, describe, expect, it } from 'vitest';
import { checkWeakLinks } from './weak-links.mjs';

const block = (index, cmd, name) =>
  `Load command ${index}\n          cmd ${cmd}\n      cmdsize 88\n         name ${name} (offset 24)\n   time stamp 2 Thu Jan  1 01:00:02 1970\n      current version 1.0.0\ncompatibility version 1.0.0\n`;
const FOUNDATION = '/System/Library/Frameworks/Foundation.framework/Versions/C/Foundation';
const TRANSLATION = '/System/Library/Frameworks/Translation.framework/Versions/A/Translation';
const MODELS = '/System/Library/Frameworks/FoundationModels.framework/Versions/A/FoundationModels';
const slice = (arch, commands) =>
  `/x/Dibs (architecture ${arch}):\n` + commands.map(([cmd, name], i) => block(i, cmd, name)).join('');
const FRAMEWORKS = ['FoundationModels', 'Translation'];

describe('checkWeakLinks', () => {
  it('passes weak links in every slice', () => {
    const text = ['arm64', 'x86_64']
      .map((arch) => slice(arch, [['LC_LOAD_DYLIB', FOUNDATION], ['LC_LOAD_WEAK_DYLIB', TRANSLATION], ['LC_LOAD_WEAK_DYLIB', MODELS]]))
      .join('');
    const result = checkWeakLinks(text, FRAMEWORKS);
    expect(result.problems).toEqual([]);
    expect(result.active).toBe(true);
    expect(result.slices).toEqual([
      { arch: 'arm64', links: { FoundationModels: 'weak', Translation: 'weak' } },
      { arch: 'x86_64', links: { FoundationModels: 'weak', Translation: 'weak' } },
    ]);
  });

  it('fails a strong link, naming the slice and the framework', () => {
    const text =
      slice('arm64', [['LC_LOAD_WEAK_DYLIB', TRANSLATION], ['LC_LOAD_DYLIB', MODELS]]) +
      slice('x86_64', [['LC_LOAD_WEAK_DYLIB', TRANSLATION], ['LC_LOAD_WEAK_DYLIB', MODELS]]);
    expect(checkWeakLinks(text, FRAMEWORKS).problems).toEqual([
      'arm64: FoundationModels is linked strongly (LC_LOAD_DYLIB); macOS before it existed would refuse to launch Dibs',
    ]);
  });

  it('is inactive, and passes, while neither framework is linked', () => {
    const result = checkWeakLinks(slice('arm64', [['LC_LOAD_DYLIB', FOUNDATION]]), FRAMEWORKS);
    expect(result.problems).toEqual([]);
    expect(result.active).toBe(false);
  });

  it('reads a thin binary, whose header names no architecture', () => {
    const text = `/x/Dibs:\n${block(0, 'LC_LOAD_DYLIB', TRANSLATION)}`;
    const result = checkWeakLinks(text, ['Translation']);
    expect(result.slices).toEqual([{ arch: 'only', links: { Translation: 'strong' } }]);
    expect(result.problems).toHaveLength(1);
  });

  it('reads a binary below a folder whose name has a space, as release.sh may hand it one', () => {
    // A release output directory may contain spaces. otool begins each slice with that full path;
    // a header matched on non-spaces would miss both slices, and with them every load command.
    const exe = '/private/var/folders/x/release output/Dibs.app/Contents/MacOS/Dibs';
    const universal =
      `${exe} (architecture arm64):\n${block(0, 'LC_LOAD_DYLIB', MODELS)}` +
      `${exe} (architecture x86_64):\n${block(0, 'LC_LOAD_WEAK_DYLIB', MODELS)}`;
    const result = checkWeakLinks(universal, ['FoundationModels']);
    expect(result.slices).toEqual([
      { arch: 'arm64', links: { FoundationModels: 'strong' } },
      { arch: 'x86_64', links: { FoundationModels: 'weak' } },
    ]);
    expect(result.problems).toHaveLength(1);
    const thin = checkWeakLinks(`${exe}:\n${block(0, 'LC_LOAD_DYLIB', TRANSLATION)}`, ['Translation']);
    expect(thin.slices).toEqual([{ arch: 'only', links: { Translation: 'strong' } }]);
  });

  it('does not take a framework whose name merely ends the same way', () => {
    const lookalike = '/System/Library/Frameworks/MyTranslation.framework/Versions/A/MyTranslation';
    expect(checkWeakLinks(slice('arm64', [['LC_LOAD_DYLIB', lookalike]]), ['Translation']).active).toBe(false);
  });

  it('refuses output that is not otool -l at all', () => {
    expect(checkWeakLinks('otool: error: no such file', FRAMEWORKS).problems).toEqual([
      'no load commands in the otool output',
    ]);
  });
});

const sdk = process.platform === 'darwin' ? spawnSync('xcrun', ['--show-sdk-path'], { encoding: 'utf8' }).stdout.trim() : '';
const haveFrameworks = FRAMEWORKS.every((fw) => sdk !== '' && existsSync(join(sdk, 'System/Library/Frameworks', `${fw}.framework`)));

describe.skipIf(!haveFrameworks)('checkWeakLinks, on Mach-Os the linker made', () => {
  const scratch = mkdtempSync(join(tmpdir(), 'weak-links-'));
  afterAll(() => rmSync(scratch, { recursive: true, force: true }));
  const source = join(scratch, 'main.c');
  writeFileSync(source, 'int main(void) { return 0; }\n');
  const link = (name, flag) => {
    const out = join(scratch, name);
    const built = spawnSync('cc', [source, '-o', out, '-arch', 'arm64', '-arch', 'x86_64', '-framework', 'Foundation',
      ...FRAMEWORKS.flatMap((fw) => [flag, fw])], { encoding: 'utf8' });
    if (built.status !== 0) throw new Error(built.stderr);
    return spawnSync('otool', ['-arch', 'all', '-l', out], { encoding: 'utf8' }).stdout;
  };

  it('passes -weak_framework in both slices', () => {
    const result = checkWeakLinks(link('weak', '-weak_framework'), FRAMEWORKS);
    expect(result.problems).toEqual([]);
    expect(result.slices.map((s) => s.arch).sort()).toEqual(['arm64', 'x86_64']);
    expect(result.active).toBe(true);
  });

  it('fails -framework, once per framework per slice', () => {
    expect(checkWeakLinks(link('strong', '-framework'), FRAMEWORKS).problems).toHaveLength(4);
  });
});
