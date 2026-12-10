//! Architectural constraints, enforced as tests.
//!
//! These exist because the constraints they check are invisible in review: a
//! stray `use objc2::...` in the wrong file compiles fine today and costs a
//! rewrite when Linux support arrives.

use std::fs;
use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Relative path with forward slashes, so the assertions read the same on any
/// host.
fn rel(path: &Path) -> String {
    path.strip_prefix("src")
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

#[test]
fn native_apis_are_confined_to_the_macos_platform_module() {
    const FORBIDDEN: &[&str] = &[
        "objc2",
        "core_graphics",
        "core_foundation",
        "tauri_nspanel",
        "cocoa",
    ];

    let mut files = Vec::new();
    rust_files(Path::new("src"), &mut files);
    assert!(!files.is_empty(), "found no Rust sources — wrong cwd?");

    let mut violations = Vec::new();
    for file in &files {
        let rel = rel(file);

        // The only module allowed to speak to the OS directly, plus lib.rs,
        // which must register the nspanel plugin at startup.
        if rel.starts_with("platform/macos/") || rel == "lib.rs" {
            continue;
        }

        let Ok(src) = fs::read_to_string(file) else { continue };
        for (n, line) in src.lines().enumerate() {
            let trimmed = line.trim();
            if !trimmed.starts_with("use ") && !trimmed.starts_with("extern crate ") {
                continue;
            }
            for needle in FORBIDDEN {
                if trimmed.contains(needle) {
                    violations.push(format!("src/{rel}:{}: {trimmed}", n + 1));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Native APIs must stay inside platform/macos/ so Linux support is an \
         implementation rather than a rewrite. Put the call behind a trait in \
         platform/mod.rs instead of relaxing this test.\n\n{}",
        violations.join("\n")
    );
}

/// `DIBS-089` criterion 6: the secure-input read is declared in exactly one file, and that
/// file is under `platform/macos/`.
///
/// **A bound and not an existence check, and the difference is the point.**
/// `native_apis_are_confined_to_the_macos_platform_module` above catches a `use objc2::…` in
/// the wrong file, but it only looks at `use` and `extern crate` lines — a
/// `#[link(name = "Carbon")] extern "C" { fn IsSecureEventInputEnabled() -> bool; }` pasted
/// into `ipc/commands.rs` carries neither, so it would pass that test, pass a naive "the
/// symbol exists somewhere" check, and break the rule both exist to hold.
///
/// Two declarations is the other failure this bounds, and it is the likelier one: the second
/// is added because the first was not where somebody was working, and then the two can be
/// read on different paths and disagree about whether the keyboard is shielded.
///
/// This file is not inside the corpus it walks — `rust_files(Path::new("src"))`, and this test
/// lives in `tests/` — so the needle below cannot match the assertion looking for it. That
/// trap is real and `the_tray_pause_click_retitles_its_own_item` at the bottom of this file
/// records the commit it cost.
///
/// **Comment lines are skipped, and the first version of this test is why.** It counted
/// *mentions* and went red on `platform/fake.rs`, whose doc comment says the fake's field
/// mirrors this symbol on the real paster — a true sentence, naming the thing it mirrors.
/// `the_webview_never_reaches_the_backend_except_through_the_ipc_client` above learned the
/// same lesson first and records it in the same words: a lint that punishes writing down the
/// rule it enforces is worse than no lint. What is counted is therefore the symbol in *code*,
/// which catches a second `extern` block and a call that escaped, and not a sentence about it.
#[test]
fn the_secure_input_read_does_not_escape_the_macos_module() {
    const SYMBOL: &str = "IsSecureEventInputEnabled";

    let mut files = Vec::new();
    rust_files(Path::new("src"), &mut files);
    assert!(!files.is_empty(), "found no Rust sources — wrong cwd?");

    /// Files with the needle on a line that is not a comment.
    fn naming_in_code(files: &[PathBuf], needle: &str) -> Vec<String> {
        let mut out = Vec::new();
        for file in files {
            let Ok(src) = fs::read_to_string(file) else { continue };
            let in_code = src.lines().any(|line| {
                let t = line.trim();
                !t.starts_with("//") && !t.starts_with("*") && !t.starts_with("/*")
                    && t.contains(needle)
            });
            if in_code {
                out.push(rel(file));
            }
        }
        out
    }

    let declaring = naming_in_code(&files, SYMBOL);

    // The control. An absence proves nothing until the probe has found something over the
    // same corpus, read the same way — and the first draft of this test would have passed on a
    // tree where the symbol did not exist at all.
    let trusted = naming_in_code(&files, "AXIsProcessTrusted");
    assert!(
        !trusted.is_empty(),
        "the probe found no `AXIsProcessTrusted` either, so it is not reading these {} files \
         and the count below is the probe's answer rather than the tree's",
        files.len()
    );

    assert_eq!(
        declaring.len(),
        1,
        "`{SYMBOL}` is named in {} files, not one: {}. Two readers of the system's keyboard \
         shield can disagree about whether it is on, and the paste path has to be the one \
         that is right.",
        declaring.len(),
        declaring.join(", ")
    );
    assert!(
        declaring[0].starts_with("platform/macos/"),
        "`{SYMBOL}` is declared in src/{}, outside platform/macos/. A `CGEvent`-adjacent \
         extern anywhere else passes `native_apis_are_confined_to_the_macos_platform_module` \
         — it declares no `use` line — while breaking the rule that test exists for.",
        declaring[0]
    );
}

/// The HTTP client is reached from exactly one file of Dibs's own code, and that file is the
/// transport.
///
/// "Nothing you copy leaves this Mac unless you turn on Ask AI with your own key" is the
/// strongest claim this product has, and the first thing a sceptical reader does is
/// `grep -rn reqwest src-tauri/src`. The one other request the process makes is the update
/// check — tauri-plugin-updater's `GET` of `latest.json`, and the tarball when the user presses
/// Restart to update (`updates/`) — which carries nothing of the user's, is made by the plugin's
/// own client rather than by this crate's code, and is switched off by
/// `updates.checkAutomatically`. So the sentence has to be true of the *code* and has to survive
/// that grep, which is two different things:
///
/// - `transport.rs`'s header used to read "The only place `reqwest` appears." The grep
///   returns three other files — `ai/mod.rs` twice and `ai/compatible.rs` once — all of
///   them *comments*, two of which restate this very rule. A reader who runs the grep
///   finds the claim refuted by its own documentation and stops trusting the rest.
/// - The header now says what is enforceable, and this test is what enforces it. Code
///   lines only, for the reason `the_secure_input_read_does_not_escape_the_macos_module`
///   records in full: a lint that punishes writing the rule down is worse than no lint.
///
/// A second file touching `reqwest` is the failure this bounds, and it would not be
/// malice — it would be one `reqwest::Client::new()` added where somebody happened to be
/// working, which is how a transport seam stops being a seam and how "one adapter, one
/// method, no logic" quietly stops being checkable at all.
#[test]
fn the_http_client_is_reached_from_exactly_one_file() {
    const SYMBOL: &str = "reqwest::";

    let mut files = Vec::new();
    rust_files(Path::new("src"), &mut files);
    assert!(!files.is_empty(), "found no Rust sources — wrong cwd?");

    fn naming_in_code(files: &[PathBuf], needle: &str) -> Vec<String> {
        let mut out = Vec::new();
        for file in files {
            let Ok(src) = fs::read_to_string(file) else { continue };
            let in_code = src.lines().any(|line| {
                let t = line.trim();
                !t.starts_with("//")
                    && !t.starts_with("*")
                    && !t.starts_with("/*")
                    && t.contains(needle)
            });
            if in_code {
                out.push(rel(file));
            }
        }
        out
    }

    // The control, over the same corpus read the same way: a probe that finds nothing
    // reports a clean bill of health on a tree it is not reading.
    let serde = naming_in_code(&files, "serde::");
    assert!(
        !serde.is_empty(),
        "the probe found no `serde::` either, so it is not reading these {} files",
        files.len()
    );

    let reaching = naming_in_code(&files, SYMBOL);
    assert_eq!(
        reaching,
        vec!["ai/transport.rs".to_string()],
        "`{SYMBOL}` is reached in code from {:?}, not from ai/transport.rs alone. Every \
         provider takes an `Arc<dyn HttpTransport>` precisely so that the only socket Dibs's \
         own code opens is behind one adapter — and \"nothing you copy leaves this Mac unless \
         Ask AI is on\" is a claim about that, auditable by one grep. (The update check is \
         tauri-plugin-updater's own client and carries nothing of the user's.)",
        reaching
    );
}

#[test]
fn the_webview_never_reaches_the_backend_except_through_the_ipc_client() {
    // Mirror of the Rust-side rule, on the frontend: components importing
    // @tauri-apps/api directly would break `npm run dev:web`, which is what lets
    // UI streams work without a native build.
    let ts_root = Path::new("../src");
    if !ts_root.exists() {
        return; // running from an unexpected cwd; the npm-side check covers this
    }

    let mut files = Vec::new();
    collect_ts(ts_root, &mut files);

    let mut violations = Vec::new();
    for file in &files {
        let rel = file.to_string_lossy().replace('\\', "/");
        // The IPC client is precisely the place that is allowed to import it.
        if rel.contains("/ipc/") {
            continue;
        }
        let Ok(src) = fs::read_to_string(file) else { continue };
        for (n, line) in src.lines().enumerate() {
            let trimmed = line.trim();

            // Skip comments. An earlier version of this test matched the bare
            // string and flagged a file whose comment *documented this very rule*
            // — a lint that punishes writing down the rule it enforces is worse
            // than no lint.
            if trimmed.starts_with("//")
                || trimmed.starts_with("*")
                || trimmed.starts_with("/*")
            {
                continue;
            }

            // Only real module references count: a static import, a dynamic
            // import, or a require.
            let is_import = trimmed.contains("from '@tauri-apps/api")
                || trimmed.contains("from \"@tauri-apps/api")
                || trimmed.contains("import('@tauri-apps/api")
                || trimmed.contains("import(\"@tauri-apps/api")
                || trimmed.contains("require('@tauri-apps/api")
                || trimmed.contains("require(\"@tauri-apps/api");

            if is_import {
                violations.push(format!("{rel}:{}: {}", n + 1, trimmed));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Components must reach the backend through src/ipc/client.ts, so the \
         browser harness keeps working.\n\n{}",
        violations.join("\n")
    );
}

fn collect_ts(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_ts(&path, out);
        } else if path
            .extension()
            .is_some_and(|e| e == "ts" || e == "tsx")
        {
            out.push(path);
        }
    }
}

/// Whether a file in the same directory declares `file` as a child module through
/// `#[path = "<its name>"]` followed by a `mod …;` line — a module's tests kept in a file of their
/// own, as a child that reads the module's private state (`sync/service.rs`'s `lifecycle_tests`).
fn declared_by_path(file: &Path) -> bool {
    let (Some(dir), Some(name)) = (file.parent(), file.file_name().and_then(|n| n.to_str())) else { return false };
    let attribute = format!("#[path = \"{name}\"]");
    fs::read_dir(dir).into_iter().flatten().flatten().any(|entry| {
        let Ok(source) = fs::read_to_string(entry.path()) else { return false };
        let lines: Vec<&str> = source.lines().map(str::trim).collect();
        lines.windows(2).any(|w| w[0] == attribute && (w[1].starts_with("mod ") || w[1].starts_with("pub(crate) mod ")) && w[1].ends_with(';'))
    })
}

#[test]
fn every_source_file_is_reachable_from_a_module_declaration() {
    // An unregistered module is the worst kind of failure: `cargo test` reports
    // success because the file was never compiled, so its tests are invisible
    // rather than passing. This actually happened — 59 capture tests sat dead
    // because the module was never declared in lib.rs.
    //
    // Rule: `src/foo.rs` or `src/foo/mod.rs` must be declared in `lib.rs`;
    // `src/foo/bar.rs` must be declared in `src/foo/mod.rs`.
    let mut files = Vec::new();
    rust_files(Path::new("src"), &mut files);

    let mut orphans = Vec::new();
    for file in &files {
        let rel = rel(file);
        let parts: Vec<&str> = rel.split('/').collect();

        let (parent_decl_file, module_name) = match parts.as_slice() {
            // Entry points are not modules.
            ["lib.rs"] | ["main.rs"] => continue,
            [top] => ("src/lib.rs".to_string(), top.trim_end_matches(".rs")),
            [dir, "mod.rs"] => ("src/lib.rs".to_string(), *dir),
            [dir, leaf] => (format!("src/{dir}/mod.rs"), leaf.trim_end_matches(".rs")),
            // A deeper `dir/mod.rs` is declared by the `mod.rs` one level up, as `mod dir;`.
            // Without this arm it fell to the one below and was looked for in *itself* as
            // `mod mod` — which any `mod …;` line contains, so `actions/structure`, `ai/tools`,
            // `platform/macos` and `sync/backend` passed only because they declare children,
            // and `platform/macos/native`, which declares none, could not pass at all.
            [.., dir, "mod.rs"] => {
                let prefix = parts[..parts.len() - 2].join("/");
                (format!("src/{prefix}/mod.rs"), *dir)
            }
            // Deeper nesting: the parent directory's mod.rs owns the declaration.
            [.., parent, leaf] => {
                let prefix = parts[..parts.len() - 1].join("/");
                let _ = parent;
                (format!("src/{prefix}/mod.rs"), leaf.trim_end_matches(".rs"))
            }
            [] => continue,
        };

        let Ok(parent_src) = fs::read_to_string(&parent_decl_file) else {
            orphans.push(format!(
                "src/{rel}: expected a declaration in {parent_decl_file}, which does not exist"
            ));
            continue;
        };

        let declared = parent_src.lines().any(|line| {
            let t = line.trim();
            (t.starts_with("pub mod ") || t.starts_with("mod ") || t.starts_with("pub(crate) mod "))
                && t.contains(module_name)
                && t.ends_with(';')
        }) || declared_by_path(file);

        if !declared {
            orphans.push(format!(
                "src/{rel} is never declared — add `pub mod {module_name};` to {parent_decl_file}. \
                 Until then it is not compiled and its tests do not run."
            ));
        }
    }

    assert!(orphans.is_empty(), "{}", orphans.join("\n"));
}

#[test]
fn every_surface_declared_in_contracts_has_a_window_in_tauri_conf() {
    // A SurfaceId with no matching window label means `get_webview_window`
    // returns None at runtime and the hotkey does nothing — a failure that only
    // shows up when a user presses the key.
    let conf = fs::read_to_string("tauri.conf.json").expect("tauri.conf.json unreadable");

    // `settings` is intentionally absent for now: it opens as a regular window
    // rather than a panel, and is not declared up front.
    for label in ["clipboard", "ask"] {
        assert!(
            conf.contains(&format!("\"label\": \"{label}\"")),
            "tauri.conf.json declares no window labelled `{label}`, but \
             SurfaceId does"
        );
    }
}

#[test]
fn generated_typescript_contracts_are_present() {
    // If these are missing, the frontend has no types and `npm run typecheck`
    // fails with hundreds of errors that obscure the real cause.
    let generated = Path::new("../packages/api/src/generated");
    assert!(
        generated.exists(),
        "packages/api/src/generated is missing. Run `cargo test contracts` to \
         regenerate it from src/contracts.rs."
    );

    for expected in [
        "Clip.ts",
        "ClipKind.ts",
        "ClipFlavor.ts",
        "ClipSource.ts",
        "ActionResult.ts",
        "SurfaceId.ts",
    ] {
        assert!(
            generated.join(expected).exists(),
            "generated contract {expected} is missing; run `cargo test contracts`"
        );
    }
}

/// The tray's pause click retitles its own menu item.
///
/// **Why this is an architecture test and not a unit test in `tray.rs`.** Retitling
/// needs a `MenuItem`, a `MenuItem` needs a window server, and nothing in this
/// repository has one — so the only available proof is that the call is present in
/// the source. The first draft of this check lived inside `tray.rs` and read its own
/// file with `include_str!`, which does not work and passed with the call deleted:
/// **a source-text assertion inside the file it reads matches its own assertion
/// string.** `src.contains("item.set_text(pause_label(now_paused))")` was satisfied
/// by the literal in the `assert!` that was looking for it. Measured, by deleting
/// the production call and watching the test stay green.
///
/// So the rule this file now carries, and it generalises to every source-text check:
/// **read a file you are not written in.** `privacy.rs`'s census already does; the
/// in-file version is the trap.
///
/// **What the claim is worth.** `build` titles the item from the stored preference,
/// so a launch after a paused quit reads "Resume capturing". The menu is handed to
/// `TrayIconBuilder::menu` once and never replaced, so if the click does not retitle,
/// that word survives the resume: the menu bar says capture is off while every copy
/// is being recorded. That is the one direction a privacy control's label must never
/// fail in, and `DIBS-054` criterion 8 and `DIBS-M19` criterion 6 both assert
/// Pause → click → Resume and never the reverse — so no criterion in the suite would
/// have caught its deletion. It was absent for exactly one commit.
#[test]
fn the_tray_pause_click_retitles_its_own_item() {
    let src = fs::read_to_string("src/tray.rs").expect("src/tray.rs is readable");

    // The control: an absence proves nothing until the probe has found something.
    assert!(
        src.contains("fn pause_label(paused: bool)"),
        "the probe cannot read src/tray.rs — an absence below would be the probe's, \
         not the code's"
    );

    assert!(
        src.contains("item.0.set_text(pause_label(paused))"),
        "src/tray.rs's `retitle_pause_item` must set the title from `pause_label`. \
         Without it, a toggle that RESUMES capture leaves the menu item reading \
         \"Resume capturing\" — the menu bar telling the user capture is off while \
         it is recording."
    );

    assert!(
        src.contains("pause_label(paused_in(&settings))"),
        "`build` must title the item through `pause_label` too, or the launch title \
         and the toggle title become two independent copies of the same two words"
    );

    // BOTH writers of the key, which is the half the first version of this test missed.
    // It asserted only the tray's own click arm, and the Privacy pane writes the same
    // key through `ipc::commands::set_setting` with no handle to the menu — so a pause
    // toggled from the pane left the label saying the opposite of the truth, in the
    // unsafe direction, and this test passed.
    assert!(
        src.contains("retitle_pause_item(app, now_paused)"),
        "src/tray.rs's ID_PAUSE arm must retitle through `retitle_pause_item`"
    );
    let commands =
        fs::read_to_string("src/ipc/commands.rs").expect("src/ipc/commands.rs is readable");
    assert!(
        commands.contains("fn set_setting"),
        "the probe cannot read src/ipc/commands.rs"
    );
    assert!(
        commands.contains("crate::tray::retitle_pause_item("),
        "src/ipc/commands.rs's `set_setting` must retitle the tray's pause item when it \
         writes `clipboard.capturePaused`. The Privacy pane is the key's second writer, \
         and without this arm the menu bar can read \"Resume capturing\" over a session \
         that is recording — which is the one direction this label must never fail in."
    );
}

/// The methods of one `impl` block, as `(name, body)` with comment lines removed — so a
/// doc comment that *mentions* a call is never mistaken for one.
fn impl_methods(src: &str, header: &str) -> Vec<(String, String)> {
    let start = src
        .find(header)
        .unwrap_or_else(|| panic!("`{header}` not found — was the impl renamed?"));
    let block = &src[start + header.len()..];
    let block = &block[..block.find("\n}\n").unwrap_or(block.len())];
    let code: String = block
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    code.split("\n    fn ")
        .skip(1)
        .map(|chunk| {
            let name = chunk.split(['(', '<']).next().unwrap_or_default().to_owned();
            (name, chunk.to_owned())
        })
        .collect()
}

/// The pool must *wrap* the AppKit calls, not merely appear in the method. A body that
/// calls `Self::pasteboard().changeCount()` and then opens a pool for the arithmetic has a
/// pool and drains nothing — the s-capture verifier wrote exactly that and the presence
/// check passed. So nothing that reaches AppKit may come before the first `autoreleasepool(`.
fn assert_pool_wraps_the_calls(method: &str, body: &str) {
    const APPKIT: &[&str] = &[
        "Self::pasteboard()",
        "NSString::",
        "NSWorkspace::",
        "dataForType",
        // `platform/macos/image.rs`, whose `TIFFRepresentation` is a whole screenshot's TIFF
        // autoreleased, on the capture thread. It holds no pool of its own; its caller's must wrap it.
        "image::tiff_from_png",
    ];
    let pool = body
        .find("autoreleasepool(")
        .unwrap_or_else(|| panic!("{method} calls AppKit outside an autorelease pool"));
    for call in APPKIT {
        assert!(
            !body[..pool].contains(call),
            "{method} calls `{call}` before its autorelease pool opens"
        );
    }
}

#[test]
fn every_appkit_call_on_the_capture_path_drains_its_own_autorelease_pool() {
    // Capture and its 200 ms poll run on tokio worker threads, which never exit and have
    // no autorelease pool that is ever popped. objc2 returns these calls' results through
    // `retain_autoreleased`, which only *sometimes* keeps them out of the pool. The verifier
    // measured six 64 MB `dataForType:` reads with no pool growing the footprint 130 -> 450 MB,
    // and flat with a pool per read; 100,000 `changeCount`/`frontmostApplication` calls with
    // no pool stayed flat, so those pools are defensive (`platform/macos/clipboard.rs` module
    // docs). The effect needs a real pasteboard and a GUI session, and CI is Linux, so this
    // holds the shape instead: every method that talks to AppKit does so inside its pool.
    //
    // The method lists are pinned so a new method has to be looked at, not inherited.
    let clipboard = fs::read_to_string("src/platform/macos/clipboard.rs").unwrap();
    let methods = impl_methods(&clipboard, "impl Clipboard for MacClipboard {");
    let names: Vec<&str> = methods.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        ["change_count", "types", "read_at_most", "replace_contents", "replace_contents_counted", "file_urls", "tiff_from_png"]
    );
    for (name, body) in &methods {
        assert_pool_wraps_the_calls(&format!("MacClipboard::{name}"), body);
    }

    let focused = fs::read_to_string("src/platform/macos/focused_app.rs").unwrap();
    let methods = impl_methods(&focused, "impl FocusedApp for MacFocusedApp {");
    let names: Vec<&str> = methods.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        ["frontmost", "frontmost_process_id", "focused_selection", "selected_text"]
    );
    for (name, body) in &methods {
        // `selected_text` is Core Foundation and Accessibility only, under the Create
        // Rule with explicit releases: nothing it calls autoreleases. It is not polled.
        // `focused_selection` (the Selection row's read, 0.3.0) asks NSWorkspace for the
        // frontmost app first, so it is held to the pool like `frontmost`.
        if name == "selected_text" {
            assert!(!body.contains("objc2"), "selected_text now calls objc2; give it a pool");
            continue;
        }
        assert_pool_wraps_the_calls(&format!("MacFocusedApp::{name}"), body);
    }
}

/// Text Input Services is asked on the main thread only, because macOS 26 traps when it is asked
/// anywhere else while its input-source list refreshes (`islGetInputSourceListWithAdditions` →
/// `dispatch_assert_queue_fail`, SIGTRAP — after a layout switch, say). No behavioural test can see
/// it: nothing refreshes the list in a test, and this suite's threads are never the main one. The
/// paste's keystroke is the one path that asks it from an IPC command, and it moved off the main
/// thread once, with every test green (the verifier caught it, 2026-10-15). So the shape is held:
/// the keystroke has one home, that home is reached only from a main-thread closure, and the TIS
/// wrapper refuses to ask from any other thread.
#[test]
fn the_paste_keystroke_and_every_text_input_services_call_are_on_the_main_thread() {
    // The paste is two main-thread steps since the panel lets go of the keyboard before the
    // keystroke (`paste_clip`'s docs): `write_and_release`, which asks the layout for its key, and
    // `press_when_released`, which presses it. Each is reached only through `on_main`, and
    // `paste_clip` hands `on_main` the main thread.
    let commands = fs::read_to_string("src/ipc/commands.rs").unwrap();
    let flat = commands.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(
        flat.matches("paster.paste()").count(),
        1,
        "the keystroke has more than one home, or none — each must be sent from the main thread"
    );
    let home = flat.find("fn press_when_released(").expect("`press_when_released` is gone");
    let after_home = flat[home + 1..].find(" fn ").map_or(flat.len(), |i| home + 1 + i);
    let keystroke = flat.find("paster.paste()").unwrap();
    assert!(
        home < keystroke && keystroke < after_home,
        "the keystroke is outside `press_when_released`"
    );
    for (step, sent) in [
        (
            "press_when_released(",
            "on_main(main, move || { press_when_released(",
        ),
        ("write_and_release(", "on_main(main, move || { write_and_release("),
    ] {
        assert_eq!(
            flat.matches(step).count(),
            2,
            "`{step}` is called from somewhere other than its one main-thread closure"
        );
        assert!(flat.contains(sent), "`{step}` is no longer sent to the main thread");
    }
    assert!(
        flat.contains("let main = |job: MainJob| app.run_on_main_thread(job)"),
        "`paste_clip` no longer hands the paste's steps to the main thread"
    );

    let keylayout = fs::read_to_string("src/platform/macos/keylayout.rs").unwrap();
    let wrapper = keylayout
        .find("fn with_current_source<T>")
        .expect("the TIS wrapper is gone");
    let guard = keylayout[wrapper..]
        .find("MainThreadMarker::new().is_none()")
        .expect("the TIS wrapper no longer refuses off the main thread");
    let first_call = keylayout[wrapper..]
        .find("InputSource::current()")
        .expect("the TIS wrapper no longer asks for the input source");
    assert!(guard < first_call, "the TIS wrapper asks before it checks the thread");
}

/// `DIBS-M55` criterion 9: the delete window is a column, created by a migration.
///
/// A window kept anywhere but on the `clips` row would be emptied by the orphan sweep,
/// which unlinks every blob no `clip_flavors` row names — so "the column exists" is the
/// structural half of "a deleted clip's files survive its window". Read from
/// `migrations.rs`, a file this test is not written in (the rule above).
#[test]
fn the_delete_window_is_a_column_on_the_clips_row() {
    let migrations =
        fs::read_to_string("src/store/migrations.rs").expect("src/store/migrations.rs is readable");
    // The control: the probe can see a column it knows exists.
    assert!(migrations.contains("pinned           INTEGER NOT NULL DEFAULT 0"));
    assert!(
        migrations.contains("ALTER TABLE clips ADD COLUMN deleted_at TEXT"),
        "no migration adds `clips.deleted_at` — DIBS-M55's window has no column to live in"
    );
}

/// `DIBS-M55` criterion 10: the purge reports separately, so `EvictionReport` still
/// attributes a removal to exactly three budgets.
///
/// The obvious implementation of an expiring window is a fourth phase inside `evict_at`
/// with a `by_window` field, and `DIBS-M05` is where the claim that this list is closed is
/// asserted. An expiry is not a budget — it runs over rows the user already deleted, on
/// wall-clock time — so `store::trash::purge_trash_at` returns the report with all three at
/// zero instead.
#[test]
fn eviction_still_attributes_a_removal_to_exactly_three_budgets() {
    let clips = fs::read_to_string("src/store/clips.rs").expect("src/store/clips.rs is readable");
    let start = clips
        .find("pub struct EvictionReport {")
        .expect("the probe cannot find EvictionReport in src/store/clips.rs");
    let body = &clips[start..start + clips[start..].find('}').expect("a closing brace")];

    let reasons: Vec<&str> = body
        .lines()
        .filter_map(|line| line.trim().strip_prefix("pub by_"))
        .map(|rest| rest.split(':').next().unwrap_or_default())
        .collect();

    // The control: the struct's other fields are visible to the same probe.
    assert!(body.contains("pub removed_ids:"), "the probe read the wrong span: {body}");
    assert_eq!(
        reasons,
        ["age", "count", "bytes"],
        "EvictionReport's attribution fields changed. An expiring delete window is not a \
         budget and reports through `store::trash::purge_trash_at`, not as a fourth phase."
    );
}

/// `DIBS-M55` / `DIBS-115`: `trash::forget_on_quit` erases the whole history, so who may call
/// it is a list, written down here.
///
/// A quit the **user** asked for may: `ipc::commands::quit_by_user`, which the tray's Quit,
/// the footer's Quit and ⌘Q all reach — and `lib.rs::on_exit`, the `RunEvent::Exit` arm, which
/// is every other way a user's copy of Dibs ends: logout, restart, shutdown, Activity Monitor,
/// `osascript quit`. Nothing else may. Dibs also quits itself to hand over to another build,
/// and the updater restarts it through that handover — so `on_exit` asks
/// `instance::is_handing_over()` before it may name `forget_on_quit`, and that order is held
/// here too: an exit hook that erased unguarded would wipe a user's clipboard on an update.
#[test]
fn only_the_users_quit_doors_may_erase_the_history_on_quit() {
    const NAME: &str = "forget_on_quit";
    let mut files = Vec::new();
    rust_files(Path::new("src"), &mut files);
    assert!(!files.is_empty(), "found no Rust sources — wrong cwd?");

    let mut callers = Vec::new();
    for file in &files {
        let Ok(src) = fs::read_to_string(file) else { continue };
        let code = without_test_modules(&src);
        for at in identifier_uses(&code, NAME) {
            let line_start = code[..at].rfind('\n').map_or(0, |i| i + 1);
            let line = code[line_start..].lines().next().unwrap_or_default().trim();
            if line.starts_with("//") || line.starts_with('*') || line.contains("fn forget_on_quit") {
                continue;
            }
            callers.push(format!("{}::{}", rel(file), enclosing_fn(&code, at)));
        }
    }

    // The controls. The definition is where the probe expects it, so an empty list below
    // would mean "no callers", not "not reading the tree"; and the test module that calls it
    // is stripped, so the stripping is doing its job rather than the file being skipped.
    let trash = fs::read_to_string("src/store/trash.rs").expect("src/store/trash.rs");
    assert!(trash.contains("pub fn forget_on_quit("), "the probe cannot find the definition");
    assert!(
        identifier_uses(&trash, NAME).len() > identifier_uses(&without_test_modules(&trash), NAME).len(),
        "trash.rs's own tests call it, and stripping them removed nothing"
    );

    callers.sort();
    assert_eq!(
        callers,
        vec!["ipc/commands.rs::quit_by_user".to_string(), "lib.rs::on_exit".to_string()],
        "`forget_on_quit` erases the whole history and may be named only by a quit the user \
         asked for — called, or passed as a function. Named from {callers:?}."
    );

    // Both doors ask whether this is a handover before they may name the erase — a Quit
    // pressed during a handover's stop-capture window, or the exit the handover itself makes,
    // would otherwise empty the history the successor is about to open. And the exit arm's
    // answer must leave: a guard whose `return` was deleted is a guard in name only.
    let lib = without_test_modules(&fs::read_to_string("src/lib.rs").expect("src/lib.rs"));
    let commands = without_test_modules(&fs::read_to_string("src/ipc/commands.rs").expect("src/ipc/commands.rs"));
    for (door, body) in [
        ("lib.rs::on_exit", fn_body(&lib, "fn on_exit(")),
        ("ipc/commands.rs::quit_by_user", fn_body(&commands, "pub fn quit_by_user(")),
    ] {
        let guard = body
            .find("is_handing_over()")
            .unwrap_or_else(|| panic!("{door} never asks whether it is handing over"));
        let erase = body.find(NAME).expect("the probe read the wrong body");
        assert!(guard < erase, "{door} names forget_on_quit before it asks whether it is handing over");
    }
    let exit = fn_body(&lib, "fn on_exit(");
    let guard = exit.find("is_handing_over()").unwrap_or_default();
    let block = &exit[guard..];
    let answer = &block[..block.find('}').unwrap_or(block.len())];
    assert!(answer.contains("return"), "on_exit asks whether it is handing over and goes on regardless: {answer}");
}

/// A quit the user asked for that is refused — its erase failed, or capture would not settle —
/// leaves Dibs running, and must leave no `forget-pending` marker behind: the next launch
/// would finish an erase of a history the user went on using, perhaps with the setting off
/// (the verifier, round 3: refused quit, setting off, 40 copies, all 40 erased at the next
/// launch). Every arm of `quit_by_user` that returns an `Err` removes it.
#[test]
fn a_refused_quit_removes_the_erase_marker_before_it_says_no() {
    let commands = without_test_modules(&fs::read_to_string("src/ipc/commands.rs").expect("src/ipc/commands.rs"));
    let body = fn_body(&commands, "pub fn quit_by_user(");
    let refusals: Vec<usize> = body.match_indices("return Err(").map(|(at, _)| at).collect();
    assert!(refusals.len() >= 2, "the probe found {} refusals in quit_by_user", refusals.len());
    let mut from = 0;
    for at in refusals {
        let arm = &body[from..at];
        let start = arm.rfind("=>").unwrap_or(0);
        assert!(
            arm[start..].contains("abandon_pending_forget(&state.store)"),
            "a refusal in quit_by_user leaves the erase marker behind: {}",
            &arm[start..]
        );
        from = at + 1;
    }
}

/// `fn …` in `code` from its name to the line that closes it — a top-level item, so its closing
/// brace is the first `}` at the start of a line after it.
fn fn_body<'a>(code: &'a str, signature: &str) -> &'a str {
    let start = code.find(signature).unwrap_or_else(|| panic!("`{signature}` not found"));
    let rest = &code[start..];
    let end = rest.find("\n}\n").map_or(rest.len(), |i| i + 3);
    &rest[..end]
}

