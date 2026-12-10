//! The build identity is re-minted when the binary's inputs change, and only then.
//!
//! `build.rs` stamps every binary with `build N · sha · built time` because the owner once could not
//! tell two builds apart. Cargo re-runs a build script only when a path or a variable it named has
//! changed, so the identity is exactly as honest as the list of names, and that list can go wrong in
//! two opposite ways. Each test below holds one of them.
//!
//! - **A name that is too much.** Cargo treats a named path it cannot stat as changed. One missing
//!   path re-runs the script on every invocation, the number moves, the moved `rustc-env`
//!   recompiles the whole crate, and a `cargo build` / `test` / `clippy` that changed nothing costs a
//!   full recompile: 29 s for a `cargo build` on the EC2 builder and 75 s on the Mac, 48 s and 212 s
//!   for a `cargo test` (`docs/superpowers/build-speed-2026-10-28.md`). Until this file existed,
//!   `build.rs` did that on purpose, with a sentinel it deleted on every run.
//! - **A name that is missing.** If rustc reads something the script does not name, a change to it
//!   recompiles the binary while the script stays silent. That is a new binary wearing the old
//!   number, commit and time, which is the original defect over again.
//!
//! Both are read from what cargo actually recorded for this build: the script's own output beside
//! `OUT_DIR`, and rustc's dep-info for the library, which is where every line of the app and
//! `tauri::generate_context!`'s embedded files are compiled.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

/// This build's script run writes here, and cargo keeps what it printed one level up, in `output`.
const OUT_DIR: &str = env!("OUT_DIR");
const MANIFEST_DIR: &str = env!("CARGO_MANIFEST_DIR");

/// What the build script told cargo, as cargo recorded it.
struct ScriptOutput {
    /// Every `rerun-if-changed`, resolved the way cargo resolves it: a relative path is relative to
    /// the package.
    paths: Vec<PathBuf>,
    /// The same, as written.
    written: Vec<String>,
    /// Every `rerun-if-env-changed`.
    vars: BTreeSet<String>,
    /// Every variable the script handed rustc with `rustc-env`. They change only when it re-runs.
    rustc_env: BTreeSet<String>,
}

fn script_output() -> ScriptOutput {
    let file = Path::new(OUT_DIR).parent().expect("OUT_DIR has a parent").join("output");
    let text = fs::read_to_string(&file).unwrap_or_else(|e| {
        panic!(
            "could not read the build script's recorded output at {}: {e}. Cargo keeps it beside \
             OUT_DIR; if that layout changed, this test has to learn the new one rather than pass.",
            file.display()
        )
    });
    let mut out =
        ScriptOutput { paths: Vec::new(), written: Vec::new(), vars: BTreeSet::new(), rustc_env: BTreeSet::new() };
    for line in text.lines() {
        // `cargo:` and the newer `cargo::` mean the same thing.
        let Some(directive) = line.strip_prefix("cargo::").or_else(|| line.strip_prefix("cargo:")) else {
            continue;
        };
        if let Some(path) = directive.strip_prefix("rerun-if-changed=") {
            out.paths.push(in_package(path));
            out.written.push(path.to_string());
        } else if let Some(var) = directive.strip_prefix("rerun-if-env-changed=") {
            out.vars.insert(var.to_string());
        } else if let Some(pair) = directive.strip_prefix("rustc-env=") {
            out.rustc_env.insert(pair.split('=').next().unwrap_or_default().to_string());
        }
    }
    out
}

