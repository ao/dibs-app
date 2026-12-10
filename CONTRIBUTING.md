# Contributing to Dibs

Thank you for looking. Dibs is a macOS clipboard manager, app launcher, notes tool and AI client
on one Rust core (Tauri 2, React, SQLite). This page is how to build it, test it and send a change.

## Before you start

[`AGENTS.md`](AGENTS.md) is the contract, for people and coding agents alike. Read its §1 (the nine
non-negotiables) and §2 (the conventions) before you write anything: they exist because breaking each
one has already cost something, and a change that breaks one is sent back however good it is
otherwise. A security problem is not an issue: [SECURITY.md](SECURITY.md) says how to report one.

## Building and running

**`./run.sh`** lists the three ways to run this and picks the flags for you — it warns when
another app is holding our hotkey, says which mode cannot test paste-back, and runs the gates
in the right order. The npm scripts below are what it calls; use them directly when you already
know which one you want.

Two things it now does that the npm scripts do not, both of them answers to *"I don't see the
new version running"*:

- **`dev` and `signed` stop the instance already running before they launch.** `open` on a
  replaced bundle used to start a *second* copy of Dibs rather than reactivating the first,
  and the old one kept the global chord — so the chord gave you the build you were trying to
  replace. The app
  now refuses to run twice (`tauri-plugin-single-instance`): a second launch hands off to the
  running copy, which **relaunches into the launched bundle** when it is a different build, and
  just shows its window when it is the same one (`src-tauri/src/instance.rs`). A bare
  `target/debug/dibs` cannot be handed to — `tauri dev` owns its lifetime — so under `dev` the
  new build exits and the old one stays; that is why the script still stops it first. The stop
  is graceful: a quit request addressed to that process, then SIGTERM, each with a six-second
  deadline. It never sends SIGKILL; if the app survives both it says so, prints the `kill -9` for
  you to decide on, and **does not launch**, because launching on top of it recreates the exact
  bug. `signed` **builds before it stops** — see below, and that order is load-bearing.
- **`signed` prints what it launched** — whether the bundle carries a build identity, the commit,
  the build time, the first 16 hex of the executable's SHA-256, the signing authority, and the new
  process's age. If `up` reads minutes rather than seconds, you are looking at an old build.
  `./run.sh bundle` prints the same facts without building anything.

  **It does not print a build number, and that is deliberate.** The number lives in two
  unconnected places: `src-tauri/build.rs` bakes one value into each binary, and separately keeps a
  running value in `src-tauri/target/.dibs-build-number`. The file is not a count of builds and
  nothing should call it one — *every* cargo invocation that compiles the crate moves it, including
  `cargo clippy`, which produces no binary at all, and `npm run check:contracts`, which runs cargo
  three times. So the file's value and the bundle's baked value agree only until the next cargo run
  of any kind. Printing the file next to the bundle's own facts is how the terminal ends up
  confidently describing a build nobody is running: measured here, the file said **8** at 14:22
  while the bundle you were actually running was built at **13:44** and contained no build-identity
  strings at all — and over the next hour it kept climbing, **9**, then **14**, then **16**, without
  that bundle changing once.
  What `./run.sh bundle` reports instead is read out of that bundle's binary —
  either *"this bundle carries no build identity"*, which is true and useful, or that it has one and
  the app is the thing to ask. The app's own About panel is the only honest source for the number.
  There is a third answer, *"CANNOT TELL — the check itself is broken"*, because a probe that can
  only ever say *absent* is one you cannot distinguish from a broken one: it looks for a string that
  must be in any Dibs binary in the same breath, and says so when that is missing too.