/// `clips::run_drain` deletes rows on a thread of its own, so both ways this process stops
/// owning the history must stop it: the handover, which hands the database to another copy of
/// Dibs, and `RunEvent::Exit`. Otherwise the drain can begin a pass of deletes after capture
/// has stopped — in a process whose history is now its successor's, or on its way out. Read
/// from the two functions, after capture stops in the handover (stopping the drain first would
/// let a capture's own pass leave it a backlog nobody drains — harmless on the way out, but not
/// the order the comment there gives).
#[test]
fn both_ways_this_process_stops_owning_the_history_stop_the_drain() {
    let lib = without_test_modules(&fs::read_to_string("src/lib.rs").expect("src/lib.rs"));
    assert!(lib.contains("RunEvent::Exit"), "the probe cannot find the exit arm");
    assert!(
        fn_body(&lib, "fn on_exit(").contains("stop_drain()"),
        "RunEvent::Exit does not stop the background eviction"
    );

    let instance = without_test_modules(&fs::read_to_string("src/instance.rs").expect("src/instance.rs"));
    let handover = fn_body(&instance, "fn finish_handover(");
    let stopped = handover.find("stop_capture(").expect("the probe read the wrong body");
    let drain = handover
        .find("stop_drain()")
        .expect("the handover's stop-capture path does not stop the background eviction");
    assert!(stopped < drain, "the handover stops the drain before capture");
}

