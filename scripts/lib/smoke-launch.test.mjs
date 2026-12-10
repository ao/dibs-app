// @vitest-environment node
/**
 * `smoke_launch` (scripts/lib/smoke-launch.sh), run for real against stand-in apps.
 *
 * What it promises release.sh: the built app, unpacked from Dibs.zip into a scratch folder,
 * starts and reaches "clipboard capture started" in its log, and is then quit — with HOME pointed
 * at a scratch home, so the launch cannot migrate the owner's database, record their clipboard
 * into their history or touch their login item. And it refuses to launch at all while a copy of
 * the app is running: the running copy would take the launch as a request to hand over to this one.
 *
 * The stand-in apps are shell scripts in a bundle, each behaving one way. Each bundle is
 * `Dibs.app` and logs to `~/Library/Logs/Dibs/`, as the real one does. The scratch parent may
 * contain spaces, so every path smoke_launch builds still has to stay whole. Their executable
 * names are unique, and the names of earlier releases it also looks for are replaced by one no
 * process has, so the "is one running" check never targets the owner's copy. macOS only, as
 * release.sh is, except `running_copy_pid`'s own cases at the end, which replace `pgrep` and
 * `osascript` and so run anywhere.
 */
import { spawn, spawnSync } from 'node:child_process';
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, describe, expect, it, vi } from 'vitest';

vi.setConfig({ testTimeout: 30_000 });
const onMac = process.platform === 'darwin';
const lib = join(dirname(fileURLToPath(import.meta.url)), 'smoke-launch.sh');
const scratch = mkdtempSync(join(tmpdir(), 'smoke-launch-'));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

/** An executable name no process has, standing in for the default running name, `Dibs`, in every launch below. */
const NOBODY = `nob${process.pid % 100000}`;
let counter = 0;
/** A bundle whose executable is `body`, a bash script, named uniquely. */
function fakeApp(body) {
  // Short: macOS keeps 16 characters of a process name, and `pgrep -x` compares those.
  const exe = `smk${process.pid % 100000}x${counter++}`;
  const app = join(scratch, exe, 'Dibs.app');
  mkdirSync(join(app, 'Contents', 'MacOS'), { recursive: true });
  writeFileSync(
    join(app, 'Contents', 'Info.plist'),
    `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>CFBundleExecutable</key><string>${exe}</string></dict></plist>
`,
  );
  const path = join(app, 'Contents', 'MacOS', exe);
  writeFileSync(path, `#!/bin/bash\nlog="$HOME/Library/Logs/Dibs/dibs.log"\nmkdir -p "$(dirname "$log")"\n${body}\n`);
  chmodSync(path, 0o755);
  return { app, exe };
}

function smoke(app, env = {}) {
  const work = mkdtempSync(join(scratch, 'work-'));
  const result = spawnSync('bash', ['-c', `. "${lib}" && smoke_launch "$1" "$2"`, 'smoke', app, work], {
    encoding: 'utf8',
    // The names of a running copy it looks for are the stand-in's own and these, never the real
    // `Dibs`: the owner's copy may be running while this suite does.
    env: { ...process.env, DIBS_SMOKE_TIMEOUT: '5', DIBS_RUNNING_NAMES: NOBODY, ...env },
  });
  return { ...result, work };
}

const pgrep = (name) => spawnSync('pgrep', ['-x', name]).status === 0;
// A bash script's process is named `bash`, so a leftover stand-in app is found by its path.
const alive = (exe) => spawnSync('pgrep', ['-f', `/${exe}$`]).status === 0;

