//! Build-time identity: a number that moves whenever a new binary is made, the commit
//! it came from, whether that commit was the whole truth, and when.
//!
//! And, for a macOS target only, the Swift bridge (`swift/DibsNative/`), compiled per
//! architecture and linked weakly — see `compile_swift_bridge`, which is independent of
//! everything below.
//!
//! ## Why this file is not three lines
//!
//! The user rebuilt twice and said *"i dont see the new version running"*. They were
//! not wrong to be unsure: the only number the app could show was
//! `tauri.conf.json`'s `0.1.0`, which has been identical in every build ever made. A
//! version that cannot change is not a version, it is a logo.
//!
//! So four facts are emitted here, and each answers a different question:
//!
//! | fact | answers |
//! |---|---|
//! | `DIBS_BUILD_NUMBER` | *did my rebuild actually land?* — it moves whenever the binary is rebuilt from a changed input, and every bundle is |
//! | `DIBS_BUILD_COMMIT` | *which code is this?* |
//! | `DIBS_BUILD_DIRTY` | *…and was that commit the whole truth?* Most builds here are made over uncommitted work, so a sha on its own is a confident lie |
//! | `DIBS_BUILT_AT` | the one a human actually compares against "I pressed build a minute ago" |
//!
//! They are emitted as **facts, not as a sentence.** The sentence is assembled in
//! `src/ipc/ipc::commands::app_info`, in one place, so there is exactly one format
//! and the webview is never a second author of a version string.
//!
//! ## When this script runs, which is when the identity moves
//!
//! **Cargo does not re-run a build script just because you ran cargo.** A script that
//! emits no `rerun-if-*` directive at all is re-run when any file in the package
//! changes; a script that emits one is re-run *only* on what it names — and
//! `tauri_build::build()` emits several. So a script that named nothing of its own
//! would run once, bake build 1 into the binary, and then stay silent while the
//! binary was rebuilt for ever. The app would display a stale identity **with total
//! confidence**, which is worse than displaying none: the user stops trusting the one
//! instrument they had for this exact question.
//!
//! Measured, on cargo 1.96.0, in a scratch crate naming nothing of its own:
//!
//! ```text
//! build 4  Compiling rerun-probe           number=4
//! build 5  Finished in 0.00s               number=4   <- script never ran
//! build 6  Finished in 0.00s               number=4
//! ```
//!
//! **The first fix re-ran this script on every invocation**: it named a sentinel in
//! `OUT_DIR` and deleted it on every run, and cargo treats a named path it cannot
//! stat as changed. That was honest, and it was expensive. A moved `rustc-env`
//! recompiles the crate, so every `cargo build`, `cargo test` and `cargo clippy`
//! recompiled and relinked `dibs` when nothing had changed: 29 s for a `cargo build`
//! and 48 s for a `cargo test --no-run` on the EC2 builder, 75 s and 212 s on the Mac
//! (`docs/superpowers/build-speed-2026-10-28.md`), several times in every gate run.
//!
//! **So the script names what the binary is made of** (`name_the_inputs`), and cargo
//! re-runs it when one of those changes and at no other time:
//!
//! | named | because |
//! |---|---|
//! | `src/` | every line of the app. Cargo scans a named directory for any newer file |
//! | `Cargo.toml`, `Cargo.lock` | the dependencies, features and profiles every unit is built with |
//! | `icons/`, `Info.plist` | `generate_context!` compiles in copies it caches in `OUT_DIR`, so rustc never sees the originals |
//! | `frontendDist`, when it is embedded | `tauri build` compiles the frontend into the binary; a plain `cargo` command does not |
//! | `swift/DibsNative/`, `swiftc`, the SDK | linked in, never compiled by rustc (`compile_swift_bridge`) |
//! | git's `HEAD`, the branch's ref and reflog | a commit or a checkout changes `DIBS_BUILD_COMMIT` without touching a source |
//! | `tauri.conf.json`, `capabilities/`, `TAURI_CONFIG` | named by `tauri_build::build()` itself |
//!
//! and `build.rs`, which cargo recompiles, and so re-runs, whenever it changes.
//!
//! What that promises:
//!
//! - **A command that changes nothing does nothing.** The script does not run, the
//!   crate is `Fresh`, and the binary is the binary it was, still carrying the
//!   identity that is true of it.
//! - **A binary rebuilt from a changed input carries a new identity**, because the
//!   changed input re-runs the script and every run claims a new number. The
//!   dangerous direction is a file rustc compiles from that is not named here: it
//!   would make a new binary under the old number. `tests/build_identity.rs` reads
//!   rustc's own dep-info for the app's library and fails on any file it lists that
//!   is not named, and on any named path that does not exist, which would bring back
//!   the re-run on every invocation.
//! - **Another checkout gets its own.** Worktrees here share target directories, where
//!   cargo gives every checkout of this package one build-script unit. The names are
//!   absolute, so a different checkout is a different list of names, and cargo re-runs
//!   the script for it (`rerun_if_changed` says what happened when they were not).
//! - **Every bundle gets a new number.** `tauri build` runs `beforeBuildCommand`,
//!   which rewrites `dist/`, which the bundled binary embeds. So `./run.sh signed`,
//!   `npm run dev:signed` and `release.sh` re-run this script every time, whether or
//!   not a Rust file changed.
//!
//! **Whether the tree is dirty is not an input, deliberately.** An edit outside the
//! inputs — a doc, a test, the frontend under a plain `cargo` build — dirties the tree
//! without changing the binary, and `DIBS_BUILD_DIRTY` goes on saying what was true
//! when this binary was built, which is the question it answers. Naming `.git/index`
//! to follow it would re-run the script, and recompile the crate, after every
//! `git add` and most `git status`es.
//!
//! ## Where the build number lives, and why it is shared
//!
//! `target/.dibs-build-number` — untracked by construction, because `.gitignore`
//! holds a bare `src-tauri/target` (no trailing slash, so it matches the *symlink*
//! this worktree has there). A tracked file would put a one-line diff in every commit
//! and make every commit ambiguous about what it changed; an untracked file anywhere
//! else under `src-tauri/` would need a `.gitignore` entry this lease does not own —
//! and a build script that dirties its own tree would corrupt `DIBS_BUILD_DIRTY`,
//! which is one of the four facts above.
//!
//! **It is shared between checkouts, deliberately, and that is the safer of the two
//! options.** In a worktree `src-tauri/target` is a symlink into the main checkout, so
//! every checkout that symlinks it reads and writes one file. Per-checkout files were
//! considered and rejected: two checkouts numbering privately would each hand out
//! `build 00008`, for two *different* binaries, which is exactly the "I cannot tell
//! these two builds apart" this file exists to prevent. One file per target directory
//! is one number per binary, because the target directory is where the binary lives.
//! **Nothing outside this file reads this path, and that is deliberate.** `./run.sh` reports
//! a bundle's identity by reading it out of the BUNDLE'S OWN BINARY (`bundle_stamp`,
//! `print_bundle_identity`) rather than from this counter, because the counter is advanced by
//! every run of this script, bundle or none: after an edit, `cargo test` advances it, and
//! `cargo clippy` advances it while producing nothing. So the terminal and the
//! app agree because they read the SAME ARTEFACT, not because they read the same file. An
//! earlier version of this comment claimed the opposite and was false the moment `run.sh`
//! started reading the binary; the argument above for where the file lives does not depend on
//! it and stands on its own.
//!
//! Two costs, stated rather than discovered later:
//!
//! 1. The sequence has **gaps where another checkout built**. That is already true of
//!    one checkout — see below — so it is a difference of degree, not of kind.
//! 2. The number does not say *which* tree a binary came from. It is not asked to: the
//!    sha and the dirty flag are the two facts that identify the tree, and what is
//!    still missing there is `DIBS-M87` criterion 8.
//!
//! ## Why claiming a number is a lock and a rename, not a read and a write
//!
//! The obvious implementation — read, add one, `fs::write` — is a **non-atomic
//! read-modify-write on a file two processes can reach**, and it fails in the one way
//! that matters here: two builds are handed the same number and bake it into two
//! different binaries. That is the original defect wearing this file's clothes.
//!
//! It is reachable rather than theoretical. Cargo's own lock is per *profile*
//! directory and several routine things step outside it: `cargo build` and
//! `cargo build --release` lock different directories, `npm run check:contracts` runs
//! cargo three times, and an editor's background `cargo check` with its own
//! `CARGO_TARGET_DIR` takes no lock on this one at all while still running this
//! script. `fs::write` is also truncate-then-write, so a build interrupted mid-write
//! leaves an empty file, which parses as 0 and silently restarts numbering at 1 with
//! no `cargo clean` anywhere in sight.
//!
//! So the whole read-modify-write is serialised and the publish is atomic — the
//! pattern this repository already uses for `settings.json` and `window-state.json`
//! (`DIBS-M50`): an exclusive-create lock file beside the number, then a temporary file
//! renamed over it. `create_new` is `O_CREAT|O_EXCL`, so exactly one caller wins and
//! the others wait; `rename` within one directory is the atomic publish, so no reader
//! ever sees a torn number.
//!
//! **A number that cannot be claimed is not guessed.** A claim nobody released is
//! taken over after sixty seconds; a build that still cannot claim within five is
//! *unnumbered* rather than reusing a number another build may be baking in right now.
//! `app_info` then says `build unnumbered`, which is a visibly missing fact instead of
//! a plausible wrong one.
//!
//! ## What the number is, measured rather than assumed
//!
//! It moves on **every run of this script**, which is not every cargo command and not
//! every time a human asked for an app. Cargo keeps one run per profile, target and
//! feature set, and clippy keeps its own: `cargo build` and `cargo test` share the dev
//! profile's, `cargo clippy` has another, and the `custom-protocol` build `tauri build`
//! makes has a third. Each re-runs when a named input changed since *its* last run.
//! Observed on the EC2 builder, 2026-10-28, one target directory: `cargo build` twice
//! with nothing changed, both `Fresh` in 0.3 s, number unchanged; `cargo clippy` after
//! it, **26**, then `Fresh`; the whole `cargo test` suite, then `cargo build` and
//! `cargo test --no-run`, all `Fresh` (running the tests writes no input); `touch
//! src/lib.rs` and `cargo build`, **27**; a custom-protocol build, **28**, then `Fresh`;
//! vite rebuilding `dist/`, as every bundle does, then the same build, **29**.
//! (Until this script named its inputs, every cargo command moved it: three `cargo
//! build`s took it 1 → 3, and one `npm run check:contracts` three more.)
//!
//! So it is an **identity with gaps, not a tally**, and no text in this file, in the
//! panel or in the specs may call it a number of builds. What it does promise is the
//! part the user's question needs:
//!
//! - Within one target directory, between `cargo clean`s, **no two builds are handed
//!   the same number.** That is now enforced by the claim above rather than hoped for.
//! - `cargo clean` deletes the file and numbering restarts at 1, so a number is not
//!   unique for ever and can go *down* once. `DIBS_BUILT_AT` is what separates this
//!   month's `build 00005` from next month's, which is why the number is never the only
//!   fact on screen.
//! - It names **the binary**. Under `./run.sh dev` / `tauri dev` a frontend-only edit
//!   is served by Vite without invoking cargo, so the stamp goes on naming the binary
//!   correctly while the webview in front of you is newer. Worth knowing before reading
//!   the footer as a statement about the whole app.