/// Byte offsets where `name` appears as a whole identifier — called, referenced, or passed.
fn identifier_uses(code: &str, name: &str) -> Vec<usize> {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    code.match_indices(name)
        .filter(|(at, _)| {
            let before = code[..*at].chars().next_back();
            let after = code[at + name.len()..].chars().next();
            !before.is_some_and(ident) && !after.is_some_and(ident)
        })
        .map(|(at, _)| at)
        .collect()
}

// `without_test_modules` lives in `tests/support/source.rs`, shared with `tests/network_calls.rs`:
// one reader of "the code, without its test modules", so the two censuses cannot disagree on it.
#[path = "support/source.rs"]
mod source;
use source::without_test_modules;

/// The name of the function whose body contains `at`: the nearest `fn name(` before it.
fn enclosing_fn(code: &str, at: usize) -> String {
    let before = &code[..at];
    let mut search = before.len();
    while let Some(i) = before[..search].rfind("fn ") {
        let boundary = before[..i].chars().next_back().is_none_or(|c| !c.is_alphanumeric() && c != '_');
        if boundary {
            return before[i + 3..].split(['(', '<']).next().unwrap_or_default().trim().to_string();
        }
        search = i;
    }
    String::new()
}

#[test]
fn history_commands_run_off_the_main_thread_during_long_history_changes() {
    // A hide redacts its citing Ask messages in one transaction. Notes, saved prompts, clip
    // queries, and prepared-stack reads can all wait on that store connection, so Tauri must run
    // every command that reaches it away from AppKit's thread.
    let commands = fs::read_to_string("src/ipc/commands.rs").expect("src/ipc/commands.rs");
    for name in [
        "list_clips",
        "get_clip",
        "list_saved_prompts",
        "list_notes",
        "get_note",
        "create_note",
        "stack_drain_next",
        "stack_join",
    ] {
        let at = commands
            .find(&format!("pub fn {name}("))
            .unwrap_or_else(|| panic!("the probe cannot find `{name}`"));
        let attribute = commands[..at]
            .rfind("#[tauri::command")
            .map(|i| &commands[i..at])
            .unwrap_or_else(|| panic!("`{name}` has no command attribute"));
        assert!(
            attribute.starts_with("#[tauri::command(async)]"),
            "`{name}` can wait for the history store on the main thread: {}",
            attribute.lines().next().unwrap_or_default()
        );
    }
}

#[test]
fn prepared_stack_mutations_remain_serial_after_worker_dispatch() {
    // Moving drain and join away from AppKit lets a second command arrive while the first waits for
    // clip text or the pasteboard. Every mutating door must therefore share one transition guard,
    // and doors that can wait for it must also stay off AppKit's thread.
    let commands = fs::read_to_string("src/ipc/commands.rs").expect("src/ipc/commands.rs");
    for name in ["stack_mark", "stack_clear"] {
        let at = commands
            .find(&format!("pub fn {name}("))
            .unwrap_or_else(|| panic!("the probe cannot find `{name}`"));
        let attribute = commands[..at]
            .rfind("#[tauri::command")
            .map(|i| &commands[i..at])
            .unwrap_or_else(|| panic!("`{name}` has no command attribute"));
        assert!(
            attribute.starts_with("#[tauri::command(async)]"),
            "`{name}` can wait for another stack transition on AppKit's thread"
        );
    }
    for signature in [
        "pub fn stack_mark(",
        "pub fn stack_clear(",
        "fn apply_stack_with_write(",
    ] {
        assert!(
            fn_body(&commands, signature).contains("stack_transition()"),
            "`{signature}` can interleave with another prepared stack mutation"
        );
    }
}

/// The commands that change the delete window can take seconds on a long history — a Clear of
/// 100,000 clips took 3.9 s, its ⌘Z 5.2 s, "Erase everything now" 3.8 s (the verifier, at the
/// merge) — and a delete waits for any of them (`Store::window_lock`). A synchronous Tauri
/// command runs inline on the main thread (tauri-macros 2.6), so each of those seconds was a
/// frozen app. `#[tauri::command(async)]` runs them on the async runtime instead. Read from the
/// attribute above each one, so a later edit back to `#[tauri::command]` fails here.
#[test]
fn the_commands_that_change_the_delete_window_run_off_the_main_thread() {
    let commands = fs::read_to_string("src/ipc/commands.rs").expect("src/ipc/commands.rs");
    for name in ["clear_history", "undo_delete", "erase_history", "erase_deleted_items", "delete_clip"] {
        let at = commands
            .find(&format!("pub fn {name}("))
            .unwrap_or_else(|| panic!("the probe cannot find `{name}`"));
        let attribute = commands[..at]
            .rfind("#[tauri::command")
            .map(|i| &commands[i..at])
            .unwrap_or_else(|| panic!("`{name}` has no command attribute"));
        assert!(
            attribute.starts_with("#[tauri::command(async)]"),
            "`{name}` runs on the main thread: {}",
            attribute.lines().next().unwrap_or_default()
        );
    }
}

#[test]
fn push_clip_moves_its_history_insert_off_the_main_thread() {
    // A field answer can carry megabytes. The command itself must remain async and its tested
    // record-and-copy helper must be called from `spawn_blocking`, never directly by Tauri's
    // command executor. Tokenising removes comments and string literals from this architecture
    // check; `ipc::commands` behavior-tests the helper's four outcomes.
    let commands = without_test_modules(&fs::read_to_string("src/ipc/commands.rs").expect("src/ipc/commands.rs"));
    let flat = source::rust_tokens(&commands).join(" ");
    let start = flat
        .find("pub async fn push_clip (")
        .expect("push_clip is no longer an async command");
    let end = flat[start..]
        .find("pub async fn copy_image_text (")
        .map(|at| start + at)
        .expect("the probe cannot find the command after push_clip");
    let body = &flat[start..end];
    let blocking = body
        .find("tokio : : task : : spawn_blocking (")
        .expect("push_clip does not enter the blocking pool");
    let work = body
        .find("push_clip_on (")
        .expect("push_clip no longer runs the tested record-and-copy operation");
    assert!(blocking < work, "push_clip enters history before the blocking task");
}

/// `ask_selection` asks the frontmost application for its selection over Accessibility — two
/// messages, each of which a hung app held for AX's default six seconds — and its predecessor
/// `get_selected_text` was a synchronous command once, so on the main thread, called every time
/// the Ask tab was entered: a beachballing frontmost app froze the hotkeys, the paste and the
/// second-launch handshake with it. It runs on the async runtime, and both elements it sends to
/// are given a second (`platform/macos/focused_app.rs`, which no Linux build compiles — so its
/// source is read here).
#[test]
fn the_selection_read_for_ask_runs_off_the_main_thread_and_gives_a_hung_app_a_second() {
    let commands = fs::read_to_string("src/ipc/commands.rs").expect("src/ipc/commands.rs");
    let at = commands.find("pub fn ask_selection(").expect("the probe cannot find `ask_selection`");
    let attribute = commands[..at].rfind("#[tauri::command").map(|i| &commands[i..at]).expect("no attribute");
    assert!(
        attribute.starts_with("#[tauri::command(async)]"),
        "`ask_selection` runs on the main thread: {}",
        attribute.lines().next().unwrap_or_default()
    );

    let source = fs::read_to_string("src/platform/macos/focused_app.rs").expect("focused_app.rs");
    let body = &source[source.find("fn selected_text(").expect("selected_text")..];
    let body = &body[..body.find("\n    }\n}").expect("the end of selected_text")];
    let sends: Vec<usize> = body.match_indices("AXUIElementCopyAttributeValue(").map(|(i, _)| i).collect();
    assert_eq!(sends.len(), 2, "the probe expects two Accessibility reads: {body}");
    for (element, send) in [("system", sends[0]), ("focused", sends[1])] {
        let timeout = format!("AXUIElementSetMessagingTimeout({element}");
        let set = body.find(&timeout).unwrap_or_else(|| panic!("no timeout is set on `{element}`"));
        assert!(set < send, "`{element}`'s timeout is set after the read it bounds");
    }
    assert!(source.contains("const AX_TIMEOUT: f32 = 1.0;"), "the timeout is not one second");
}

/// DIBS-068. `clips::sweep_orphaned_blobs` had a doc comment, tests and no production caller,
/// while `capture::pipeline` and `store::clips` both named it as the backstop for the blobs a
/// crash leaves — so those files stayed on disk for good, outside the byte budget. No unit test
/// can see a launch, so the shape is held: the launch path starts the sweep after the store is
/// open (its migrations run inside `open_or_recover`) and after the cut-short erasures are
/// finished, which unlink their own files first.
///
/// Both halves of the launch go through `startup` since the stability round's merge: the
/// erasures as `finish_interrupted_erasures` (stab-fix-updater, which holds them back while
/// `settings.json` cannot be read) and the sweep as `sweep_orphaned_blobs`, which waits for the
/// same reason. So the order is read from `lib.rs` by those names, and the root the sweep is
/// given from `startup.rs`.
#[test]
fn the_orphaned_blob_sweep_runs_at_launch_once_the_store_is_open() {
    let lib = without_test_modules(&fs::read_to_string("src/lib.rs").expect("src/lib.rs"));
    let flat = lib.split_whitespace().collect::<Vec<_>>().join(" ");
    // Calls, not mentions: the comments beside them name both functions.
    assert!(!flat.contains("sweep_at_launch("), "the launch sweep is started round the safe mode");
    let uses: Vec<usize> = flat.match_indices("sweep_orphaned_blobs(").map(|(at, _)| at).collect();
    assert_eq!(uses.len(), 1, "the launch sweep is started {} times", uses.len());
    let opened = flat.find("open_or_recover(").expect("the probe cannot find the store opening");
    let erased = flat
        .find("finish_interrupted_erasures(")
        .expect("the probe cannot find the cut-short erase on quit and Clear");
    assert!(opened < uses[0], "the sweep starts before the store is open");
    assert!(erased < uses[0], "the sweep starts before the erasures it follows");
    assert!(
        flat.contains("startup::sweep_orphaned_blobs(&store, &settings, &config_dir)"),
        "the sweep is not given the root capture writes blobs under, or the settings it waits on"
    );

    let startup = without_test_modules(&fs::read_to_string("src/startup.rs").expect("src/startup.rs"));
    let flat = startup.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(flat.matches("sweep_at_launch(").count(), 1, "startup starts the sweep once");
    assert!(
        flat.contains("sweep_at_launch(store.clone(), app_data_dir.to_path_buf())"),
        "startup does not hand the sweep the directory it was given"
    );
    let erasures = &flat[flat.find("fn finish_interrupted_erasures(").expect("the probe cannot find the erasures")..];
    assert!(erasures.contains("finish_pending_forget(") && erasures.contains("finish_pending_clear("));
}

