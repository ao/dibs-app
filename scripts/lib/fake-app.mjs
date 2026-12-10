// Test support for the scripts' tests: a minimal Dibs.app around a real Mach-O.
//
// Real rather than mocked because what the tests check is `codesign`, `lipo`, `ditto` and the
// installer's own refusals, and a stand-in for any of those would test the stand-in. macOS only;
// the callers skip themselves elsewhere.
import { spawnSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

/** Run a tool to completion; its stdout, or a throw carrying its stderr. */
export function run(cmd, args, options = {}) {
  const result = spawnSync(cmd, args, { encoding: 'utf8', ...options });
  if (result.status !== 0) throw new Error(`${cmd} ${args.join(' ')}: ${result.stderr}`);
  return result.stdout;
}

// One home for the bundle id: tauri.conf.json's, not a second spelling that could drift from it.
const APP_ID = JSON.parse(
  readFileSync(join(dirname(fileURLToPath(import.meta.url)), '..', '..', 'src-tauri', 'tauri.conf.json'), 'utf8'),
).identifier;

let counter = 0;

/**
 * `<scratch>/case-N/<name>`, built and signed. `sign` is `'adhoc'`, `'none'`, or the name of a
 * code-signing identity in the login keychain. `name` is the bundle's file name, by default
 * `Dibs.app`, the name Tauri gives the bundle; `identifier` is by default the app's bundle id,
 * tauri.conf.json's.
 */
export function makeApp(
  scratch,
  { archs = ['x86_64', 'arm64'], version = '0.2.0', identifier = APP_ID, sign = 'adhoc', name = 'Dibs.app' } = {},
) {
  const app = join(scratch, `case-${counter++}`, name);
  mkdirSync(join(app, 'Contents', 'MacOS'), { recursive: true });
  mkdirSync(join(app, 'Contents', 'Resources'), { recursive: true });
  // From a file, not stdin: clang reads stdin once, so a two-architecture build from `-` links
  // the second slice from nothing and fails with "undefined symbol _main".
  const source = join(scratch, 'main.c');
  writeFileSync(source, 'int main(void) { return 0; }\n');
  run('cc', [source, '-o', join(app, 'Contents', 'MacOS', 'Dibs'), ...archs.flatMap((a) => ['-arch', a])]);
  writeFileSync(
    join(app, 'Contents', 'Info.plist'),
    `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>Dibs</string>
<key>CFBundleIdentifier</key><string>${identifier}</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>${version}</string>
<key>CFBundleVersion</key><string>${version}</string>
</dict></plist>
`,
  );
  writeFileSync(join(app, 'Contents', 'Resources', 'note.txt'), 'a resource the signature seals\n');
  if (sign === 'adhoc') run('codesign', ['--force', '--sign', '-', app]);
  else if (sign !== 'none') run('codesign', ['--force', '--sign', sign, app]);
  return app;
}