use std::fs;
use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

fn main() {
    name_the_inputs();

    println!("cargo:rustc-env=DIBS_BUILD_NUMBER={}", next_build_number());

    let (commit, dirty) = git_identity();
    println!("cargo:rustc-env=DIBS_BUILD_COMMIT={commit}");
    println!("cargo:rustc-env=DIBS_BUILD_DIRTY={dirty}");
    println!("cargo:rustc-env=DIBS_BUILT_AT={}", built_at());

    // This file's second job, which has nothing to do with the first: see the function.
    compile_swift_bridge();

    tauri_build::build()
}

// ─── The Swift bridge ────────────────────────────────────────────────────────────────────

/// The oldest macOS the bridge is compiled for: `tauri.conf.json`'s `minimumSystemVersion`.
/// Every newer API in the Swift is behind `if #available`, which is what makes its symbols
/// weak and lets this one number stay where the app's floor is.
const SWIFT_DEPLOYMENT_TARGET: &str = "13.0";

/// Where the Swift sources are, under `src-tauri/`.
const SWIFT_SOURCES: &str = "swift/DibsNative";

/// The flags every compile of the bridge uses, apart from `-target`, the sources and `-o`.
/// Part of the cache key, so changing one recompiles.
const SWIFTC_FLAGS: &[&str] = &[
    "-parse-as-library",
    "-emit-library",
    "-static",
    "-O",
    "-module-name",
    "DibsNative",
];