describe.skipIf(!onMac)('smoke_launch', () => {
  it('passes an app that starts capturing, quits it, and kept it out of the real home', () => {
    const { app, exe } = fakeApp(
      'echo "$HOME" > "$HOME/where"\necho "INFO dibs_lib: clipboard capture started" >> "$log"\nwhile :; do sleep 0.1; done',
    );
    const result = smoke(app);
    expect(result.stderr).toBe('');
    expect(result.status).toBe(0);
    expect(result.stdout).toMatch(/ok: .*clipboard capture started/);
    expect(alive(exe)).toBe(false);
    const where = readFileSync(join(result.work, 'home', 'where'), 'utf8').trim();
    expect(where).toBe(join(result.work, 'home'));
    expect(where.startsWith(homedir() + '/Library')).toBe(false);
  });

  it('fails an app that exits before capture starts, and shows its last words', () => {
    const { app } = fakeApp('echo "ERROR dibs_lib: the database is newer than this build" >> "$log"\nexit 3');
    const result = smoke(app);
    expect(result.status).toBe(1);
    expect(result.stderr).toMatch(/exited \(status 3\) before "clipboard capture started"/);
    expect(result.stderr).toMatch(/the database is newer than this build/);
  });

  it('fails an app that never says capture started, and does not leave it running', () => {
    const { app, exe } = fakeApp('echo "INFO dibs_lib: starting" >> "$log"\nwhile :; do sleep 0.1; done');
    const result = smoke(app, { DIBS_SMOKE_TIMEOUT: '2' });
    expect(result.status).toBe(1);
    expect(result.stderr).toMatch(/no "clipboard capture started" within 2 s/);
    expect(alive(exe)).toBe(false);
  });

  it('fails an app that panicked, even though capture started', () => {
    const { app } = fakeApp(
      'echo "INFO dibs_lib: clipboard capture started" >> "$log"\necho "ERROR dibs_lib: panicked at src/lib.rs:1: boom" >> "$log"\nwhile :; do sleep 0.1; done',
    );
    const result = smoke(app);
    expect(result.status).toBe(1);
    expect(result.stderr).toMatch(/panicked at src\/lib.rs:1: boom/);
  });

  it("does not let the caller's RUST_LOG hide the line it waits for", () => {
    // As the app does (diagnostics.rs): a RUST_LOG that parses replaces the shipped filter, and
    // RUST_LOG=warn drops the info line.
    const { app } = fakeApp(
      '[ -n "${RUST_LOG+set}" ] || echo "INFO dibs_lib: clipboard capture started" >> "$log"\nwhile :; do sleep 0.1; done',
    );
    const result = smoke(app, { RUST_LOG: 'warn', DIBS_SMOKE_TIMEOUT: '3' });
    expect(result.stderr).toBe('');
    expect(result.status).toBe(0);
  });

  // A Ctrl-C reaches the whole foreground process group; a non-interactive bash starts a
  // background job with SIGINT ignored, so the app would outlive the script that started it.
  for (const [how, signal] of [['Ctrl-C (SIGINT to the process group)', 'group'], ['SIGTERM to the script', 'SIGTERM']]) {
    it(`takes the app down with it when the release is stopped by ${how}`, async () => {
      const { app, exe } = fakeApp('while :; do sleep 0.1; done');
      const work = mkdtempSync(join(scratch, 'work-'));
      const caller = spawn('bash', ['-c', `. "${lib}" && smoke_launch "$1" "$2"`, 'smoke', app, work], {
        env: { ...process.env, DIBS_SMOKE_TIMEOUT: '60', DIBS_RUNNING_NAMES: NOBODY },
        stdio: 'ignore',
        detached: true,
      });
      const exited = new Promise((done) => caller.on('exit', done));
      try {
        await vi.waitFor(() => expect(alive(exe)).toBe(true), { timeout: 5_000 });
        if (signal === 'group') process.kill(-caller.pid, 'SIGINT');
        else caller.kill('SIGTERM');
        await exited;
        await vi.waitFor(() => expect(alive(exe)).toBe(false), { timeout: 5_000 });
      } finally {
        spawnSync('pkill', ['-KILL', '-f', `/${exe}$`]);
      }
    });
  }

  it('refuses to launch while a process of that name runs', async () => {
    const { app, exe } = fakeApp('echo launched > "$HOME/launched"\nexit 0');
    // A process named like the app's executable, standing in for a running copy of the app.
    const stand = join(scratch, 'bin', exe);
    mkdirSync(dirname(stand), { recursive: true });
    copyFileSync('/bin/sleep', stand);
    const running = spawn(stand, ['30'], { stdio: 'ignore' });
    try {
      await vi.waitFor(() => expect(pgrep(exe)).toBe(true));
      const result = smoke(app);
      expect(result.status).toBe(1);
      expect(result.stderr).toMatch(/is running \(pid \d+\)/);
      expect(existsSync(join(result.work, 'home', 'launched'))).toBe(false);
    } finally {
      running.kill('SIGKILL');
    }
  });

  it("refuses while a copy runs under a name in the running-names list that is not the candidate's own", async () => {
    // The regression: the guard asked only for the candidate's own name, so a running copy whose
    // executable is called something else went unseen, and the launch asked it over the shared
    // socket to hand over to a build in a scratch folder.
    const { app } = fakeApp('echo launched > "$HOME/launched"\nexit 0');
    const old = `old${process.pid % 100000}`;
    const stand = join(scratch, 'bin', old);
    mkdirSync(dirname(stand), { recursive: true });
    copyFileSync('/bin/sleep', stand);
    const running = spawn(stand, ['30'], { stdio: 'ignore' });
    try {
      await vi.waitFor(() => expect(pgrep(old)).toBe(true));
      const result = smoke(app, { DIBS_RUNNING_NAMES: `${NOBODY} ${old}` });
      expect(result.status).toBe(1);
      expect(result.stderr).toMatch(/a copy of Dibs is running \(pid \d+\)/);
      expect(existsSync(join(result.work, 'home', 'launched'))).toBe(false);
    } finally {
      running.kill('SIGKILL');
    }
  });
});