/// The panel is placed by setting the `NSPanel`'s frame, never through Tauri's size and position
/// setters.
///
/// tao 0.35.3 does not apply those when asked: it queues `setContentSize:` and
/// `setFrameTopLeftPoint:` on the main queue with `dispatch_async`, even from the main thread
/// (`platform_impl/macos/util/async.rs`, `window.rs:728-760`). `MacPanel::show` orders the panel
/// front synchronously, so a placement through them showed the panel at its old frame and moved
/// it a moment later — onto the other display, with two — and the Space check, its repair and the
/// `panel shown` log line all read the frame being left (review, 2026-10-26). The startup restore
/// had the same flaw against a show inside `setup`. A source check because no test here has a
/// window server to watch the jump; read from outside the files, per the rule above.
#[test]
fn the_panel_is_never_placed_through_taos_queued_setters() {
    for (path, control) in [
        ("src/platform/macos/panel.rs", "setFrame_display("),
        ("src/window_state.rs", "fn restore_target("),
    ] {
        let src = without_test_modules(
            &fs::read_to_string(path).unwrap_or_else(|e| panic!("{path} is unreadable: {e}")),
        );
        for setter in [".set_size(", ".set_position(", ".set_outer_position(", ".set_inner_size("] {
            assert!(
                !src.contains(setter),
                "{path} places a window with `{setter}`, which tao only queues — set the \
                 NSPanel's frame (`MacPanel::reposition`)"
            );
        }
        // The control: the probe had the file it means, so the absences above are the code's.
        assert!(src.contains(control), "the probe cannot find `{control}` in {path}");
    }
}

/// Every menu-bar item that puts the hub on screen tells the webview so with `surface:shown`.
///
/// That event is where a reopen resets — the cursor back to the top, a stale toast cleared — and
/// *Clear history…* and a refused *Quit* showed the hub without it, so a hub opened from either
/// came back with the last visit's cursor and toast (review, 2026-10-26). The hotkey, double-tap,
/// *Settings…* and the handover all send it. A source check, as the pause title's is: the tray's
/// handler needs a running app and a menu, which no test here has.
#[test]
fn every_tray_item_that_shows_the_hub_announces_it() {
    let src = without_test_modules(&fs::read_to_string("src/tray.rs").expect("src/tray.rs"));
    let shows: Vec<usize> = ["panels.show(", "panels.toggle("]
        .iter()
        .flat_map(|call| src.match_indices(call).map(|(at, _)| at).collect::<Vec<_>>())
        .collect();
    // The control: the probe found the shows it is about — Open/Ask, Clear, Quit.
    assert!(shows.len() >= 3, "the probe found {} shows in src/tray.rs", shows.len());
    for at in shows {
        // The announcement belongs to the same arm: before the next arm of `on_menu_event`'s
        // match, which starts at its indentation.
        let rest = &src[at..];
        let end = ["\n        ID_", "\n        other =>"]
            .iter()
            .filter_map(|next| rest.find(next))
            .min()
            .unwrap_or_else(|| panic!("the probe cannot find the arm after the show at {at}"));
        let arm = &rest[..end];
        assert!(
            arm.contains("emit_surface_shown"),
            "a tray item shows the hub without `surface:shown`:\n{}",
            arm.lines().take(3).collect::<Vec<_>>().join("\n")
        );
    }
}

/// The webview is granted no window verb it does not use.
///
/// `capabilities/default.json` granted `show`, `hide`, `close`, `set-position`, `set-size` and
/// `set-focus` on both windows, and the front end calls none of them: it reaches Rust through
/// `invoke` and `listen` alone (`the_webview_never_reaches_the_backend_except_through_the_ipc_client`).
/// Each was a door left open for any script that got into a webview — `close` destroys a panel
/// that is built once at startup, for the rest of the session; `set-focus` activates Dibs and
/// takes the focus paste-back depends on; `show` and the setters go round `MacPanel` (review,
/// 2026-10-26). `start-dragging` stays: `data-tauri-drag-region` is how the panel is moved. The
/// read grants, which `core:default` already includes, are left alone. A `deny-` takes a verb
/// away, so it is always allowed here (`a_double_click_on_the_chrome_cannot_resize_a_window`).
#[test]
fn the_webview_is_granted_no_window_verb_it_does_not_use() {
    let caps: serde_json::Value = serde_json::from_str(
        &fs::read_to_string("capabilities/default.json").expect("capabilities/default.json"),
    )
    .expect("capabilities/default.json is JSON");
    let granted: Vec<&str> = caps["permissions"]
        .as_array()
        .expect("a permissions list")
        .iter()
        .filter_map(|p| p.as_str())
        .collect();
    // The control: the probe reads the list it means.
    assert!(granted.contains(&"core:default"), "{granted:?}");

    const READS: &[&str] = &[
        "allow-current-monitor",
        "allow-available-monitors",
        "allow-outer-size",
        "allow-outer-position",
        "allow-scale-factor",
    ];
    for permission in granted {
        let Some(verb) = permission.strip_prefix("core:window:") else {
            continue;
        };
        assert!(
            verb == "allow-start-dragging" || verb.starts_with("deny-") || READS.contains(&verb),
            "the webview is granted `{permission}`, which nothing in src/ calls"
        );
    }
}

/// A double-click on the chrome never resizes a window, and every undecorated window can be moved.
///
/// Tauri's drag script (`drag.js`, Tauri 2.11.5) turns a double-click in a
/// `data-tauri-drag-region` into `internal_toggle_maximize` — on macOS at the mouse-up — and
/// `core:default` allows it. `"maximizable": false` stops only half of what that does. The command
/// (`window/plugin.rs`) *un*-maximizes any resizable window that reads as maximized, and tao reads
/// a window without a title bar as maximized whenever its frame is the size of its screen's visible
/// frame (`is_zoomed`, tao 0.35.3 `platform_impl/macos/window.rs`). The panel is resizable and
/// borderless, and `MacPanel::reposition`'s clamp makes it exactly that size whenever the user's
/// size is bigger than the screen it opens on. The un-maximize then sets the frame tao keeps for
/// it, which tao only records when it maximizes — so the default, 800×600 at (50, 50), the corner
/// of the primary display. With the chrome a drag region from end to end (FX-DRAG, 2026-10-30), a
/// double-click on a footer was all it took. So the verb is denied: a deny outranks an allow
/// (`ipc/authority.rs`, `resolve_access`), and Tauri refuses it before it runs.
///
/// **Every** capability denies it, not only `default.json`: `stickies.json` was safe only because it
/// grants no `core:default`, and the next file to grant it would not be (re-check of fx-drag,
/// 2026-10-30, #23). The page stops the double-click's mouse-up before the script sees it
/// (`src/ui/dragRegion.ts`); this is the floor under that.
///
/// And every undecorated window is in a capability that lets it be dragged — those
/// `tauri.conf.json` builds, and the stickies, built at run time as `sticky-<note id>`
/// (`stickies::LABEL_PREFIX`, `.decorations(false)`): with no title bar, a drag region is its only
/// handle, and a window left out of the capability would have one that does nothing.
#[test]
fn a_double_click_on_the_chrome_cannot_resize_a_window() {
    let mut capabilities: Vec<(String, Vec<String>, Vec<String>)> = Vec::new();
    for entry in fs::read_dir("capabilities").expect("capabilities/").flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let name = path.display().to_string();
        let caps: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).expect("a capability")).expect("JSON");
        let strings = |key: &str| -> Vec<String> {
            caps[key]
                .as_array()
                .unwrap_or_else(|| panic!("{name} has a `{key}` list"))
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        };
        let (windows, permissions) = (strings("windows"), strings("permissions"));
        capabilities.push((name, windows, permissions));
    }
    // The control: the probe reads the files it means.
    assert!(capabilities.len() >= 2, "{capabilities:?}");

    for (name, _, granted) in &capabilities {
        assert!(
            granted.iter().any(|p| p == "core:window:deny-internal-toggle-maximize"),
            "{name}: a double-click on a drag region may resize a window: {granted:?}"
        );
    }

    // Tauri's window patterns: a label, or a prefix ending in `*`.
    let draggable = |label: &str| {
        capabilities.iter().any(|(_, windows, granted)| {
            granted.iter().any(|p| p == "core:window:allow-start-dragging")
                && windows.iter().any(|w| match w.strip_suffix('*') {
                    Some(prefix) => label.starts_with(prefix),
                    None => w == label,
                })
        })
    };

    let conf: serde_json::Value = serde_json::from_str(
        &fs::read_to_string("tauri.conf.json").expect("tauri.conf.json"),
    )
    .expect("tauri.conf.json is JSON");
    let windows = conf["app"]["windows"].as_array().expect("a windows list");
    // The control: the probe reads the windows it means.
    assert!(windows.len() >= 2, "{windows:?}");
    let mut undecorated: Vec<String> = windows
        .iter()
        .filter(|w| w["decorations"].as_bool() == Some(false))
        .map(|w| w["label"].as_str().expect("a label").to_owned())
        .collect();

    let stickies = fs::read_to_string("src/stickies/mod.rs").expect("src/stickies/mod.rs");
    let prefix = stickies
        .split("pub const LABEL_PREFIX: &str = \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("stickies::LABEL_PREFIX");
    let builder = fs::read_to_string("src/stickies/commands.rs").expect("src/stickies/commands.rs");
    assert!(builder.contains(".decorations(false)"), "the probe's premise: a sticky has no title bar");
    undecorated.push(format!("{prefix}0192f3a0-0000-7000-8000-00000000000a"));

    for label in &undecorated {
        assert!(
            draggable(label),
            "the undecorated window `{label}` is in no capability that lets it be dragged: {capabilities:?}"
        );
    }
}

/// The `.swift` files under `src-tauri/swift/`, read as text.
fn swift_sources() -> Vec<(String, String)> {
    fn walk(dir: &Path, out: &mut Vec<(String, String)>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "swift") {
                let text = fs::read_to_string(&path).unwrap_or_default();
                out.push((path.to_string_lossy().replace('\\', "/"), text));
            }
        }
    }
    let mut out = Vec::new();
    walk(Path::new("swift"), &mut out);
    out
}

/// The Swift bridge is reached from one Rust module, `platform/macos/native/`.
///
/// Every `@_cdecl` the Swift exports is a raw C symbol, and an `extern "C"` block naming one
/// carries no `use` line — so `native_apis_are_confined_to_the_macos_platform_module` above
/// cannot see a second declaration in, say, `ai/apple.rs`, and the bridge would stop being one
/// seam that A1's fake can stand in for (AGENTS.md §1.5). So each exported name is counted in
/// code, the way `the_secure_input_read_does_not_escape_the_macos_module` counts its symbol.
#[test]
fn the_swift_bridge_is_named_only_in_platform_macos_native() {
    let swift = swift_sources();
    let exported: Vec<String> = swift
        .iter()
        .flat_map(|(_, text)| text.lines())
        .filter_map(|line| {
            let rest = line.trim().strip_prefix("@_cdecl(\"")?;
            Some(rest.split('"').next()?.to_string())
        })
        .collect();
    // The control: the probe found the bridge it means, so an empty list below is the tree's
    // answer and not the probe's.
    assert!(
        exported.iter().any(|name| name == "dibs_on_device_model_availability"),
        "found no `@_cdecl` exports in {} Swift files — wrong cwd, or the bridge moved",
        swift.len()
    );

    let mut files = Vec::new();
    rust_files(Path::new("src"), &mut files);
    for name in &exported {
        let naming: Vec<String> = files
            .iter()
            .filter(|file| {
                fs::read_to_string(file).is_ok_and(|src| {
                    src.lines().any(|line| {
                        let t = line.trim();
                        !t.starts_with("//") && !t.starts_with('*') && t.contains(name.as_str())
                    })
                })
            })
            .map(|file| rel(file))
            .collect();
        assert!(!naming.is_empty(), "`{name}` is exported by the Swift and declared by no Rust");
        for file in &naming {
            assert!(
                file.starts_with("platform/macos/native/"),
                "`{name}` is named in src/{file}, outside platform/macos/native/ — the one module \
                 the Swift bridge is reached through"
            );
        }
    }
}

/// Every symbol the Swift bridge exports is declared in Rust by the same name, and every one is
/// `dibs_`-prefixed.
///
/// A Swift `@_cdecl("x")` and a Rust `fn x(` in an `extern "C"` block are joined only by the
/// linker, on the Mac. A rename that took one side and not the other (the crate's rename to `dibs`
/// moved every one of them) compiles on Linux, where no Swift is built, and shows only as an
/// undefined symbol at the Mac link. So the two lists are held equal here, where `cargo test`
/// on any machine catches it.
#[test]
fn every_swift_export_is_declared_in_rust_by_the_same_name() {
    let mut exported = Vec::new();
    let dir = fs::read_dir("swift/DibsNative").expect("swift/DibsNative: the Swift package moved or was renamed");
    for entry in dir.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "swift") {
            continue;
        }
        let text = fs::read_to_string(&path).expect("a Swift source");
        for line in text.lines() {
            if let Some(rest) = line.trim().strip_prefix("@_cdecl(\"") {
                exported.push((path.file_name().unwrap().to_string_lossy().into_owned(), rest.split('"').next().unwrap().to_string()));
            }
        }
    }
    // The control: the package holds the bridge's exports, so an empty list is not a pass.
    assert!(exported.len() >= 10, "found only {} `@_cdecl` exports in swift/DibsNative", exported.len());

    let mut declared = String::new();
    for entry in fs::read_dir("src/platform/macos/native").expect("src/platform/macos/native").flatten() {
        if entry.path().extension().is_some_and(|e| e == "rs") {
            declared.push_str(&fs::read_to_string(entry.path()).expect("a Rust source"));
        }
    }
    for (file, name) in &exported {
        assert!(name.starts_with("dibs_"), "{file}: `{name}` is exported without the `dibs_` prefix");
        assert!(
            declared.contains(&format!("fn {name}(")),
            "{file}: `{name}` is exported by the Swift and declared by no `fn {name}(` in platform/macos/native/"
        );
    }
}

/// The bridge never names Apple's off-device model.
///
/// Ask on by default rests on one claim: Apple's model runs **on this Mac**, so the reason
/// for "off by default" — that a question leaves the machine — does not apply (the next-round
/// plan, 2026-10-28). FoundationModels also offers a model that runs on Apple's servers
/// (`PrivateCloudComputeLanguageModel`, in the macOS 27 SDK). A Swift line that named it would
/// make the claim false while every Rust test stayed green, so the name is refused anywhere in
/// the Swift sources, comments included — the bridge's own header says what it avoids without
/// spelling it.
#[test]
fn the_swift_bridge_never_names_the_off_device_model() {
    let swift = swift_sources();
    // The control: these are the sources that ask the on-device model.
    assert!(
        swift.iter().any(|(_, text)| text.contains("SystemLanguageModel")),
        "found no Swift that asks `SystemLanguageModel` in {} files — wrong cwd?",
        swift.len()
    );
    for (path, text) in &swift {
        for (n, line) in text.lines().enumerate() {
            assert!(
                !line.contains("PrivateCloudCompute"),
                "{path}:{}: names Apple's off-device model: {}",
                n + 1,
                line.trim()
            );
        }
    }
}

/// The bridge reads a date's parts on the Gregorian calendar, never the user's.
///
/// Rust works out a reminder's day and time with `jiff` — the ISO calendar, which is the
/// Gregorian one — and hands EventKit `2026`, `10`, `27`, `17:00` (`agenda::store::DueParts`).
/// `Calendar.current` is whatever calendar the Mac is set to, and on a Mac in Thailand that is the
/// Buddhist one by default (as it can be the Japanese or an Islamic one elsewhere): `2026` there is
/// 1483 in the Gregorian count, so the alarm of "remind me at 5 to call Sam" would be set five
/// centuries in the past and never ring. So the Swift names the calendar it means, every time.
#[test]
fn the_swift_bridge_reads_dates_on_the_gregorian_calendar_not_the_users() {
    let swift = swift_sources();
    // The control: the source that turns a reminder's parts into a date.
    assert!(
        swift.iter().any(|(_, text)| text.contains("dueDateComponents")),
        "found no Swift that sets a reminder's due date in {} files — wrong cwd, or the bridge moved",
        swift.len()
    );
    for (path, text) in &swift {
        for (n, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            for named in ["Calendar.current", "Calendar.autoupdatingCurrent", "NSCalendar.current"] {
                assert!(
                    !code.contains(named),
                    "{path}:{}: `{named}` reads a date on the user's calendar: {}",
                    n + 1,
                    line.trim()
                );
            }
        }
    }
}