/// Compile `swift/DibsNative/` into `libdibs_native.a` and link it — **only for a macOS
/// target**, so the Linux gates never need a Swift toolchain.
///
/// Why this shape, each of which was a decision:
///
/// - **`xcrun swiftc`, not swift-rs.** swift-rs builds for the *host's* architecture, so the
///   universal build's x86_64 slice would link an arm64 library, and it probes `xcodebuild`,
///   which a Command-Line-Tools-only Mac (this one) does not have. `swiftc -target` does
///   neither: it builds exactly the arch cargo is building, from the CLT alone.
/// - **Per arch, from cargo's own answer** (`CARGO_CFG_TARGET_ARCH`). `release.sh` builds
///   `aarch64-apple-darwin` and `x86_64-apple-darwin` separately and `lipo`s them, and this
///   script runs once for each.
/// - **Cached by a hash of every input** — the sources, `swiftc --version`, the target, the SDK
///   and the flags — because this script re-runs whenever any input of the binary changes, a
///   Rust source included, and a Rust edit should not cost a Swift compile. A cold x86_64
///   compile measured 46 s on this Mac; a hit is a `stat`. The cache is in `OUT_DIR`, per profile
///   and target, and a miss writes under a temporary name and renames, so an interrupted compile
///   is never mistaken for a finished one.
/// - **Named for cargo as well**: the sources, `swiftc` and the SDK's `SDKSettings.json` (one
///   file, not the SDK's thousands), and `DEVELOPER_DIR` and `SDKROOT`, which steer `xcrun`. The
///   key decides whether to compile only once the script runs; these decide that it runs.
/// - **FoundationModels and Translation are linked weakly** (`-weak_framework`), so a binary built
///   on macOS 26 still launches on macOS 13–25, where FoundationModels does not exist (and 13–14,
///   where Translation does not). Swift's autolinking would make them weak anyway while every use
///   is behind `if #available`; the flag makes that a guarantee rather than a consequence. The
///   release's `otool -l` check holds the built binary to it: `scripts/release.sh`'s weak-link
///   step and `scripts/lib/weak-links.mjs`, over the same two names as [`WEAK_FRAMEWORKS`].
///   Only this crate's own binaries, tests and examples get the flag — `rustc-link-arg` does not
///   reach a dependent such as `fuzz/` — which is one more reason autolinking is left on.
/// - **The toolchain's `lib/swift/macosx`** is on the search path for the static
///   `libswiftCompatibility*.a` a 13.0 deployment target may need, and **`-rpath
///   /usr/lib/swift`** is where the OS keeps the Swift runtime from macOS 12 on.
///
/// A failure is a failed build with the reason, never a binary without the bridge: a Mac with
/// no Command Line Tools cannot link Dibs at all, so there is no build this would rescue.
fn compile_swift_bridge() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        other => panic!("the Swift bridge has no macOS target for the architecture {other:?}"),
    };
    let target = format!("{arch}-apple-macos{SWIFT_DEPLOYMENT_TARGET}");

    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let sources = swift_sources(&manifest.join(SWIFT_SOURCES));
    assert!(!sources.is_empty(), "no Swift sources in {SWIFT_SOURCES}");

    let swiftc = PathBuf::from(xcrun(&["--find", "swiftc"]));
    let sdk = PathBuf::from(xcrun(&["--sdk", "macosx", "--show-sdk-path"]));
    rerun_if_changed(&manifest.join(SWIFT_SOURCES));
    rerun_if_changed(&swiftc);
    rerun_if_changed(&sdk.join("SDKSettings.json"));
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    println!("cargo:rerun-if-env-changed=SDKROOT");
    let version = Command::new("xcrun")
        .args(["swiftc", "--version"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| out.stdout)
        .unwrap_or_else(|| panic!("`xcrun swiftc --version` failed — are the Command Line Tools installed?"));

    let key = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for source in &sources {
            // Relative, so the key survives the checkout moving, and whole, so two files of one
            // name in two folders are two inputs.
            source.strip_prefix(&manifest).unwrap_or(source).hash(&mut hasher);
            fs::read(source)
                .unwrap_or_else(|e| panic!("could not read {}: {e}", source.display()))
                .hash(&mut hasher);
        }
        version.hash(&mut hasher);
        target.hash(&mut hasher);
        sdk.hash(&mut hasher);
        SWIFTC_FLAGS.hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    };

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let dir = out_dir.join("swift-bridge").join(&key);
    let lib = dir.join("libdibs_native.a");
    if !lib.exists() {
        fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("could not make {}: {e}", dir.display()));
        let partial = dir.join(format!("libdibs_native.{}.partial", std::process::id()));
        let status = Command::new("xcrun")
            .arg("swiftc")
            .args(SWIFTC_FLAGS)
            // The SDK the key was made from, named, rather than whatever `SDKROOT` says now.
            .arg("-sdk")
            .arg(&sdk)
            .args(["-target", &target])
            .args(&sources)
            .arg("-o")
            .arg(&partial)
            .status()
            .unwrap_or_else(|e| panic!("could not run `xcrun swiftc`: {e}"));
        if !status.success() {
            let _ = fs::remove_file(&partial);
            panic!("`xcrun swiftc` failed for {target} ({status}); its errors are above");
        }
        fs::rename(&partial, &lib).unwrap_or_else(|e| panic!("could not publish {}: {e}", lib.display()));
    }

    println!("cargo:rustc-link-search=native={}", dir.display());
    println!("cargo:rustc-link-lib=static=dibs_native");
    // `…/usr/bin/swiftc` → `…/usr/lib/swift/macosx`.
    if let Some(runtime) = swiftc.parent().and_then(Path::parent).map(|usr| usr.join("lib/swift/macosx")) {
        if runtime.is_dir() {
            println!("cargo:rustc-link-search=native={}", runtime.display());
        }
    }
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    // Both newer than the app's floor: FoundationModels is macOS 26's and Translation macOS 15's, so
    // either linked strongly would stop Dibs launching on macOS 13. Absent from an older SDK, the
    // Swift compiles its `notBuilt` answers (`#if canImport`) and there is nothing to link, weakly
    // or otherwise.
    for framework in WEAK_FRAMEWORKS {
        if sdk.join(format!("System/Library/Frameworks/{framework}.framework")).is_dir() {
            println!("cargo:rustc-link-arg=-Wl,-weak_framework,{framework}");
        }
    }
}