/**
 * `running_copy_pid` itself, with `pgrep` and `osascript` replaced by stand-ins on PATH, so it
 * runs anywhere bash does and never sees the owner's real copy.
 */
describe('running_copy_pid', () => {
  /** Runs it with stand-ins: `pgrep -x <name>` answers 4242 for `names`; osascript prints `asked`. */
  function find({ names = [], asked = null, id = '', args = [], env = {} }) {
    const bin = mkdtempSync(join(scratch, 'bin-'));
    const answers = names.map((n) => `[ "$2" = '${n}' ] && { echo 4242; exit 0; }`).join('\n');
    writeFileSync(join(bin, 'pgrep'), `#!/bin/bash\n${answers}\nexit 1\n`);
    writeFileSync(join(bin, 'osascript'), asked === null ? '#!/bin/bash\nexit 1\n' : `#!/bin/bash\necho ${asked}\n`);
    chmodSync(join(bin, 'pgrep'), 0o755);
    chmodSync(join(bin, 'osascript'), 0o755);
    const environment = { ...process.env, PATH: `${bin}:${process.env.PATH}` };
    delete environment.DIBS_RUNNING_NAMES;
    Object.assign(environment, env);
    return spawnSync('bash', ['-c', `. "${lib}" && running_copy_pid "$@"`, 'find', id, ...args], {
      encoding: 'utf8',
      env: environment,
    });
  }

  it('looks for `Dibs` alone when no names are given, so a process of any other name is not a running copy', () => {
    // 0.5.0's executable is also `Dibs`, so a running 0.5.0 is still refused (the next test);
    // that the default is the one name is what this holds, because the list used to carry the
    // name of an executable no release since 0.5.0 has.
    const result = find({ names: ['someone-elses-process'] });
    expect(result.status).toBe(1);
    expect(result.stdout).toBe('');
  });

  it('finds a 0.5.0 copy by its executable name `Dibs` when no names are given', () => {
    const result = find({ names: ['Dibs'] });
    expect(result.status).toBe(0);
    expect(result.stdout.trim()).toBe('4242');
  });

  it('finds a copy by bundle id even when no executable name matches', () => {
    const result = find({ id: 'com.ataiva.dibs', asked: 777, args: ['nothing-runs-this'] });
    expect(result.status).toBe(0);
    expect(result.stdout.trim()).toBe('777');
  });

  it('still looks by name when AppKit cannot be asked', () => {
    const result = find({ id: 'com.ataiva.dibs', asked: null, names: ['Dibs'] });
    expect(result.stdout.trim()).toBe('4242');
  });

  it('says nothing runs when neither AppKit nor any name finds one', () => {
    const result = find({ id: 'com.ataiva.dibs', asked: "''" });
    expect(result.status).toBe(1);
    expect(result.stdout).toBe('');
  });
});