/// Upgrade #4 (0.4.0): every Tauri command that reaches sync runs off the main thread. A
/// synchronous command runs ON it, and a hook there waited for the queue's door, which waits for a
/// round's commit — so a pin, a hide or a rename froze the app while a large first sync committed;
/// and `set_setting` started sync there, Keychain read, folder walk and all. So: every command whose
/// body reaches `sync::service` is `async`, none of them starts sync itself (a start is signalled
/// to the sync thread, `SyncService::request_start`), and the computer's name the devices list
/// shows — a `scutil` run — is read on the sync thread, not in the launch's setup.
///
/// Commands in files another stream owns are named below with why, and converted there; the list
/// can only shrink.
#[test]
fn every_command_that_reaches_sync_runs_off_the_main_thread() {
    const REACHES_SYNC: &[&str] = &["sync::service::", "SyncService", "tell_sync("];
    // Empty: FX-B's board and snippet commands are async since fx-b040. An entry excuses a command
    // that still reaches sync on the main thread, with why; the probe fails on one that is async.
    const NOT_YET: &[(&str, &str)] = &[];
    let mut reaching = 0usize;
    let mut offenders = Vec::new();
    let mut backup_switch = None;
    for file in ["src/ipc/commands.rs", "src/boards/commands.rs", "src/snippets/commands.rs", "src/sync/commands.rs"] {
        let source = fs::read_to_string(file).expect(file);
        for (at, _) in source.match_indices("#[tauri::command") {
            // Only an attribute is a command: nothing but indentation before it on its line. A
            // string, a comment or a doc that names the attribute is not one, and the "body" read
            // after it — to the next unindented `}` — runs on through whatever tests follow.
            let line = &source[source[..at].rfind('\n').map_or(0, |n| n + 1)..at];
            if !line.trim().is_empty() {
                continue;
            }
            let rest = &source[at..];
            let attribute = rest.lines().next().unwrap_or_default();
            let Some(fn_at) = rest.find("fn ") else { continue };
            let name: String = rest[fn_at + 3..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            let body = &rest[..rest.find("\n}\n").unwrap_or(rest.len())];
            if !REACHES_SYNC.iter().any(|call| body.contains(call)) {
                continue;
            }
            reaching += 1;
            let is_async = attribute.starts_with("#[tauri::command(async") || rest[..fn_at].contains("async ");
            let excused = NOT_YET.iter().any(|(n, _)| *n == name);
            if !is_async && !excused {
                offenders.push(format!("{file}: `{name}` reaches sync on the main thread"));
            }
            assert!(!(is_async && excused), "{file}: `{name}` is async now — take it off NOT_YET");
            assert!(!body.contains(".start()"), "{file}: `{name}` starts sync on its own thread; signal it (`request_start`)");
            if body.contains("sync::service::BACKUP_KEY") {
                backup_switch = Some((name.clone(), is_async, body.contains(".request_start()")));
            }
        }
    }
    // FX-S2's re-check: the backup switch, on a Mac with no key, makes the key and seeds the
    // history. Its command must be one this probe sees, async, and only ask for the start.
    assert_eq!(
        backup_switch,
        Some(("set_setting".to_owned(), true, true)),
        "the backup switch's command is not an async one that signals the sync thread"
    );
    assert!(reaching >= 20, "the probe found only {reaching} commands that reach sync — wrong cwd, or the hooks moved");
    for (name, why) in NOT_YET {
        assert!(why.len() > name.len() && why.contains(' '), "`{name}` needs a reason");
    }
    assert!(offenders.is_empty(), "{}", offenders.join("\n"));
    let lib = fs::read_to_string("src/lib.rs").expect("src/lib.rs");
    assert!(!lib.contains("computer_name()"), "the launch's setup reads the computer's name on the main thread");
}

/// The final round's L7 (final-regressions #6): every sync command answers the clipboard panel
/// only. The Ask window has the same capabilities and draws a model's output; it must not ask for
/// the recovery code, erase the synced copy, say a Mac was lost, join, move the folder or forget a
/// Mac. Read from the source: each `sync_*` command registered in `lib.rs` takes the webview it was
/// called from, and its body's first statement is `require_panel(webview.label())?;` — and the gate
/// `sync::commands` uses is the shell's own test of the same label (`sync/` may not name `ipc`,
/// `tests/sync_scope.rs`).
#[test]
fn every_sync_command_takes_its_webview_and_answers_only_the_panel() {
    let lib = fs::read_to_string("src/lib.rs").expect("src/lib.rs");
    let files = [
        ("sync::commands::", without_test_modules(&fs::read_to_string("src/sync/commands.rs").expect("src/sync/commands.rs"))),
        ("ipc::commands::", without_test_modules(&fs::read_to_string("src/ipc/commands.rs").expect("src/ipc/commands.rs"))),
    ];
    let mut checked = 0;
    for (prefix, code) in &files {
        for (at, _) in lib.match_indices(&format!("{prefix}sync_")) {
            let name: String = lib[at + prefix.len()..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            let synchronous = format!("pub fn {name}(");
            let asynchronous = format!("pub async fn {name}(");
            let start = code
                .find(&asynchronous)
                .or_else(|| code.find(&synchronous))
                .unwrap_or_else(|| panic!("the probe cannot find `{name}`"));
            let signature = &code[start..start + code[start..].find('{').expect("a body")];
            assert!(signature.contains("webview: Webview") || signature.contains("webview: tauri::Webview"), "`{name}` does not take its webview");
            let body = code[start + signature.len() + 1..].trim_start();
            assert!(body.starts_with("require_panel(webview.label())?;"), "`{name}` does not ask require_panel first: {}", body.lines().next().unwrap_or_default());
            checked += 1;
        }
    }
    assert!(checked >= 20, "the probe found only {checked} sync commands in lib.rs");
    // Both gates are the same test of the same label.
    for (_, code) in &files {
        let gate = fn_body(code, "fn require_panel(");
        assert!(gate.contains("SurfaceId::Clipboard.label()"), "a require_panel that is not the panel's: {gate}");
    }
}

fn sync_command_uses_dedicated_thread(code: &str, name: &str) -> bool {
    let body = fn_body(code, &format!("fn {name}("));
    source::rust_tokens(body)
        .windows(2)
        .any(|tokens| tokens[0] == "on_sync_thread" && tokens[1] == "(")
}

#[test]
fn dismissing_a_sync_note_runs_on_the_dedicated_sync_thread() {
    // R11A-1: a round holds SyncService.inner across a folder pass. Waiting for that lock on a
    // shared Tauri worker can stall unrelated async commands, so even this small database write
    // must cross the same dedicated-thread boundary as the other sync commands.
    let code = without_test_modules(&fs::read_to_string("src/sync/commands.rs").expect("src/sync/commands.rs"));
    assert!(
        sync_command_uses_dedicated_thread(&code, "sync_dismiss_note"),
        "sync_dismiss_note runs its database write on Tauri's shared async worker"
    );
}

#[test]
fn copying_a_sync_recovery_code_runs_on_the_dedicated_sync_thread() {
    // R11A-2: recovering the code can wait on Keychain, rewrite the nests file, or run a complete
    // first round. None of that work may occupy one of Tauri's shared async workers.
    let code = without_test_modules(&fs::read_to_string("src/ipc/commands.rs").expect("src/ipc/commands.rs"));
    assert!(
        sync_command_uses_dedicated_thread(&code, "sync_copy_recovery_code"),
        "sync_copy_recovery_code runs Keychain and sync file work on Tauri's shared async worker"
    );
}

#[test]
fn every_sync_command_runs_its_work_on_the_dedicated_sync_thread() {
    // R11A-3: exercising a helper proves only the helper. Read every registered command's own body
    // so replacing `sync_upload_size` (or any later command) with a direct service call fails here.
    let lib = fs::read_to_string("src/lib.rs").expect("src/lib.rs");
    let files = [
        ("sync::commands::", without_test_modules(&fs::read_to_string("src/sync/commands.rs").expect("src/sync/commands.rs"))),
        ("ipc::commands::", without_test_modules(&fs::read_to_string("src/ipc/commands.rs").expect("src/ipc/commands.rs"))),
    ];
    let mut checked = 0;
    for (prefix, code) in &files {
        for (at, _) in lib.match_indices(&format!("{prefix}sync_")) {
            let name: String = lib[at + prefix.len()..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            assert!(
                sync_command_uses_dedicated_thread(code, &name),
                "{name} does not route its own body through on_sync_thread"
            );
            checked += 1;
        }
    }
    assert!(checked >= 20, "the probe found only {checked} registered sync commands");
}

/// The commands the panel sends in turn — each family's through one `commandQueue()`
/// (`src/surfaces/clipboard/inTurn.ts`), waiting for each to answer before the next — read from
/// their TypeScript, file by file.
///
/// Every use is accounted for, or the probe fails (the UI re-check, #20): a queue is made only as
/// `const NAME = commandQueue(`, and every later use of `NAME` is a command sent
/// (`NAME(() => invoke…('name'`), the settings barrier (`NAME(() => Promise.resolve())`) or a
/// subscription to late answers (`NAME.onLate(`). Anything else — a queue made another way, a send
/// through a variable — is a use this probe cannot read, not one it may skip. Comments and imports
/// are not uses.
fn queued_commands() -> Vec<(String, String)> {
    fn ident(c: char) -> bool {
        c.is_ascii_alphanumeric() || c == '_' || c == '$'
    }
    let mut files = Vec::new();
    collect_ts(Path::new("../src"), &mut files);
    files.sort();
    let mut out = Vec::new();
    for file in files {
        let name = file.to_string_lossy().replace('\\', "/").trim_start_matches("../").to_owned();
        if name.contains(".test.") || name.ends_with("/inTurn.ts") {
            continue;
        }
        let raw = fs::read_to_string(&file).expect("a TypeScript file");
        // The code alone: no comment line, no import.
        let source: String = raw
            .lines()
            .filter(|line| {
                let t = line.trim_start();
                !(t.starts_with("//") || t.starts_with("/*") || t.starts_with('*') || t.starts_with("import ") || t.contains(" from '"))
            })
            .collect::<Vec<_>>()
            .join("\n");
        let mut queues = Vec::new();
        for (at, _) in source.match_indices("commandQueue(") {
            let line = source[..at].rsplit('\n').next().unwrap_or_default().trim();
            let queue = line.strip_prefix("const ").and_then(|rest| rest.strip_suffix(" =")).map(str::trim);
            match queue {
                Some(queue) if !queue.is_empty() && queue.chars().all(ident) => queues.push(queue.to_owned()),
                _ => panic!("{name}: a command queue this probe cannot read: `{line}commandQueue(`"),
            }
        }
        for queue in queues {
            for (at, _) in source.match_indices(queue.as_str()) {
                let before = source[..at].chars().next_back();
                let after = &source[at + queue.len()..];
                if before.is_some_and(|c| ident(c) || c == '.') || after.chars().next().is_some_and(ident) {
                    continue;
                }
                if after.starts_with(" = commandQueue(") || after.starts_with(".onLate(") {
                    continue;
                }
                let Some(sent) = after.strip_prefix("(() =>") else {
                    panic!("{name}: a use of the queue `{queue}` this probe cannot read: `{queue}{}`", &after[..after.len().min(40)]);
                };
                let sent = sent.trim_start();
                if sent.starts_with("Promise.resolve())") {
                    continue;
                }
                let Some(call) = sent.strip_prefix("invoke") else {
                    panic!("{name}: `{queue}` sends something this probe cannot read: `{}`", &sent[..sent.len().min(40)]);
                };
                let quoted = &call[call.find('(').expect("an invoke's call") + 1..];
                let command: String = quoted.trim_start().strip_prefix('\'').unwrap_or_default().chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                assert!(!command.is_empty(), "{name}: a queued invoke this probe cannot read");
                out.push((name.clone(), command));
            }
        }
    }
    out
}

/// ff1's re-check: a command that panics is never answered (tauri's `return_task` catches nothing,
/// and release builds unwind), so one panic held every later command of its family's queue until
/// Dibs was quit. Every command a queue sends wraps its whole body in `ipc::answered`, under its
/// own name, so a panic is an error answer and the queue goes on.
#[test]
fn every_command_a_panel_queue_sends_answers_even_when_it_panics() {
    let queued = queued_commands();
    let mut rust = Vec::new();
    rust_files(Path::new("src"), &mut rust);
    let sources: Vec<(String, String)> = rust.iter().map(|p| (rel(p), fs::read_to_string(p).expect("a Rust file"))).collect();
    let mut offenders = Vec::new();
    for (ts, command) in &queued {
        // The command, not a store function of the same name (`store::boards::boards_for_clip`).
        let signature = format!("\npub fn {command}(");
        let is_command = |source: &str, at: usize| source[..at].lines().last().is_some_and(|line| line.starts_with("#[tauri::command"));
        let Some((file, source, at)) = sources
            .iter()
            .find_map(|(f, s)| s.match_indices(&signature).map(|(at, _)| at).find(|&at| is_command(s, at)).map(|at| (f, s, at)))
        else {
            offenders.push(format!("{ts} sends `{command}`, and no `#[tauri::command]` `pub fn {command}(` was found"));
            continue;
        };
        let open = at + source[at..].find(" {\n").expect("a body");
        let body = &source[open + 3..at + source[at..].find("\n}\n").expect("the body's end")];
        if !body.trim_start().starts_with(&format!("answered(\"{command}\", ||")) {
            offenders.push(format!("{file}: `{command}` (sent in turn by {ts}) does not answer through `answered(\"{command}\", ||`"));
        }
    }
    // Pinned per file (the UI re-check, #20): a command added to a queue changes a count here, and
    // so is seen; a floor below the total let a family go missing unnoticed.
    const PER_FILE: &[(&str, usize)] = &[
        ("src/surfaces/clipboard/boards/boardsIpc.ts", 12),
        ("src/surfaces/clipboard/clipboardIpc.ts", 3),
        ("src/surfaces/clipboard/notesIpc.ts", 8),
        ("src/surfaces/clipboard/snippets/snippetsIpc.ts", 10),
        ("src/surfaces/settings/settingsIpc.ts", 1),
        ("src/surfaces/stickies/stickiesIpc.ts", 12),
    ];
    let mut counted: Vec<(String, usize)> = Vec::new();
    for (file, _) in &queued {
        match counted.iter_mut().find(|(f, _)| f == file) {
            Some((_, n)) => *n += 1,
            None => counted.push((file.clone(), 1)),
        }
    }
    let expected: Vec<(String, usize)> = PER_FILE.iter().map(|(f, n)| ((*f).to_owned(), *n)).collect();
    assert_eq!(counted, expected, "the commands each file sends in turn changed: {queued:?}");
    assert_eq!(queued.len(), 46);
    assert!(offenders.is_empty(), "{}", offenders.join("\n"));
}

/// Settings holds the panel's hotkeys off the panel's own chords, and leaves the global ones alone —
/// the chords the system registers for every app (`src/surfaces/clipboard/keymap/fixedChords.ts`'s
/// `GLOBAL_HOTKEYS`). The UI re-check, #19: that side was "every `hotkey.*` but `hotkey.surface.*`",
/// so the stickies' global `hotkey.stickies.toggle` was judged a key of the panel's. The list is
/// named one by one now, and held here to what Rust registers: the surfaces' chords, and every other
/// chord bound with the registry outside `hotkeys/` — today the stickies' alone.
#[test]
fn settings_knows_every_hotkey_the_system_registers_for_every_app() {
    use dibs_lib::contracts::SurfaceId;
    let ts = fs::read_to_string("../src/surfaces/clipboard/keymap/fixedChords.ts").expect("fixedChords.ts");
    let list = &ts[ts.find("export const GLOBAL_HOTKEYS").expect("GLOBAL_HOTKEYS")..];
    let list = &list[..list.find("]);").expect("the list's end")];
    let mut listed: Vec<&str> = list.split('\'').skip(1).step_by(2).collect();
    listed.sort_unstable();
    let mut registered: Vec<&str> = [SurfaceId::Clipboard, SurfaceId::Ask, SurfaceId::Settings].iter().map(SurfaceId::hotkey_setting_key).collect();
    registered.push(dibs_lib::stickies::commands::HOTKEY_KEY);
    registered.sort_unstable();
    assert_eq!(listed, registered);

    let mut rust = Vec::new();
    rust_files(Path::new("src"), &mut rust);
    let bound: Vec<String> = rust
        .iter()
        .filter(|path| !rel(path).starts_with("hotkeys/"))
        .filter(|path| without_test_modules(&fs::read_to_string(path).expect("a Rust file")).contains(".bind_configured("))
        .map(|path| rel(path))
        .collect();
    assert_eq!(bound, ["stickies/commands.rs"], "a chord is bound with the system elsewhere: add its setting to GLOBAL_HOTKEYS");
}

fn destructive_frontend_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            destructive_frontend_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "ts" || ext == "tsx")
            && !path.file_name().is_some_and(|name| name.to_string_lossy().contains(".test."))
        {
            out.push(path);
        }
    }
}