/// The frameworks the bridge uses that are newer than macOS 13 — the set `scripts/release.sh`'s
/// `otool` check (`WEAK_FRAMEWORKS` there, read by `scripts/lib/weak-links.mjs`) expects to find
/// as `LC_LOAD_WEAK_DYLIB` on both slices.
const WEAK_FRAMEWORKS: &[&str] = &["FoundationModels", "Translation"];

/// The `.swift` files under `dir`, at any depth — the set `tests/architecture.rs` reads — sorted,
/// so the cache key does not depend on `read_dir`'s order.
fn swift_sources(dir: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("could not read {}: {e}", dir.display()));
        for path in entries.filter_map(|entry| entry.ok().map(|e| e.path())) {
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "swift") {
                out.push(path);
            }
        }
    }
    let mut sources = Vec::new();
    walk(dir, &mut sources);
    sources.sort();
    sources
}

/// One line from `xcrun`, or a failed build that says what was asked.
fn xcrun(args: &[&str]) -> String {
    Command::new("xcrun")
        .args(args)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|line| !line.is_empty())
        .unwrap_or_else(|| panic!("`xcrun {}` failed — are the Command Line Tools installed?", args.join(" ")))
}

// ─── What the binary is made of ───────────────────────────────────────────────────────────

/// The package's own inputs, under `src-tauri/`. Why each is here is the header's table, and what
/// proves the list complete is `tests/build_identity.rs`.
const INPUTS: &[&str] = &["src", "Cargo.toml", "Cargo.lock", "icons", "Info.plist"];