/// A path as cargo and rustc mean it: relative ones are relative to the package. Normalised
/// lexically, because rustc writes `src/../tauri.conf.json` and tauri-build names
/// `/…/src-tauri/tauri.conf.json`, and those are one file.
fn in_package(path: &str) -> PathBuf {
    let joined = Path::new(MANIFEST_DIR).join(path);
    let mut out = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// What rustc recorded about compiling the library *that links into the app*: the `.rlib` build
/// against this script run's `OUT_DIR`. Not the library's test harness, nor clippy's `.rmeta`
/// checks, which are compiled from more (test fixtures) and produce no app.
struct DepInfo {
    file: PathBuf,
    inputs: BTreeSet<PathBuf>,
    vars: BTreeSet<String>,
}

fn library_dep_info() -> Vec<DepInfo> {
    // OUT_DIR is `<profile>/build/dibs-<hash>/out`; rustc's dep-info is in `<profile>/deps`.
    let deps = Path::new(OUT_DIR).ancestors().nth(3).expect("OUT_DIR is four levels deep").join("deps");
    let ours = format!("# env-dep:OUT_DIR={OUT_DIR}");
    let mut found = Vec::new();
    let entries = fs::read_dir(&deps).unwrap_or_else(|e| panic!("could not list {}: {e}", deps.display()));
    for path in entries.filter_map(|entry| entry.ok().map(|e| e.path())) {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if !(name.starts_with("dibs_lib-") && name.ends_with(".d")) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else { continue };
        let is_rlib = text.lines().any(|line| line.split(": ").next().is_some_and(|t| t.ends_with(".rlib")));
        if !is_rlib || !text.lines().any(|line| line == ours) {
            continue;
        }
        let mut inputs = BTreeSet::new();
        let mut vars = BTreeSet::new();
        for line in text.lines() {
            if let Some(dep) = line.strip_prefix("# env-dep:") {
                vars.insert(dep.split('=').next().unwrap_or_default().to_string());
            } else if let Some((_, list)) = line.split_once(": ") {
                // Make syntax: a space inside a path is written `\ `.
                for input in list.replace("\\ ", "\u{0}").split_whitespace() {
                    inputs.insert(in_package(&input.replace('\u{0}', " ")));
                }
            }
        }
        found.push(DepInfo { file: path, inputs, vars });
    }
    assert!(
        !found.is_empty(),
        "found no rustc dep-info for the library's .rlib built against {OUT_DIR} in {}. An \
         integration test links that .rlib, so it was built; if cargo moved its dep-info, this \
         test has to learn where rather than pass.",
        deps.display()
    );
    found
}

/// The package's inputs rustc's dep-info does not list; see the test that wants them.
const INPUTS_RUSTC_CANNOT_SEE: &[&str] = &["Cargo.toml", "Cargo.lock", "icons", "Info.plist"];

fn names(out: &ScriptOutput, path: &Path) -> bool {
    out.paths.iter().any(|named| path.starts_with(named))
}

/// Catches the re-run on every invocation coming back: one named path that cannot be stat-ed is
/// enough, as the old sentinel proved on purpose.
#[test]
fn every_path_the_build_script_names_exists() {
    let out = script_output();
    let missing: Vec<_> = out.paths.iter().filter(|path| !path.exists()).collect();
    assert!(
        missing.is_empty(),
        "cargo treats a named path it cannot stat as changed, so each of these re-runs the build \
         script on every cargo invocation, moves the build number and recompiles the whole crate \
         when nothing changed: {missing:#?}"
    );
}

/// Catches a new compile-time input — an `include_str!` from outside `src/`, a frontend embedded
/// from a new place, an `env!` of a new variable — that would rebuild the binary without re-minting
/// its identity.
#[test]
fn everything_rustc_compiles_the_app_library_from_is_named_by_the_build_script() {
    let out = script_output();
    for dep in library_dep_info() {
        // Files under OUT_DIR are written by this script run, or by macros expanding inside the
        // compile it precedes, so they cannot change without it.
        let unnamed: Vec<_> = dep
            .inputs
            .iter()
            .filter(|input| !input.starts_with(OUT_DIR) && !names(&out, input))
            .collect();
        assert!(
            unnamed.is_empty(),
            "rustc compiled the app's library from these files ({}), and build.rs does not name \
             them, so a change to one makes a new binary that keeps the old build number, commit \
             and time. Name them in build.rs `INPUTS`: {unnamed:#?}",
            dep.file.display()
        );

        // A variable rustc read with `env!` recompiles the crate when it changes, with or without
        // the script. Cargo's own come from Cargo.toml, which is named, or from where the package
        // is, which changes every unit's hash at once.
        let unnamed: Vec<_> = dep
            .vars
            .iter()
            .filter(|var| {
                !(var.starts_with("CARGO_")
                    || var.as_str() == "OUT_DIR"
                    || out.rustc_env.contains(*var)
                    || out.vars.contains(*var))
            })
            .collect();
        assert!(
            unnamed.is_empty(),
            "the app's library reads these variables at compile time ({}), and build.rs neither \
             sets them nor names them with rerun-if-env-changed: {unnamed:#?}",
            dep.file.display()
        );
    }
}

/// Catches a name dropped from `build.rs` that rustc's dep-info cannot show is missing.
#[test]
fn the_inputs_rustc_cannot_see_are_named() {
    let out = script_output();
    // rustc's dep-info cannot show these, so the test above cannot catch them going missing:
    // - Cargo.toml and Cargo.lock: the dependencies, features and profiles every unit is built with.
    // - icons/ and Info.plist: `generate_context!` reads them and compiles in a copy it caches in
    //   OUT_DIR, so rustc records the copy, not the original.
    // - the Swift bridge: linked into the binary, never compiled by rustc.
    let mut wanted = INPUTS_RUSTC_CANNOT_SEE.to_vec();
    if cfg!(target_os = "macos") {
        wanted.push("swift/DibsNative");
    }
    let missing: Vec<_> = wanted.into_iter().filter(|name| !names(&out, &in_package(name))).collect();
    assert!(missing.is_empty(), "build.rs does not name {missing:?}, so changing one leaves the identity behind");
}

/// Catches the names going relative. Cargo gives every checkout of this package one build-script
/// unit in a shared target directory (worktrees symlink one; release-gate.sh's Mac target is
/// shared) and compares the list of names, so absolute names make another checkout re-run the
/// script. Relative ones are the same list everywhere: measured on the builder with a scratch
/// crate, the second checkout then got the first one's binary, code and identity both.
#[test]
fn another_checkout_sharing_the_target_directory_re_runs_the_script() {
    let out = script_output();
    let relative: Vec<_> = INPUTS_RUSTC_CANNOT_SEE
        .iter()
        .chain(["src"].iter())
        .filter(|name| {
            let absolute = Path::new(MANIFEST_DIR).join(name);
            !out.written.iter().any(|written| Path::new(written) == absolute.as_path())
        })
        .collect();
    assert!(
        relative.is_empty(),
        "build.rs does not name {relative:?} by absolute path, so a second checkout building into \
         this target directory would reuse this checkout's binary and identity"
    );
}

/// Catches a commit or a checkout leaving a binary that names the commit before: the sha changes
/// in git, not in any source.
#[test]
fn a_new_commit_re_mints_the_identity() {
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(MANIFEST_DIR)
            .arg("--no-optional-locks")
            .args(args)
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).lines().map(str::to_string).collect::<Vec<_>>())
    };
    // The EC2 builder receives a `git archive`, which has no repository, so there is no commit to
    // name and build.rs reports `commit unknown`.
    let Some(head) = git(&["rev-parse", "--git-path", "HEAD", "--symbolic-full-name", "HEAD"]) else {
        eprintln!("not a git checkout: no commit to re-mint on, which build.rs labels `commit unknown`");
        return;
    };
    let out = script_output();
    assert!(
        names(&out, &in_package(&head[0])),
        "build.rs does not name git's HEAD ({}), so a checkout would leave the binary naming the \
         commit it was built at before",
        head[0]
    );
    // On a branch, a commit rewrites the branch's ref, not HEAD: its loose file, or `packed-refs`
    // while it has none, and its reflog.
    let Some(branch) = head.get(1).filter(|name| name.starts_with("refs/")) else { return };
    let refs = git(&["rev-parse", "--git-path", branch.as_str(), "--git-path", "packed-refs"]).expect("git named HEAD");
    let (loose, packed) = (in_package(&refs[0]), in_package(&refs[1]));
    let named = if loose.exists() { &loose } else { &packed };
    assert!(
        names(&out, named),
        "build.rs does not name {} for {branch}, so a commit on it would leave the binary naming the \
         commit before",
        named.display()
    );
}