fn states_irreversible_boundary(source: &str) -> bool {
    source.lines().any(|line| {
        let line = line.trim();
        !line.starts_with("//")
            && !line.starts_with("/*")
            && !line.starts_with('*')
            && line.to_ascii_lowercase().contains("cannot be undone")
    })
}

fn uses_destructive_confirmation(source: &str) -> bool {
    source.contains("DestructiveConfirmButton") || source.contains("useDestructiveConfirmation")
}

/// Whether one imported destructive-copy export is used only inside the confirmation that owns
/// its action. File-level co-occurrence is not enough: review r8 found that an unrelated dialog in
/// the same file made an unsafe plain button pass the census.
fn destructive_export_is_confirmed(source: &str, export: &str) -> bool {
    let mut used = false;
    for (at, _) in source.match_indices(export) {
        let statement_start = source[..at].rfind(';').map_or(0, |end| end + 1);
        if source[statement_start..at].trim_start().starts_with("import ") {
            continue;
        }
        used = true;

        let before = &source[..at];
        let after = &source[at..];
        let open_tag = before.rfind("<DestructiveConfirmButton");
        let closed_tag = before.rfind("</DestructiveConfirmButton>");
        if open_tag > closed_tag && after.contains("</DestructiveConfirmButton>") {
            continue;
        }

        // Destructive copy is often rendered in a warning sibling immediately before the shared
        // button. In that shape, the JSX conditional wrapping both is the ownership boundary. Walk
        // every enclosing expression, smallest first, and require the primitive in one of them.
        let mut stack = Vec::new();
        let mut enclosing = Vec::new();
        for (index, ch) in source.char_indices() {
            match ch {
                '{' => stack.push(index),
                '}' => {
                    if let Some(start) = stack.pop() {
                        if start < at && at < index {
                            enclosing.push((start, index));
                        }
                    }
                }
                _ => {}
            }
        }
        if enclosing.into_iter().any(|(start, end)| uses_destructive_confirmation(&source[start..=end])) {
            continue;
        }
        return false;
    }
    used
}

fn normal_path(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normal.pop();
            }
            other => normal.push(other.as_os_str()),
        }
    }
    normal
}

fn quoted_module(after_from: &str) -> Option<&str> {
    let (start, quote) = after_from.char_indices().find(|(_, ch)| matches!(ch, '\'' | '"'))?;
    let rest = &after_from[start + quote.len_utf8()..];
    let end = rest.find(quote)?;
    Some(&rest[..end])
}

fn imports_module(importer: &Path, module: &Path, source: &str) -> bool {
    let module = normal_path(module);
    let extensionless = normal_path(&module.with_extension(""));
    source.lines().filter_map(|line| line.split_once(" from ").and_then(|(_, after)| quoted_module(after))).any(
        |specifier| {
            if !specifier.starts_with('.') {
                return false;
            }
            let target = normal_path(&importer.parent().unwrap_or_else(|| Path::new("")).join(specifier));
            target == module || target == extensionless
        },
    )
}

fn irreversible_exports(source: &str) -> Vec<String> {
    let mut current_export = None;
    let mut exports = Vec::new();
    for line in source.lines() {
        let trimmed = line.trim_start();
        if line.len() == trimmed.len() {
            current_export = trimmed
                .strip_prefix("export function ")
                .and_then(|rest| rest.split_once('(').map(|(name, _)| name.trim().to_owned()))
                .or_else(|| {
                    trimmed
                        .strip_prefix("export const ")
                        .and_then(|rest| rest.split(|ch: char| ch == ':' || ch == '=' || ch.is_whitespace()).next())
                        .map(str::to_owned)
                });
            if trimmed.starts_with("function ") || trimmed.starts_with("const ") {
                current_export = None;
            }
        }
        if states_irreversible_boundary(line) {
            if let Some(name) = &current_export {
                exports.push(name.clone());
            }
        }
    }
    exports.sort();
    exports.dedup();
    exports
}

fn destructive_copy_bypasses(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    destructive_frontend_files(root, &mut files);
    let sources: Vec<(PathBuf, String)> = files
        .into_iter()
        .filter_map(|path| fs::read_to_string(&path).ok().map(|source| (path, source)))
        .collect();
    let mut bypasses = Vec::new();
    for (file, source) in &sources {
        if !states_irreversible_boundary(source) || uses_destructive_confirmation(source) {
            continue;
        }
        if file.extension().is_some_and(|extension| extension == "tsx") {
            bypasses.push(file.display().to_string());
            continue;
        }
        let exports = irreversible_exports(source);
        let consumers: Vec<&(PathBuf, String)> = sources
            .iter()
            .filter(|(candidate, candidate_source)| {
                candidate.extension().is_some_and(|extension| extension == "tsx")
                    && imports_module(candidate, file, candidate_source)
                    && exports.iter().any(|name| candidate_source.contains(name))
            })
            .collect();
        if consumers.is_empty() {
            bypasses.push(format!("{} (no production TSX consumer found)", file.display()));
        } else {
            bypasses.extend(
                consumers
                    .into_iter()
                    .filter(|(_, consumer)| {
                        exports
                            .iter()
                            .any(|export| !destructive_export_is_confirmed(consumer, export))
                    })
                    .map(|(consumer, _)| consumer.display().to_string()),
            );
        }
    }
    bypasses.sort();
    bypasses.dedup();
    bypasses
}

/// Every destructive UI decision goes through the one confirmation primitive.
///
/// Rust's `Action::destructive()` is the source for action verbs, so the Actions panel must gate
/// that property rather than a list of ids. Other surfaces state the irreversible boundary with
/// “cannot be undone”; every production TSX file that draws that copy uses the primitive. A `.ts`
/// text module is checked through every TSX file that imports it, because the module does not draw
/// its own text. The shell hook remains pinned explicitly. This is a bounded architecture census,
/// not a list of destructive command ids.
#[test]
fn every_destructive_frontend_confirmation_uses_the_one_primitive() {
    let actions = fs::read_to_string("../src/surfaces/actions/ActionsPanel.tsx")
        .expect("read the Actions panel");
    assert!(
        actions.contains("entry.action.destructive === true")
            && actions.contains("confirmation.accept(activation)"),
        "ActionsPanel must derive destructive confirmation from Rust's `Action::destructive()` flag and admit it only through useDestructiveConfirmation"
    );

    let shell = fs::read_to_string("../src/surfaces/clipboard/shell/useShell.ts")
        .expect("read the shell hook");
    assert!(
        shell.contains("useDestructiveConfirmation(deleteArmed?.command ?? null)"),
        "the per-command shell-history delete says it cannot be undone but bypasses useDestructiveConfirmation"
    );

    let bypasses = destructive_copy_bypasses(Path::new("../src"));
    assert!(
        bypasses.is_empty(),
        "these controls say `cannot be undone` without the shared confirmation primitive:\n{}",
        bypasses.join("\n")
    );

    // A hidden clip is the exceptional single-row delete: Rust erases it immediately instead of
    // holding it for undo. Pin the irreversible branch to the store's current answer, because a
    // row can become hidden by sync after React drew it (R8G-8).
    let clipboard = fs::read_to_string("../src/surfaces/clipboard/ClipboardSurface.tsx")
        .expect("read the Clipboard surface");
    let hidden_delete = fs::read_to_string("../src/surfaces/clipboard/HiddenClipDeleteConfirm.tsx")
        .expect("read the hidden-clip confirmation");
    assert!(
        clipboard.contains("deleteClip(clip.id, hiddenConfirmed)")
            && clipboard.contains("if (hiddenDeleteConfirmationRequired(err))")
            && clipboard.contains("setSheet({ kind: 'hidden-delete'")
            && clipboard.contains("<HiddenClipDeleteConfirm"),
        "a hidden clip must open its confirmation from delete_clip's authoritative store answer"
    );
    assert!(
        hidden_delete.contains("DestructiveConfirmButton")
            && hidden_delete.to_ascii_lowercase().contains("cannot be undone"),
        "the hidden-clip question must use the shared destructive confirmation and state that there is no undo"
    );
}

#[test]
fn destructive_copy_in_a_ts_text_module_checks_the_control_that_uses_it() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("copy.ts"), "export const warning = 'This cannot be undone.';").unwrap();
    fs::write(
        root.path().join("Unsafe.tsx"),
        "import {\n  warning,\n} from './copy';\nimport { DestructiveConfirmButton } from './confirmation';\nexport const Unsafe = () => <button onClick={erase}>{warning}</button>;\nexport const Unrelated = () => <DestructiveConfirmButton onConfirm={erase}>Erase elsewhere</DestructiveConfirmButton>;",
    )
    .unwrap();

    let bypasses = destructive_copy_bypasses(root.path());

    assert_eq!(bypasses.len(), 1, "an unrelated confirmation primitive hid the destructive call site");
    assert!(bypasses[0].ends_with("Unsafe.tsx"), "{bypasses:?}");
}

#[test]
fn destructive_copy_in_a_ts_text_module_accepts_a_confirmed_consumer() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("copy.ts"), "export const warning = 'This cannot be undone.';").unwrap();
    fs::write(
        root.path().join("Safe.tsx"),
        "import { warning } from './copy';\nimport { DestructiveConfirmButton } from './confirmation';\nexport const Safe = () => <DestructiveConfirmButton>{warning}</DestructiveConfirmButton>;",
    )
    .unwrap();

    assert!(destructive_copy_bypasses(root.path()).is_empty());
}

/// Low-level pasteboard members are allowed only in the exact functions that implement the trait's
/// default, the production fake's forwarding method, and the one provenance-aware writer. Counting
/// references rather than only `name(` calls catches function-item aliases too.
fn pasteboard_write_bypasses(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    rust_files(root, &mut files);
    files
        .into_iter()
        .filter_map(|file| {
            let path = file.to_string_lossy().replace('\\', "/");
            let source = fs::read_to_string(&file).ok()?;
            let production = source::without_test_modules(&source);
            let tokens = source::rust_tokens(&production);
            let mut forbidden = false;
            for method in ["replace_contents", "replace_contents_counted"] {
                for function in source::qualified_references_named(&tokens, method) {
                    let allowed = matches!(
                        (method, function.as_deref()),
                        ("replace_contents", Some("replace_contents_counted"))
                    ) && path.ends_with("/platform/mod.rs")
                        || matches!(
                            (method, function.as_deref()),
                            ("replace_contents_counted", Some("replace_contents"))
                        ) && path.ends_with("/platform/fake.rs")
                        || matches!(
                            (method, function.as_deref()),
                            ("replace_contents_counted", Some("write_registered"))
                        ) && path.ends_with("/self_write.rs");
                    forbidden |= !allowed;
                }
            }
            if path.contains("/platform/macos/") && !path.ends_with("/platform/macos/clipboard.rs") {
                const APPKIT_PASTEBOARD: &[&str] = &[
                    "NSPasteboard",
                    "NSPasteboardItem",
                    "NSPasteboardWriting",
                    "generalPasteboard",
                    "clearContents",
                    "declareTypes_owner",
                    "setData_forType",
                    "writeObjects",
                ];
                forbidden |= tokens
                    .iter()
                    .any(|token| APPKIT_PASTEBOARD.contains(&token.as_str()));
            }
            forbidden.then_some(path)
        })
        .collect()
}

#[test]
fn the_macos_pasteboard_write_builds_one_item_before_changing_the_board() {
    let source = fs::read_to_string("src/platform/macos/clipboard.rs").unwrap();
    let production = source::without_test_modules(&source);
    let tokens = source::rust_tokens(&production);

    let item_builds = tokens
        .windows(4)
        .filter(|window| {
            window[0] == "NSPasteboardItem"
                && window[1] == ":"
                && window[2] == ":"
                && window[3] == "new"
        })
        .count();
    assert_eq!(
        item_builds,
        1,
        "the writer must build exactly one NSPasteboardItem containing every flavor"
    );
    assert_eq!(
        source::qualified_references_named(&tokens, "writeObjects").len(),
        1,
        "the populated item must reach AppKit in one writeObjects call"
    );
    assert_eq!(
        source::qualified_references_named(&tokens, "setData_forType").len(),
        1,
        "every flavor must be populated through the one NSPasteboardItem loop"
    );
    assert!(
        source::qualified_references_named(&tokens, "declareTypes_owner").is_empty(),
        "the non-atomic AppKit declareTypes_owner sequence remains in clipboard.rs"
    );
}

#[test]
fn every_production_pasteboard_write_crosses_self_write() {
    let bypasses = pasteboard_write_bypasses(Path::new("src"));
    assert!(
        bypasses.is_empty(),
        "pasteboard writes bypass self_write's concealment gate: {bypasses:?}"
    );
}