/// Tell cargo to re-run this script, and so re-mint the identity, when something the binary is
/// made of changes, and at no other time. See the module header. The Swift bridge names its own
/// inputs (`compile_swift_bridge`); `tauri_build::build()` names the config and the capabilities.
fn name_the_inputs() {
    let Some(manifest) = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from) else {
        return;
    };
    for input in INPUTS {
        rerun_if_changed(&manifest.join(input));
    }
    if frontend_is_embedded() {
        if let Some(dist) = frontend_dist(&manifest) {
            rerun_if_changed(&dist);
        }
    }
    for file in git_head_files(&manifest) {
        rerun_if_changed(&file);
    }
}

/// `rerun-if-changed`, for a path that exists. Cargo counts a path it cannot stat as changed, so
/// naming a missing one re-runs this script, and recompiles the crate, on every cargo command:
/// that is how the sentinel this replaced worked, on purpose.
///
/// **Absolute, and that is load-bearing.** Checkouts share target directories here (worktrees
/// symlink one; release-gate.sh's Mac target is shared by every worktree), and cargo gives two
/// checkouts of this package the same build-script unit there. Cargo compares the *list* of named
/// paths, so a second checkout's absolute paths are a different list and the script re-runs
/// ("the rerun-if-changed instructions changed"). Named relatively, the list is the same in every
/// checkout and only mtimes decide: measured on the builder with a scratch crate, a second
/// checkout whose changed file was older than the first one's build got the first one's binary,
/// its code and its identity both.
fn rerun_if_changed(path: &Path) {
    if path.exists() {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

/// Whether this build compiles the frontend into the binary. tauri's own build script says so as
/// `DEP_TAURI_DEV`: `false` under the `custom-protocol` feature `tauri build` turns on, `true` for
/// a plain `cargo` command, which loads the frontend from `devUrl` instead. Anything else counts as
/// embedded, the direction that can only cost a re-run.
fn frontend_is_embedded() -> bool {
    std::env::var("DEP_TAURI_DEV").as_deref() != Ok("true")
}

/// `build.frontendDist` from `tauri.conf.json`, resolved, when it names a directory. `None` when
/// there is none, or it is a URL: then nothing is embedded.
///
/// Read as text, because tauri-build is this script's only dependency and the value is one string
/// on one key. A value that is not one string — tauri also takes a list of files — is a failed
/// build that says so, rather than an embedded frontend nothing re-runs this script for.
fn frontend_dist(manifest: &Path) -> Option<PathBuf> {
    let conf = fs::read_to_string(manifest.join("tauri.conf.json")).ok()?;
    let key = "\"frontendDist\"";
    let value = conf[conf.find(key)? + key.len()..].trim_start().strip_prefix(':')?.trim_start();
    let value = value
        .strip_prefix('"')
        .and_then(|rest| rest.find('"').map(|end| &rest[..end]))
        .unwrap_or_else(|| {
            panic!("tauri.conf.json's frontendDist is not one string; build.rs `frontend_dist` must name what it embeds")
        });
    (!value.contains("://")).then(|| manifest.join(value))
}

/// The files git rewrites when HEAD moves to another commit, so that a commit or a checkout
/// re-mints `DIBS_BUILD_COMMIT` even when no source changed:
///
/// - `HEAD`: a checkout, or a commit on a detached HEAD;
/// - the branch's loose ref, or `packed-refs` while it has none: a commit, a reset;
/// - the branch's reflog, appended whenever the branch moves, from any worktree, including the
///   commit that turns a packed ref back into a loose one.
///
/// Through `git rev-parse --git-path`, because in a linked worktree `HEAD` is under
/// `.git/worktrees/<name>/` while the refs are in the common directory. Nothing at all outside a
/// repository, where the sha is empty too (`git_identity`). Never `.git/index`: see the header.
fn git_head_files(repo: &Path) -> Vec<PathBuf> {
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(repo)
            .arg("--no-optional-locks")
            .args(args)
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).lines().map(|line| line.trim().to_string()).collect::<Vec<_>>())
    };
    // `--git-path` answers relative to `repo` in a main checkout and absolutely in a worktree;
    // `join` takes either.
    let Some(head) = git(&["rev-parse", "--git-path", "HEAD", "--symbolic-full-name", "HEAD"]) else {
        return Vec::new();
    };
    let Some(head_file) = head.first() else {
        return Vec::new();
    };
    let mut files = vec![repo.join(head_file)];
    // `refs/heads/<branch>` on a branch; `HEAD` when detached, where the HEAD file holds the sha.
    let Some(branch) = head.get(1).filter(|name| name.starts_with("refs/")) else {
        return files;
    };
    let reflog = format!("logs/{branch}");
    if let Some(paths) = git(&["rev-parse", "--git-path", branch.as_str(), "--git-path", "packed-refs", "--git-path", reflog.as_str()]) {
        if let [loose, packed, log] = paths.as_slice() {
            let (loose, packed) = (repo.join(loose), repo.join(packed));
            files.push(if loose.exists() { loose } else { packed });
            files.push(repo.join(log));
        }
    }
    files
}