**The log is `~/Library/Logs/Dibs/dibs.log`** — what the terminal would have shown, written
by every launch however it was started, capped at 4 MiB and rolled to `dibs.1.log` and
`dibs.2.log`. A panic writes its location, a backtrace and the build identity there, with any
quoted value in the message redacted. The About panel (the footer's *About*) names the file and
reveals it in Finder. To watch that work, start a debug build (which the signed bundle is) with
`DIBS_PANIC_ON_START=1`: one thread panics, the app carries on, and the report is in the log.

```bash
./run.sh              # the mode list
./run.sh web          # UI only, fixtures, hot reload
./run.sh signed       # full rebuild, stable signature — paste-back works here
./run.sh bundle       # which build is on disk, and is it running?
./run.sh gates        # the five gates plus the browser tier

npm install

# UI work — no Rust, no permissions, 999 fixture clips, hot reload.
# This is how most frontend work should happen.
npm run dev:web                      # ?mode=ask opens the hub in Ask;
                                     # ?surface=ask renders Ask standalone (a dev route).
                                     # Ask AI ships off here too: turn it on in
                                     # Settings → Ask before sending anything

# The real app
npm run tauri dev

# Everything green?
npm run check                        # tsc + vitest + cargo test
```

**`./run.sh signed` rebuilds from scratch, and that costs about 2m30s against about 11–21s
incremental.** What "from scratch" means here is `cargo clean -p dibs` — every artifact of
Dibs's own crate, keeping the dependencies. It is deliberately *not* a bare `cargo clean`: in a
worktree `src-tauri/target` is a symlink into the main checkout, and `cargo clean` deletes the
*link*, after which the next build recompiles roughly 29 GB of dependencies into a private target
directory. The frontend bundle is full either way — `tauri build` runs `npm run build` on every
invocation and `vite build` empties `dist/` itself — so none of that 2m30s is the frontend.

**It builds first and stops the old instance afterwards, and the order is the point.** The other way
round — stop, then compile for two and a half minutes — leaves you with no clipboard manager for
the whole build, and capture has no catch-up: anything you copy in that window is gone for good.
Nor is there anything to go back to if the compile fails. So `signed` runs the expensive pass while
the old instance is still capturing, stops it only once that has succeeded, and then signs and
launches. A build that fails never reaches the stop. The cost is that the bundle is built twice,
the second pass being a re-link rather than a recompile, because `npm run dev:signed` is
build + sign + launch in one piece and `run.sh` does not reimplement its signing-identity flow.
The remaining window is that second pass, not the full build — smaller, and `run.sh` says out loud
which order it is using rather than leaving you to assume. If it stops the old instance and then
cannot launch, it tells you so and gives you the `open` command to get a running app back.

```bash
DIBS_FAST=1 ./run.sh signed    # incremental cargo build instead: ~11–21s
```

`DIBS_FAST=1` skips only the recompile. It still rebuilds the frontend in full and it still
stops the old instance. Two costs worth knowing before you pick: the full rebuild also clears the
crate's *test* artifacts, so the next `./run.sh gates` or `./run.sh check` pays for them once; and
`DIBS_FAST=1` is the wrong choice at the moment you are about to believe a Rust change works.

`npm run check` is three of the five gates. The other two, and the mandatory `-j 2` /
`--maxWorkers=2` on a memory-starved machine, are in [`AGENTS.md`](AGENTS.md) §4.

```bash
# Prove the panel still does not steal focus. Needs your desktop; it cannot run headless.
npm run verify:gate
```

### Three things that will waste your afternoon if you do not know them

**1. Paste-back cannot be tested under `tauri dev`.** macOS grants Accessibility
per *code signature*, and every rebuild produces a new one — so the grant goes
stale and paste-back silently stops working. Use a stable signing identity:

```bash
npm run dev:signed        # tells you how to create the identity if missing
```

**2. Quit Maccy first.** Hotkey registration is first-come-first-served and Maccy
owns `⌘⇧C`, so Dibs's request for it is refused while Maccy runs. Launch
continues and the conflict banner says so — but the chord will not be yours until
you quit Maccy or rebind `hotkey.surface.clipboard`.

**3. A rebuild does not replace the copy of Dibs that is already running.** `open` on a
bundle that changed on disk launches a *second* process, and the first one keeps
the global chord — so the chord opens the build you just replaced, with the bug
still in it. Measured on 2026-10-06: a 9h43m-old instance and a 1m-old one, same
bundle path. `./run.sh dev` and `./run.sh signed` now stop the old one first; if
you launch with the npm scripts directly, that is yours to do. `./run.sh bundle`
tells you what is running and how old it is.

Other sharp edges:

```bash
# Real-pasteboard tests need serial execution — there is one system pasteboard,
# so parallel runs silently drop tests.
cd src-tauri && cargo test platform -- --ignored --test-threads=1

# Re-test the first-run permission prompt
tccutil reset Accessibility com.ataiva.dibs
```

## The gates

A change is ready when the five commands in [`AGENTS.md`](AGENTS.md) §4 pass: clippy with warnings as
errors, the Rust tests, the type check, the front-end tests and the generated-contracts check. They
are listed there and only there, so that they cannot go stale here. `./run.sh gates` runs them, and
CI runs them on every push and pull request.

## Signing your own builds

Paste-back needs a stable code signature: macOS grants Accessibility per signature, so an unsigned
or ad-hoc build loses the grant at every rebuild. Make a self-signed code-signing identity of your
own in Keychain Access, with a name of your own, and pass it to the signed build:

```bash
DIBS_SIGN_IDENTITY="Your Name Code Signing" npm run dev:signed
```

`scripts/dev-bundle.sh` explains the rest. Never name your identity *Dibs Signing*, and do not run
`scripts/mint-signing-identity.sh`, which mints one by that name: it is the release certificate's
name. Releases are told apart by the certificate's fingerprint (SECURITY.md), but people read the
name first, and a build of yours should never look like a release.

## Commits and tests

- One change per commit, in the house style: `fix(area): a sentence saying what is now true`, and a
  body that says why.
- A test's name is a sentence saying what behaviour it holds, and its comment says what regression it
  catches (AGENTS.md §2). Write it first, and see it fail before the fix makes it pass.
- A document your change makes wrong is fixed in the same commit.

## Licence of contributions

Dibs is licensed GPL-3.0-or-later ([LICENSE](LICENSE)). A contribution is made under the same
licence — what comes in goes out on the same terms. No CLA: there is no contributor licence
agreement to sign, and nobody can relicense your work without you.

## Maintainer tooling you will not have

Some scripts in this tree are the maintainer's own and need things you do not have: the EC2 build
farm that `scripts/release-gate.sh` drives, its recorded baselines, and the release certificate and
update key that `scripts/release.sh` and `scripts/mint-signing-identity.sh` use. None of them is
needed to build, test or send a change: the gates run on any machine with the toolchain in
AGENTS.md §5 — Linux included, with Tauri's Linux prerequisites, though only a Mac runs the app.