#[test]
fn the_pasteboard_write_census_catches_aliases_and_bypasses_inside_allowed_files() {
    let root = tempfile::tempdir().unwrap();
    for (name, source) in [
        (
            "field.rs",
            "fn bypass(state: &State) { state\n .clipboard\n .replace_contents(&secret); }",
        ),
        (
            "receiver.rs",
            "fn bypass(board: &dyn Clipboard) { board.replace_contents_counted(&secret); }",
        ),
        (
            "ufcs.rs",
            "fn bypass(board: &dyn Clipboard) { Clipboard::replace_contents(board, &secret); }",
        ),
        (
            "alias.rs",
            "fn bypass(board: &dyn Clipboard) { let replace = <dyn Clipboard>::replace_contents; replace(board, &secret); }",
        ),
        (
            "macro.rs",
            "macro_rules! write_with { ($board:expr, $method:ident) => { $board.$method(&secret) } }\nfn bypass(board: &dyn Clipboard) { write_with!(board, replace_contents); }",
        ),
    ] {
        fs::write(root.path().join(name), source).unwrap();
    }
    let allowed = root.path().join("platform");
    fs::create_dir_all(&allowed).unwrap();
    fs::write(
        allowed.join("fake.rs"),
        "fn replace_contents(&self, flavors: &[(String, Vec<u8>)]) { self.replace_contents_counted(flavors); }\n\
         fn bypass(board: &dyn Clipboard) { board.replace_contents(&secret); }",
    )
    .unwrap();
    let macos = allowed.join("macos");
    fs::create_dir_all(&macos).unwrap();
    fs::write(
        macos.join("escape.rs"),
        "fn bypass() { NSPasteboard::generalPasteboard().clearContents(); }",
    )
    .unwrap();

    let bypasses = pasteboard_write_bypasses(root.path());
    assert_eq!(
        bypasses.len(),
        7,
        "an alias or a bypass planted in an allowed file escaped: {bypasses:?}"
    );
}

fn repository_rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
            if name.starts_with('.') || matches!(name, "target" | "node_modules") {
                continue;
            }
            repository_rust_files(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn repository_censuses_ignore_worktrees_nested_in_the_main_checkout() {
    let root = tempfile::tempdir().unwrap();
    let live = root.path().join("src-tauri/src/ai");
    let worktree = root
        .path()
        .join([".", "claude", "/worktrees/fix/src-tauri/src/ai"].concat());
    let target = root.path().join("target/debug/build");
    let dependencies = root.path().join("node_modules/crate/src");
    for dir in [&live, &worktree, &target, &dependencies] {
        fs::create_dir_all(dir).unwrap();
        fs::write(
            dir.join("service.rs"),
            "fn send(p: &dyn AiProvider) { p.complete_ai_request(request, tx); }",
        )
        .unwrap();
    }

    assert_eq!(
        provider_calls_under(root.path()),
        [format!("{}::send", live.join("service.rs").display())],
        "a repository census entered another checkout or a generated dependency tree"
    );
}

fn provider_calls_under(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    repository_rust_files(root, &mut files);
    files.sort();
    files
        .into_iter()
        .flat_map(|file| {
            let path = file.to_string_lossy().replace('\\', "/");
            let source = fs::read_to_string(&file).unwrap_or_default();
            let production = source::without_test_modules(&source);
            source::qualified_references_named(
                &source::rust_tokens(&production),
                "complete_ai_request",
            )
            .into_iter()
            .map(move |function| {
                format!(
                    "{}::{}",
                    path,
                    function.unwrap_or_else(|| "<module>".to_owned())
                )
            })
        })
        .collect()
}

/// Every model round must pass the payload-derived hidden-clip check immediately before the
/// provider sees it. The corpus is the whole repository rather than `src/ai`, and token structure
/// catches method and UFCS calls split over lines while ignoring tests, comments and literals.
#[test]
fn every_provider_request_crosses_the_one_send_gate() {
    let calls = provider_calls_under(Path::new(".."));
    assert_eq!(
        calls.len(),
        1,
        "provider calls exist outside the one gate, or the gate is gone: {calls:?}"
    );
    assert!(
        calls[0].ends_with("src-tauri/src/ai/service.rs::send_gate"),
        "the only provider call is not AiService::send_gate: {}",
        calls[0]
    );

    let bypasses = provider_transport_bypasses_under(Path::new(".."));
    assert!(
        bypasses.is_empty(),
        "provider helpers, transports, or HTTP clients bypass the send gate: {bypasses:?}"
    );

    let service = fs::read_to_string("src/ai/service.rs").expect("AI service source");
    let production = source::without_test_modules(&service);
    assert!(
        production.contains("self.send_gate(provider, request.clone(), round_tx, cancel)"),
        "the tool loop bypasses send_gate"
    );
    assert!(
        production.contains("self.gate_vault(provider, &mut request, &tx, cancel).await?"),
        "the turn no longer gates explicit vault notes before its first provider call"
    );
    let vault_gate = production
        .split("async fn gate_vault(")
        .nth(1)
        .and_then(|tail| tail.split("async fn send_gate(").next())
        .expect("AiService::gate_vault exists");
    assert!(
        vault_gate.contains("crate::vault::ask::compose_for_provider(vault, &mut gated_request)"),
        "the turn gate no longer uses the structural vault composer"
    );
    let send_gate = production
        .split("async fn send_gate(")
        .nth(1)
        .expect("AiService::send_gate exists");
    assert!(
        !send_gate.contains("compose_for_provider"),
        "a tool-loop round can reread and resend an explicit vault note"
    );

    let vault = fs::read_to_string("src/vault/ask.rs").expect("vault Ask source");
    let production_vault = source::without_test_modules(&vault);
    for deleted in ["provider_vault_paths", "filter_message", "first_wikilink"] {
        assert!(!production_vault.contains(deleted), "text-parsing authorization returned: {deleted}");
    }
    let ipc = fs::read_to_string("src/ipc/commands.rs").expect("IPC commands source");
    let vault_wire = format!("{ipc}\n{vault}");
    assert!(!vault_ipc_variant_has_text(&vault_wire), "the vault IPC types can carry note text");
    assert!(ipc.contains("reference: crate::vault::ask::VaultRef"));
    let ipc_production = source::without_test_modules(&ipc);
    let verb = fn_body(&ipc_production, "pub fn ask_verb(");
    let preview = verb
        .find("ask_verb_turn(")
        .expect("the one-key verb no longer builds its turn");
    let cleared = verb
        .find("turn.messages[0].content.clear()")
        .expect("a vault verb's sizing preview can reach the provider");
    let begin = verb.find("state.ai.begin(").expect("the one-key verb no longer begins");
    assert!(
        preview < cleared && cleared < begin,
        "a vault verb must discard its preview after sizing and before the provider gate"
    );

    let vault_bypasses = typed_vault_text_bypasses_under(Path::new(".."));
    assert!(
        vault_bypasses.is_empty(),
        "typed vault text is unpacked outside the one composer: {vault_bypasses:?}"
    );
}

fn typed_vault_text_bypasses_under(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    repository_rust_files(root, &mut files);
    files
        .into_iter()
        .filter(|path| {
            !path.ends_with("src-tauri/src/vault/ask.rs")
                && !path.to_string_lossy().contains("/src-tauri/tests/")
        })
        .filter_map(|path| {
            let text = fs::read_to_string(&path).ok()?;
            source::without_test_modules(&text)
                .contains("ProviderSegment::Vault")
                .then(|| path.display().to_string())
        })
        .collect()
}

#[test]
fn vault_send_paths_come_from_opened_descriptors_without_directory_enumeration() {
    // R21A-2: enumerating ancestors guesses at APFS normalization and can silently fall back on
    // an error. The opened root and note descriptors are the authority for their current names.
    let anchor = fs::read_to_string("src/fs_anchor.rs").expect("filesystem anchor source");
    let production = source::without_test_modules(&anchor);
    assert!(production.contains("libc::F_GETPATH"), "macOS never asks the opened descriptors for their paths");

    let write = fs::read_to_string("src/vault/write.rs").expect("vault write source");
    let production = source::without_test_modules(&write);
    let on_disk_rel = fn_body(&production, "pub fn on_disk_rel(");
    assert!(
        on_disk_rel.contains("opened_relative_path"),
        "the vault target does not derive its spelling from opened descriptors"
    );
    assert!(!on_disk_rel.contains(".entries("), "the provider gate still enumerates note ancestors");
}

fn vault_ipc_variant_has_text(ipc: &str) -> bool {
    fn braced_body<'a>(source: &'a str, marker: &str) -> &'a str {
        let marker_at = source.find(marker).unwrap_or_else(|| panic!("missing exact marker {marker:?}"));
        let after_marker = &source[marker_at + marker.len()..];
        let open = after_marker.find('{').unwrap_or_else(|| panic!("{marker:?} has no body"));
        let body = &after_marker[open + 1..];
        let mut depth = 1usize;
        for (index, ch) in body.char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &body[..index];
                    }
                }
                _ => {}
            }
        }
        panic!("{marker:?} has no closing brace")
    }

    let dto = braced_body(ipc, "enum AskAttachmentDto");
    if !dto.lines().any(|line| line.trim() == "Vault {") {
        panic!("missing exact Vault {{ variant");
    }
    let vault = braced_body(dto, "\n    Vault");
    let fields = vault
        .lines()
        .filter_map(|line| {
            let line = line.trim().trim_end_matches(',');
            if line.is_empty() {
                return None;
            }
            let (name, kind) = line
                .split_once(':')
                .unwrap_or_else(|| panic!("the Vault IPC variant has an unrecognised field: {line}"));
            Some((name.trim(), kind.trim()))
        })
        .collect::<Vec<_>>();
    if fields
        != [
            ("cite", "String"),
            ("label", "String"),
            ("detail", "Option<String>"),
            ("chars", "usize"),
            ("truncated", "bool"),
            ("reference", "crate::vault::ask::VaultRef"),
        ]
    {
        return true;
    }

    let public_fields = |marker: &str| {
        braced_body(ipc, marker)
            .lines()
            .filter_map(|line| {
                let line = line.trim().trim_end_matches(',');
                let field = line.strip_prefix("pub ")?;
                let (name, kind) = field
                    .split_once(':')
                    .unwrap_or_else(|| panic!("{marker:?} has an unrecognised field: {line}"));
                Some((name.trim(), kind.trim()))
            })
            .collect::<Vec<_>>()
    };
    if public_fields("struct VaultRef")
        != [
            ("vault_id", "VaultId"),
            ("path", "String"),
            ("heading", "Option<String>"),
            ("label", "String"),
            ("max_chars", "usize"),
            ("presentation", "VaultPresentation"),
        ]
    {
        return true;
    }
    if public_fields("struct VaultId")
        != [("root", "String"), ("device", "String"), ("inode", "String")]
    {
        return true;
    }
    public_fields("struct AskMessage")
        != [
            ("role", "String"),
            ("content", "String"),
            ("vault", "Vec<crate::vault::ask::VaultRef>"),
            ("vault_offsets", "Vec<usize>"),
        ]
}

#[test]
fn the_vault_ipc_type_test_catches_a_planted_text_field_in_any_order() {
    let planted = "enum AskAttachmentDto {\n    Vault {\n        text: String,\n        reference: VaultRef,\n        cite: String,\n    },\n}";
    assert!(vault_ipc_variant_has_text(planted));
}

#[test]
fn the_vault_ipc_type_test_catches_text_nested_inside_vault_ref() {
    let planted = "enum AskAttachmentDto {\n    Vault {\n        cite: String,\n        label: String,\n        detail: Option<String>,\n        chars: usize,\n        truncated: bool,\n        reference: crate::vault::ask::VaultRef,\n    },\n}\n\nstruct VaultRef {\n    pub vault_id: VaultId,\n    pub path: String,\n    pub heading: Option<String>,\n    pub label: String,\n    pub max_chars: usize,\n    pub presentation: VaultPresentation,\n    pub body: String,\n}";
    assert!(vault_ipc_variant_has_text(planted));
}

#[test]
fn the_vault_ipc_type_test_catches_any_new_string_payload() {
    // R21A-5: checking only a field literally called `text` lets the same note bytes cross as
    // `body`, `note` or another plausible name.
    let planted = "enum AskAttachmentDto {\n    Vault {\n        cite: String,\n        label: String,\n        detail: Option<String>,\n        chars: usize,\n        truncated: bool,\n        reference: crate::vault::ask::VaultRef,\n        body: String,\n    },\n}";
    assert!(vault_ipc_variant_has_text(planted));
}

#[test]
fn the_vault_ipc_type_test_cannot_pass_when_its_exact_markers_disappear() {
    // A renamed enum or variant must break the guard rather than look like an identity-only type.
    for planted in [
        "enum RenamedAttachmentDto {\n    Vault { body: String },\n}",
        "enum AskAttachmentDto {\n    RenamedVault { body: String },\n}",
    ] {
        assert!(
            std::panic::catch_unwind(|| vault_ipc_variant_has_text(planted)).is_err(),
            "the no-text guard passed without its exact enum and Vault variant"
        );
    }
}

#[test]
fn the_typed_vault_composer_census_catches_a_planted_bypass() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("leak.rs");
    fs::write(
        &source,
        "fn leak(segment: ProviderSegment, message: &mut Message) {\n    let ProviderSegment::Vault { text, .. } = segment;\n    message.content.push_str(&text);\n}\n",
    )
    .unwrap();
    assert_eq!(typed_vault_text_bypasses_under(root.path()), [source.display().to_string()]);
}

#[test]
fn ask_never_registers_model_initiated_vault_search() {
    // Decision 12.1: Ask may read an Obsidian note only after the user chose it. Keeping a
    // dormant retriever or tool slot invites a later registry edit to restore the unsafe reach.
    let ipc = fs::read_to_string("src/ipc/commands.rs").expect("IPC commands source");
    let production = source::without_test_modules(&ipc);
    let registry = fn_body(&production, "pub fn with_next_tools(");
    assert!(!registry.contains("SEARCH_VAULT"), "the model can register search_vault again");
    assert!(!registry.contains("VaultRetriever"), "the model can reach the vault retriever again");

    let builtin = fs::read_to_string("src/ai/tools/builtin.rs").expect("built-in tools source");
    let production = source::without_test_modules(&builtin);
    assert!(!production.contains("name: \"search_vault\""), "search_vault still has a model tool specification");

    let vault = fs::read_to_string("src/vault/ask.rs").expect("vault Ask source");
    let production = source::without_test_modules(&vault);
    assert!(!production.contains("VaultRetriever"), "model-initiated vault retrieval code still ships");

    let vault = fs::read_to_string("src/vault/mod.rs").expect("vault source");
    let production = source::without_test_modules(&vault);
    assert!(!production.contains("pub fn passages("), "the model-search passage facade still ships");
    assert!(!production.contains("pub fn citation("), "the model-search citation facade still ships");

    let index = fs::read_to_string("src/vault/index.rs").expect("vault index source");
    let production = source::without_test_modules(&index);
    assert!(!production.contains("pub struct Passage"), "the model-search passage payload still ships");
    assert!(!production.contains("pub fn passages("), "the model-search index query still ships");
}

#[test]
fn on_device_presend_never_reads_the_vault() {
    // Apple's model cannot call tools, so its local pre-search used to make the choice for it.
    // The pre-send list itself is the load-bearing absence: explicit attachments enter elsewhere.
    let presend = fs::read_to_string("src/ai/presend.rs").expect("pre-send source");
    let production = source::without_test_modules(&presend);
    assert!(!production.contains("search_vault"), "on-device Ask can still search the vault before sending");

    let service = fs::read_to_string("src/ai/service.rs").expect("AI service source");
    let production = source::without_test_modules(&service);
    let presend = production
        .split("async fn presend(")
        .nth(1)
        .and_then(|tail| tail.split("fn what_was_cut(").next())
        .expect("AiService::presend exists");
    assert!(!presend.contains("ProviderSegment::search"), "on-device pre-search can still add vault passages");
}