/// The published number's file name. Read by this file only — see the header on why.
const NUMBER_FILE: &str = ".dibs-build-number";

/// Held while the number is read and rewritten, by exactly one build at a time.
const LOCK_FILE: &str = ".dibs-build-number.lock";

/// How long to wait for another build's claim before being unnumbered instead.
const CLAIM_WAIT: Duration = Duration::from_secs(5);

/// A claim this old was taken by a build that no longer exists: the operations it
/// covers are a handful of file reads and writes, not a minute of them.
const CLAIM_ABANDONED_AFTER: Duration = Duration::from_secs(60);

const CLAIM_RETRY: Duration = Duration::from_millis(100);

/// The directory the number lives in. See the module header for why it is here and not
/// in `src-tauri/`.
fn number_dir() -> Option<PathBuf> {
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR")?;
    Some(Path::new(&manifest).join("target"))
}

/// This build's number, having published it, and nobody else's.
///
/// `0` means *no number* — a read-only target directory, no `CARGO_MANIFEST_DIR`, or
/// another build holding the claim for longer than this one will wait. It is returned
/// rather than defaulted to 1, or to a number read without the claim, so that
/// `app_info` says "unnumbered" instead of printing a number that may already be baked
/// into somebody else's binary. A plausible wrong number is the failure this whole file
/// is about.
fn next_build_number() -> u64 {
    let Some(dir) = number_dir() else { return 0 };
    if fs::create_dir_all(&dir).is_err() {
        return 0;
    }
    let path = dir.join(NUMBER_FILE);

    // Alive until this function returns; `Drop` releases it on every exit path below.
    let Some(_claim) = Claim::take(&dir.join(LOCK_FILE)) else { return 0 };

    let previous: u64 = fs::read_to_string(&path)
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0);
    let next = previous.saturating_add(1);

    // Write-then-rename, as `settings/store.rs` and `window_state.rs` do it. The
    // temporary name carries this process's pid so two builds can never write one
    // temporary file, and it sits in the same directory so the rename cannot degrade
    // into a copy.
    let tmp = dir.join(format!("{NUMBER_FILE}.{}.tmp", std::process::id()));
    if fs::write(&tmp, next.to_string()).is_err() {
        let _ = fs::remove_file(&tmp);
        return 0;
    }
    if fs::rename(&tmp, &path).is_err() {
        let _ = fs::remove_file(&tmp);
        return 0;
    }
    next
}