#[test]
fn the_provider_census_catches_method_ufcs_and_function_item_aliases() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("bypass.rs"),
        "fn a(p: &dyn AiProvider) { p\n .complete_ai_request(req, tx); }\n\
         fn b(p: &dyn AiProvider) { AiProvider::\n complete_ai_request(p, req, tx); }\n\
         fn c(p: &dyn AiProvider) { let complete = <dyn AiProvider>::complete_ai_request; complete(p, req, tx); }\n\
         // p.complete_ai_request(req, tx);\n\
         const DATA: &str = \"AiProvider::complete_ai_request(p, req, tx)\";",
    )
    .unwrap();

    let path = root.path().join("bypass.rs");
    assert_eq!(
        provider_calls_under(root.path()),
        [
            format!("{}::a", path.display()),
            format!("{}::b", path.display()),
            format!("{}::c", path.display()),
        ]
    );
}

fn provider_transport_bypasses_under(root: &Path) -> Vec<String> {
    const PROVIDER_DRIVERS: &[&str] = &[
        "/src/ai/anthropic.rs",
        "/src/ai/bedrock.rs",
        "/src/ai/compatible.rs",
        "/src/ai/gemini.rs",
        "/src/ai/openai.rs",
        "/src/ai/provider.rs",
    ];
    const HTTP_CRATES: &[&str] = &[
        "reqwest", "ureq", "hyper", "isahc", "surf", "attohttpc", "curl",
    ];

    let mut files = Vec::new();
    repository_rust_files(root, &mut files);
    files.sort();
    files
        .into_iter()
        .filter_map(|file| {
            let path = file.to_string_lossy().replace('\\', "/");
            let source = fs::read_to_string(&file).ok()?;
            let production = source::without_test_modules(&source);
            let tokens = source::rust_tokens(&production);
            let helper_forbidden = ["stream_completion", "stream_completion_in_stages"]
                .into_iter()
                .flat_map(|name| source::qualified_references_named(&tokens, name))
                .any(|function| {
                    function.as_deref() != Some("complete_ai_request")
                        || !PROVIDER_DRIVERS.iter().any(|suffix| path.ends_with(suffix))
                });
            let transport_forbidden = source::qualified_references_named(
                &tokens,
                "send_http_request",
            )
            .into_iter()
            .any(|function| {
                let function = function.as_deref();
                !((path.ends_with("/src/ai/provider.rs")
                    && matches!(function, Some("fetch_json") | Some("open")))
                    || (path.ends_with("/src/ai/aws.rs") && function == Some("call"))
                    || (path.ends_with("/src/answers/live.rs") && function == Some("get"))
                    || (path.ends_with("/src/updates/mod.rs")
                        && function == Some("endpoint_status")))
            });
            let http_crate = HTTP_CRATES
                .iter()
                .any(|name| tokens.iter().any(|token| token == name));
            let http_allowed = path.ends_with("/src/ai/transport.rs");

            (helper_forbidden || transport_forbidden || (http_crate && !http_allowed))
                .then_some(path)
        })
        .collect()
}

#[test]
fn the_provider_census_catches_low_level_helpers_transports_and_http_crates() {
    let root = tempfile::tempdir().unwrap();
    for (name, source) in [
        (
            "helper.rs",
            "fn bypass() { provider::stream_completion(ask, transport, spec, parser, tx); }",
        ),
        (
            "transport.rs",
            "fn bypass(transport: &dyn HttpTransport) { transport.send_http_request(request); }",
        ),
        (
            "http.rs",
            "fn bypass() { ureq::post(\"https://provider.example\").send(\"clip text\"); }",
        ),
    ] {
        fs::write(root.path().join(name), source).unwrap();
    }

    let bypasses = provider_transport_bypasses_under(root.path());
    assert_eq!(bypasses.len(), 3, "a low-level provider path escaped: {bypasses:?}");
}

#[test]
fn the_provider_transport_census_catches_a_bypass_inside_an_allowed_file() {
    let root = tempfile::tempdir().unwrap();
    let answers = root.path().join("src/answers");
    fs::create_dir_all(&answers).unwrap();
    let file = answers.join("live.rs");
    fs::write(
        &file,
        "async fn get(transport: &dyn HttpTransport) { transport.send_http_request(request).await; }\n\
         async fn bypass(transport: &dyn HttpTransport) { transport.send_http_request(secret).await; }",
    )
    .unwrap();

    assert_eq!(
        provider_transport_bypasses_under(root.path()),
        [file.to_string_lossy().replace('\\', "/")],
        "an allowed path granted its unrelated function provider access"
    );
}

fn path_based_user_folder_reads(root: &Path) -> Vec<String> {
    fn calls(source: &str) -> Vec<String> {
        let tokens = source::rust_tokens(source);
        let mut out = Vec::new();
        let mut depth = 0usize;
        let mut pending_function: Option<String> = None;
        let mut functions: Vec<(usize, String)> = Vec::new();
        for (index, token) in tokens.iter().enumerate() {
            if token == "fn" {
                pending_function = tokens.get(index + 1).cloned();
                continue;
            }
            match token.as_str() {
                "{" => {
                    depth += 1;
                    if let Some(function) = pending_function.take() {
                        functions.push((depth, function));
                    }
                }
                ";" => pending_function = None,
                "}" => {
                    if functions.last().is_some_and(|(start, _)| *start == depth) {
                        functions.pop();
                    }
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
            let called = tokens.get(index + 1).is_some_and(|next| next == "(");
            let qualified_by = |name: &str| {
                index >= 3
                    && tokens[index - 3] == name
                    && tokens[index - 2] == ":"
                    && tokens[index - 1] == ":"
            };
            let path_read = called
                && ((matches!(token.as_str(), "read" | "read_to_string") && qualified_by("fs"))
                    || (token == "open" && qualified_by("File")));
            if path_read {
                out.push(functions.last().map(|(_, name)| name.clone()).unwrap_or_else(|| "<module>".into()));
            }
        }
        out
    }

    let mut files = Vec::new();
    for subtree in ["src/vault", "src/sync", "src/files", "src/export"] {
        rust_files(&root.join(subtree), &mut files);
    }
    files.sort();
    let mut reads = Vec::new();
    for file in files {
        let name = file.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        if name == "tests.rs" || name.ends_with("_tests.rs") {
            continue;
        }
        let source = fs::read_to_string(&file).unwrap_or_else(|error| panic!("{} is unreadable: {error}", file.display()));
        let production = source::without_test_modules(&source);
        let path = file.strip_prefix(root.join("src")).unwrap_or(&file).to_string_lossy().replace('\\', "/");
        reads.extend(calls(&production).into_iter().map(|function| format!("{path}::{function}")));
    }
    reads.sort();
    reads
}

/// Review-15 amendment: vault and Nest content bytes use a strict, user-named, or config reader.
/// The direct path reads left here are app-private state, a Dibs-created staging temporary, a
/// directory fsync, or a fake. Keeping the complete census exact makes the next user-folder read a
/// review failure instead of another manual audit.
#[test]
fn user_folder_content_reads_stay_behind_the_three_bounded_readers() {
    assert_eq!(
        path_based_user_folder_reads(Path::new(".")),
        [
            "sync/backend/fake.rs::read_file",
            "sync/backend/local_folder.rs::link",
            "sync/backend/local_folder.rs::publish_exclusive",
            "sync/service.rs::nests",
            "sync/store_history.rs::flavour_bytes",
            "sync/store_history.rs::read_file",
            "vault/mod.rs::load_choice",
            "vault/mod.rs::obsidian_json",
            "vault/notes_files.rs::load",
        ],
        "a path-based std::fs::read, read_to_string, or File::open appeared under vault/, sync/, files/, or export/. User-folder content must use the strict, user-named, or config bounded reader; add no allowlist entry for vault or Nest content"
    );
}

fn swallowed_bounded_reader_results(root: &Path) -> Vec<String> {
    const READERS: &[&str] = &[
        "read_bounded",
        "read_bounded_checked",
        "read_user_named_bounded",
        "read_config_bounded",
        "read_template_in_background",
        "read_prefix_no_follow",
        "read_prefix_no_follow_with_policy",
        "get_bounded",
        "get_prefix",
    ];
    const FILE_READERS: &[&str] = &["open", "text", "sha256", "bytes"];

    fn calls(source: &str) -> Vec<(String, String)> {
        let tokens = source::rust_tokens(source);
        let mut out = Vec::new();
        let mut depth = 0usize;
        let mut pending_function: Option<String> = None;
        let mut functions: Vec<(usize, String)> = Vec::new();
        for (index, token) in tokens.iter().enumerate() {
            if token == "fn" {
                pending_function = tokens.get(index + 1).cloned();
                continue;
            }
            match token.as_str() {
                "{" => {
                    depth += 1;
                    if let Some(function) = pending_function.take() {
                        functions.push((depth, function));
                    }
                }
                ";" => pending_function = None,
                "}" => {
                    if functions.last().is_some_and(|(start, _)| *start == depth) {
                        functions.pop();
                    }
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
            let files_reader = FILE_READERS.contains(&token.as_str())
                && index >= 3
                && tokens[index - 3] == "read"
                && tokens[index - 2] == ":"
                && tokens[index - 1] == ":";
            if (!READERS.contains(&token.as_str()) && !files_reader)
                || tokens.get(index + 1).is_none_or(|next| next != "(")
            {
                continue;
            }
            let mut parens = 0usize;
            let mut close = None;
            for (at, next) in tokens.iter().enumerate().skip(index + 1) {
                match next.as_str() {
                    "(" => parens += 1,
                    ")" => {
                        parens = parens.saturating_sub(1);
                        if parens == 0 {
                            close = Some(at);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let Some(close) = close else { continue };
            let swallowed_method = tokens.get(close + 1).map(String::as_str) == Some(".")
                && matches!(
                    tokens.get(close + 2).map(String::as_str),
                    Some("ok" | "unwrap_or_default")
                )
                && tokens.get(close + 3).map(String::as_str) == Some("(");
            let direct_match = tokens[index.saturating_sub(4)..index].iter().any(|token| token == "match")
                && tokens.get(close + 1).map(String::as_str) == Some("{");
            let discarded_error_arm = if direct_match {
                let mut braces = 0usize;
                let mut end = None;
                for (at, next) in tokens.iter().enumerate().skip(close + 1) {
                    match next.as_str() {
                        "{" => braces += 1,
                        "}" => {
                            braces = braces.saturating_sub(1);
                            if braces == 0 {
                                end = Some(at);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                end.is_some_and(|end| {
                    let body = &tokens[close + 2..end];
                    body.iter().enumerate().any(|(at, token)| {
                        if token != "Err"
                            || body.get(at + 1).map(String::as_str) != Some("(")
                            || body.get(at + 2).map(String::as_str) != Some("_")
                            || body.get(at + 3).map(String::as_str) != Some(")")
                        {
                            return false;
                        }
                        let arm = &body[at + 4..];
                        arm.iter().any(|token| token == "continue")
                            || arm.windows(2).any(|pair| pair == ["return", "None"])
                            || arm.windows(3).any(|triple| triple == [">", "{", "}"])
                    })
                })
            } else {
                false
            };
            if swallowed_method || discarded_error_arm {
                out.push((
                    functions.last().map(|(_, name)| name.clone()).unwrap_or_else(|| "<module>".into()),
                    token.clone(),
                ));
            }
        }
        out
    }

    let mut files = Vec::new();
    for subtree in ["src/vault", "src/sync", "src/files", "src/export"] {
        rust_files(&root.join(subtree), &mut files);
    }
    files.sort();
    let mut swallowed = Vec::new();
    for file in files {
        let name = file.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        if name == "tests.rs" || name.ends_with("_tests.rs") {
            continue;
        }
        let source = fs::read_to_string(&file).unwrap_or_else(|error| panic!("{} is unreadable: {error}", file.display()));
        let production = source::without_test_modules(&source);
        let path = file.strip_prefix(root.join("src")).unwrap_or(&file).to_string_lossy().replace('\\', "/");
        swallowed.extend(calls(&production).into_iter().map(|(function, reader)| format!("{path}::{function}::{reader}")));
    }
    swallowed.sort();
    swallowed
}

/// Review-16 amendment: a strict or user-named content reader's refusal is data. Turning it into
/// `None` makes a stale index, missing note, or unreadable file look like an ordinary absence.
#[test]
fn bounded_reader_refusals_are_never_discarded() {
    let scratch = tempfile::tempdir().expect("scratch");
    let files = scratch.path().join("src/files");
    fs::create_dir_all(&files).expect("files module");
    fs::write(
        files.join("probe.rs"),
        r#"
fn with_ok() { let _ = read::text(path, home, 4, download).ok(); }
fn with_return() { let _ = match read::text(path, home, 4, download) { Ok(bytes) => bytes, Err(_) => return None }; }
fn with_continue() { loop { let _ = match read::text(path, home, 4, download) { Ok(bytes) => bytes, Err(_) => continue }; } }
fn with_default() { let _ = read::text(path, home, 4, download).unwrap_or_default(); }
"#,
    )
    .expect("probe source");
    assert_eq!(
        swallowed_bounded_reader_results(scratch.path()),
        [
            "files/probe.rs::with_continue::text",
            "files/probe.rs::with_default::text",
            "files/probe.rs::with_ok::text",
            "files/probe.rs::with_return::text",
        ],
        "the census must cover each spelling that turns a reader refusal into absence"
    );

    assert_eq!(
        swallowed_bounded_reader_results(Path::new(".")),
        [] as [&str; 0],
        "a bounded reader refusal must be counted or named where the user sees status, never collapsed into ordinary absence"
    );
}

/// Decision 4: a process outside Dibs may keep a note descriptor open, so no pathname exchange or
/// check-before-rewrite can make a middle edit safe. The capability is absent at every layer;
/// vault writes are an `O_APPEND` append or an exclusive create.
#[test]
fn vault_writes_offer_no_middle_note_rewrite() {
    let write = fs::read_to_string("src/vault/write.rs").expect("vault write module");
    let vault = fs::read_to_string("src/vault/mod.rs").expect("vault module");
    let commands = fs::read_to_string("src/vault/commands.rs").expect("vault commands");
    let actions = fs::read_to_string("src/actions/obsidian.rs").expect("vault actions");
    let platform = fs::read_to_string("src/platform/macos/mod.rs").expect("macOS platform modules");
    let settings = fs::read_to_string("src/settings/schema.rs").expect("settings schema");
    let lib = fs::read_to_string("src/lib.rs").expect("command registration");
    let sheet = fs::read_to_string("../src/surfaces/clipboard/VaultSheet.tsx").expect("vault sheet");
    let ipc = fs::read_to_string("../src/surfaces/clipboard/vaultIpc.ts").expect("vault IPC client");
    let mock = fs::read_to_string("../src/ipc/mockVault.ts").expect("vault mock");

    for (name, source) in [
        ("write.rs", write.as_str()),
        ("vault/mod.rs", vault.as_str()),
        ("vault/commands.rs", commands.as_str()),
        ("actions/obsidian.rs", actions.as_str()),
        ("platform/macos/mod.rs", platform.as_str()),
        ("settings/schema.rs", settings.as_str()),
        ("lib.rs", lib.as_str()),
        ("VaultSheet.tsx", sheet.as_str()),
        ("vaultIpc.ts", ipc.as_str()),
        ("mockVault.ts", mock.as_str()),
    ] {
        assert!(!source.contains("insert_under_heading"), "{name} still reaches the declined middle-note rewrite");
        assert!(!source.contains("vault.dailyHeading"), "{name} still offers the removed heading preference");
        assert!(!source.contains("vault_headings"), "{name} still offers the removed heading picker");
    }
    // Runtime tests in `vault::write` prove the surviving behaviours: existing bytes remain,
    // creates refuse an existing name, short appends finish, and a replaced note is retried.
}