/// Exclusive use of the number file for as long as this value is alive.
///
/// A `Mutex` cannot do this job: the builds that race here are separate processes, and
/// one of them may be cargo running in another checkout through the `target` symlink.
/// The primitive that works across processes is `create_new` — `O_CREAT|O_EXCL`, one
/// winner, `AlreadyExists` for everybody else.
struct Claim {
    path: PathBuf,
}

impl Claim {
    /// `None` means *not claimed*; the caller must then be unnumbered rather than use a
    /// number another build may also be using.
    fn take(path: &Path) -> Option<Claim> {
        let deadline = SystemTime::now() + CLAIM_WAIT;
        loop {
            match OpenOptions::new().write(true).create_new(true).open(path) {
                Ok(_) => return Some(Claim { path: path.to_path_buf() }),
                Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                    // Without this, one build killed between taking the claim and
                    // dropping it would leave every later build unnumbered for ever.
                    if claim_is_abandoned(path) {
                        let _ = fs::remove_file(path);
                    }
                    if SystemTime::now() >= deadline {
                        return None;
                    }
                    std::thread::sleep(CLAIM_RETRY);
                }
                // A read-only target directory or a missing one: waiting does not fix
                // either, so fail now and let the label say the number is missing.
                Err(_) => return None,
            }
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Whether a claim has been held far longer than the few file operations it covers,
/// which means the build that took it is gone.
fn claim_is_abandoned(path: &Path) -> bool {
    fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|taken| SystemTime::now().duration_since(taken).ok())
        .is_some_and(|age| age > CLAIM_ABANDONED_AFTER)
}

/// `(short sha, "clean" | "dirty" | "unknown")`.
///
/// An empty sha and `unknown` travel together: if git could not answer, the working
/// tree's state is not known either, and reporting `clean` there would be the one
/// wrong answer — it would assert that the build matches a commit nobody can name.
///
/// `--no-optional-locks` so a build never touches `.git/index`: builds run
/// concurrently with the user's own git commands here, and a build script is not a
/// thing that should be taking git's locks.
fn git_identity() -> (String, &'static str) {
    let Some(repo) = std::env::var_os("CARGO_MANIFEST_DIR") else {
        return (String::new(), "unknown");
    };

    let sha = Command::new("git")
        .current_dir(&repo)
        .args(["--no-optional-locks", "rev-parse", "--short=7", "HEAD"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default();

    if sha.is_empty() {
        return (String::new(), "unknown");
    }

    // Any line at all means the tree differs from the commit — including an untracked
    // file, which is the common case here and is still a reason the sha is not the
    // whole story.
    let status = Command::new("git")
        .current_dir(&repo)
        .args(["--no-optional-locks", "status", "--porcelain"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string());

    match status {
        Some(text) if text.is_empty() => (sha, "clean"),
        Some(_) => (sha, "dirty"),
        None => (sha, "unknown"),
    }
}

/// Local wall-clock time, to the minute: `2026-10-06 14:23`.
///
/// Local rather than UTC because the comparison a user makes is against their own
/// memory of pressing build, and to the minute because two builds of this crate
/// cannot complete in the same one. Shelled out to `date` rather than hand-rolling a
/// civil-date conversion from `SystemTime`: adding a `chrono`/`time`
/// build-dependency means editing `Cargo.toml`, which is orchestrator-owned, and a
/// hand-rolled calendar is twenty lines of arithmetic no test in this package would
/// cover. Dibs is macOS-only (`platform/macos`, `ActivationPolicy::Accessory`), so
/// `date` is as present as `git`.
///
/// On failure this returns the empty string, and `app_info` says the time is
/// unknown. It does not substitute the epoch or "now" from some other source — a
/// timestamp that is wrong is the same defect as a build number that is stale.
fn built_at() -> String {
    Command::new("date")
        .arg("+%Y-%m-%d %H:%M")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default()
}
