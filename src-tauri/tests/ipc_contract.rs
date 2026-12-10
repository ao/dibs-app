//! The IPC seam, asserted from both sides.
//!
//! Every bug a real user has reported against this app has been a *seam* bug,
//! not a logic bug — and the unit suites all passed throughout, because both
//! sides were internally consistent and disagreed with each other:
//!
//! | Reported | Cause |
//! |---|---|
//! | "delete does nothing" | frontend sent `{id}`, Rust declared `clip_id` |
//! | "Settings does nothing" | the command was not in the running binary |
//! | "no way to open preferences" | `SurfaceId::Settings` had no window at all |
//! | "the context chip never appears" | `get_selected_text` was never registered |
//! | "the Launcher is empty in dev:web" | `list_actions` had no arm in the browser mock |
//!
//! Unit tests cannot catch these. A fake answers whatever the caller asks for, so
//! a frontend test passes against a command that does not exist and a Rust test
//! passes against a caller that never arrives. The only way to catch a seam is to
//! read both sides and compare them, which is what this file does — as source
//! text, in the style of `architecture.rs`.
//!
//! These tests are deliberately cheap and deliberately dumb. They do not run the
//! app, mount a webview, or need a display. They read files and compare sets.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The repository root, from this test's own location.
fn repo_root() -> PathBuf {
    // CARGO_MANIFEST_DIR is `src-tauri`; the front end is its sibling.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri always has a parent")
        .to_path_buf()
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("could not read {}: {e}", path.display()))
}

/// Every command name in `lib.rs`'s `invoke_handler`.
///
/// Parsed from the registration list rather than from `#[tauri::command]`
/// attributes on purpose: a command that exists but is never registered is
/// exactly the failure this test is for, and it is invisible to the compiler.
fn registered_commands() -> BTreeSet<String> {
    let lib = read(&repo_root().join("src-tauri/src/lib.rs"));
    // `ipc::commands::x` and a module's own `vault::commands::x` alike: a command declared
    // beside the code it calls is registered by its module's path.
    lib.split("::commands::")
        .skip(1)
        .filter_map(|rest| {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_')
                .collect();
            (!name.is_empty()).then_some(name)
        })
        .collect()
}

/// Every snake_case string literal appearing in the front end's IPC layers.
///
/// Scoped to the files that talk to Rust — the `*Ipc.ts` modules, `src/ipc/`, and
/// the dev backends and test fakes that must mirror them. A snake_case literal in
/// one of those files is a command name; there is nothing else it could be, and
/// the app's own TypeScript is camelCase throughout.
fn frontend_command_literals() -> BTreeSet<String> {
    let root = repo_root();
    let mut files: Vec<PathBuf> = Vec::new();

    // The whole front end, not just the `*Ipc.ts` modules.
    //
    // Scoping this to the IPC layers was the obvious choice and it was wrong: it
    // missed five real gaps, because a hook calling a command through a tolerant
    // wrapper names it in the hook, not in the IPC module. A command name is a
    // command name wherever it is written, and `is_command_shaped` is what decides
    // whether a literal is one — this project's own identifiers are camelCase, so
    // the two vocabularies do not collide.
    collect_ts(&root.join("src"), &mut files);

    let mut out = BTreeSet::new();
    for file in files {
        for literal in single_quoted(&read(&file)) {
            if is_command_shaped(&literal) {
                out.insert(literal);
            }
        }
    }
    out
}

/// Every `#[tauri::command]` the Rust sources declare, wherever they declare it.
///
/// A *different* question from `registered_commands` above, and both are worth asking.
/// That one reads `lib.rs`'s `invoke_handler` and answers "what can the webview reach"; a
/// command declared and never registered is invisible to it, which is the bug it exists
/// for. This one reads the attribute, and answers "what is the IPC surface" — which is
/// what the browser mock has to be able to answer for, because the mock stands in for the
/// *binary* rather than for its registration list.
///
/// Scanned across `src-tauri/src/**` rather than just `ipc/commands.rs`: the attribute is
/// not confined to that file by anything, and a command declared beside the code it calls
/// is a reasonable thing for someone to do. Three files mention `#[tauri::command]` inside
/// doc comments today, which is why the match is on a line that is *only* the attribute.
fn declared_commands() -> BTreeSet<String> {
    let mut files = Vec::new();
    collect_rs(&repo_root().join("src-tauri/src"), &mut files);
    assert!(
        files.len() > 20,
        "only found {} Rust source files — the walk is broken, not the app",
        files.len()
    );

    let mut out = BTreeSet::new();
    for file in files {
        let source = read(&file);
        let lines: Vec<&str> = source.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            // The bare attribute and its argument forms — `#[tauri::command(async)]` is how a
            // command that can take seconds leaves the main thread, and a parser that matched
            // only the bare form lost the five delete-window commands the day they became async.
            let attribute = line.trim();
            if attribute != "#[tauri::command]" && !attribute.starts_with("#[tauri::command(") {
                continue;
            }
            // The attribute sits directly above the function, possibly with more
            // attributes between. Panicking rather than skipping, because a silent skip
            // here removes a command from the set this test compares — and a checker
            // that quietly loses an entry reports success while hiding a real gap, the
            // failure `single_quoted` below is also written against.
            let name = lines[index + 1..]
                .iter()
                .take(12)
                .find_map(|line| command_fn_name(line))
                .unwrap_or_else(|| {
                    panic!(
                        "`#[tauri::command]` at {}:{} is not followed by a `pub fn` within 12 \
                         lines — this parser has broken, and it must not silently drop a command",
                        file.display(),
                        index + 1
                    )
                });
            out.insert(name);
        }
    }
    out
}

/// The name in `pub fn name(` / `pub async fn name(`, if this line is one.
fn command_fn_name(line: &str) -> Option<String> {
    let rest = line.trim_start().strip_prefix("pub ")?;
    let rest = rest.strip_prefix("async ").unwrap_or(rest);
    let rest = rest.strip_prefix("fn ")?;
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_')
        .collect();
    (!name.is_empty()).then_some(name)
}

/// Every command `src/ipc/mock.ts` answers — its `case '…':` arms.
///
/// Read from the `switch`, which is the one place the mock decides what it knows: its
/// `default` throws, so an arm is the whole difference between a command the harness can
/// serve and one that ends a browser session with "unhandled command".
///
/// Deliberately **not** picked up by `frontend_command_literals` above, which requires an
/// opening parenthesis before the quote precisely so that a fake *answering* a command is
/// not mistaken for the app *calling* one. The two scans read the same file for opposite
/// facts.
fn mock_arms() -> BTreeSet<String> {
    let source = read(&repo_root().join("src/ipc/mock.ts"));
    let mut out = BTreeSet::new();
    for line in source.lines() {
        let Some(rest) = line.trim_start().strip_prefix("case '") else {
            continue;
        };
        let name: String = rest.chars().take_while(|c| *c != '\'').collect();
        if is_command_shaped(&name) {
            out.insert(name);
        }
    }
    out
}

fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn collect_ts(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_ts(&path, out);
        } else if path.extension().is_some_and(|e| e == "ts" || e == "tsx") {
            out.push(path);
        }
    }
}

/// Single-quoted string literals.
///
/// ## Why this is not a naive quote-pairing scan any more
///
/// It was, and the flaw is worth recording because it points the *dangerous* way. The old
/// version walked the file flipping state on every `'`, so a lone apostrophe in prose —
/// "the user's", "the clip list's chords" — shifted the parity of everything after it.
/// Comments then became "strings" and strings became comments.
///
/// It surfaced as a false positive: a test asserting a command is **never** called,
/// `c.cmd !== 'show_surface'`, was read as a call to it, and the run failed for a command
/// nothing invokes. That is the harmless direction. The same parity flip in the other
/// direction hides a **real** literal, and this test exists precisely to catch commands the
/// front end calls and Rust does not register — a scanner that can silently skip one is
/// worse than no scanner, because it reports success.
///
/// So: apostrophes are only treated as quotes when the run does not span a newline. A
/// string literal in this codebase never contains a raw newline (a multi-line string is a
/// template literal, with backticks), and a prose apostrophe is almost always followed by
/// one before the next `'` appears. That single rule removes the whole class.
/// ## And why only the *first argument of a call* counts
///
/// A command name is written `invoke('list_clips', …)`, `listNotes('…')`, `mockInvoke('…')`.
/// It is never written bare. Requiring an opening parenthesis immediately before the quote
/// therefore keeps every real call and drops the two things that used to be
/// indistinguishable from one:
///
/// - **A negative assertion.** `expect(c.cmd !== 'show_surface')` says a command must *not*
///   be called. Reading it as a call failed the run over a command nothing invokes.
/// - **A handler.** `case 'list_notes':` in a fake is the fake *answering* a command, not the
///   app calling one. Those are already covered from the other side.
///
/// It is still deliberately loose about *which* function: scoping to `invoke(` was tried and
/// was wrong, because a hook calling through a tolerant wrapper names the command in the
/// hook rather than in the IPC module — and that missed five real gaps.
fn single_quoted(source: &str) -> Vec<String> {
    let bytes: Vec<char> = source.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] != '\'' {
            i += 1;
            continue;
        }
        // The character before the quote decides whether this is an argument.
        let preceded_by_call = i > 0 && bytes[i - 1] == '(';

        let mut literal = String::new();
        let mut closed = false;
        let mut j = i + 1;
        while j < bytes.len() {
            if bytes[j] == '\'' {
                closed = true;
                break;
            }
            // An unterminated run to end of line is prose, not a literal: this codebase
            // writes multi-line strings as template literals. Bailing here is what stops one
            // apostrophe in a comment from shifting the parity of the rest of the file —
            // which used to *hide* literals, the direction that makes this test lie.
            if bytes[j] == '\n' {
                break;
            }
            literal.push(bytes[j]);
            j += 1;
        }

        if closed && preceded_by_call {
            out.push(literal);
        }
        i = if closed { j + 1 } else { j };
    }
    out
}

/// `snake_case`, at least one underscore, nothing else.
///
/// The underscore requirement is what keeps this from flagging every ordinary
/// string: a Tauri command is `snake_case` by convention and this codebase's own
/// identifiers are camelCase, so the two vocabularies do not overlap.
fn is_command_shaped(s: &str) -> bool {
    s.contains('_')
        && !s.starts_with('_')
        && !s.ends_with('_')
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Command-shaped literals that are deliberately not registered.
///
/// Every entry needs a reason. The point of an allowlist is that adding to it is
/// a decision someone has to defend in a diff, not a way to silence the test.
const DELIBERATELY_UNREGISTERED: &[(&str, &str)] = &[
    (
        "not_a_real_command",
        "a fixture: the front end's own test for how a missing command degrades",
    ),
    (
        "keep_open",
        "NOT A COMMAND — it is a field name, and the guard that names it is the assertion. \
         Both doubles refuse it by name so that a caller spelling the wire field `keep_open` \
         fails loudly instead of silently: `if ('keep_open' in args)` at src/ipc/mock.ts:473 \
         and src/surfaces/clipboard/testing.ts:485. Tauri camelCases Rust's `keep_open`, so \
         the wire field is `keepOpen`, and serde DROPS an undeclared key rather than \
         refusing it — a double that honoured the argument would be more permissive than \
         production and would turn two [fails-today] criteria green over a binary that \
         closes the window. `single_quoted` above matches a quoted literal preceded by `(`, \
         and the guard's `('keep_open'` satisfies that, so the scanner reads the refusal as \
         a call site. Exempted here rather than narrowing the scanner: its looseness is \
         deliberate, and the `called.len() >= 20` floor below exists precisely because a \
         scanner that finds nothing passes this test while hiding every real gap. TKT-049.",
    ),
    (
        "list_action_usage",
        "frecency is read inside list_actions; a separate read would be a second, \
         diverging source of the same ranking data",
    ),
    (
        "record_action_use",
        "run_action already records on success; a client-side write would double-count",
    ),
];

#[test]
fn every_command_the_front_end_calls_is_registered() {
    let registered = registered_commands();
    let called = frontend_command_literals();

    assert!(
        !registered.is_empty(),
        "parsed zero registered commands — the parser has broken, not the app"
    );

    // The guard that was missing, and the reason this test once passed while its scanner was
    // silently dropping literals: a checker that finds nothing reports success. So the *floor*
    // is asserted, not just the absence of failures. Twenty is well under the real count and
    // well over anything a broken parse would return.
    assert!(
        called.len() >= 20,
        "parsed only {} command names from the front end — the scanner has broken, and a \
         scanner that finds nothing passes this test while hiding every real gap. Found: {:?}",
        called.len(),
        called
    );

    let allowed: BTreeSet<&str> = DELIBERATELY_UNREGISTERED.iter().map(|(name, _)| *name).collect();

    let missing: Vec<&String> = called
        .iter()
        .filter(|name| !registered.contains(*name) && !allowed.contains(name.as_str()))
        .collect();

    assert!(
        missing.is_empty(),
        "the front end calls {} command(s) that `lib.rs` does not register: {missing:?}\n\
         \n\
         Each one fails at runtime and passes every unit test, because the fakes \
         answer for it. Either register the command, or add it to \
         DELIBERATELY_UNREGISTERED with the reason.",
        missing.len()
    );
}

#[test]
fn the_allowlist_does_not_outlive_its_reasons() {
    // An allowlist entry for a command that has since been registered is stale,
    // and a stale allowlist is how the next real gap gets waved through.
    let registered = registered_commands();
    let stale: Vec<&str> = DELIBERATELY_UNREGISTERED
        .iter()
        .filter(|(name, _)| registered.contains(*name))
        .map(|(name, _)| *name)
        .collect();

    assert!(
        stale.is_empty(),
        "these are registered now, so remove them from DELIBERATELY_UNREGISTERED: {stale:?}"
    );
}

/// Commands the browser mock deliberately does not answer, and why.
///
/// **Empty, and that is the claim** — every one of the commands this binary declares has an
/// arm in `src/ipc/mock.ts` today (decision D4). The list exists anyway, because the only
/// other way to go green when a command genuinely cannot be served in a browser tab is to
/// write an arm that lies, and an arm that lies is worse than a documented absence
/// (AGENTS.md §1.8's exception, the shape `builtin::DEFERRED` already uses).
///
/// The reason is checked, not decorative: longer than the command name and containing a
/// space, so `"todo"` cannot be typed in to make the build pass.
/// `tests/settings_coverage.rs`'s `NOT_READ_YET` is the precedent.
const NO_MOCK_ARM: &[(&str, &str)] = &[];

#[test]
fn every_command_has_an_arm_in_the_browser_mock() {
    // `npm run dev:web` is the substrate every parallel session uses — 999 fixture clips,
    // every surface, no signing identity and no Mac. A command with no arm there is not a
    // degraded experience, it is a capability that cannot be exercised at all: the mock's
    // `default` throws, so the Launcher scope, the `→` panel, conversation rows and
    // learned ordering were untestable outside a signed build. That is decision D4, and
    // this is the test it asked for.
    let declared = declared_commands();
    let arms = mock_arms();

    assert!(
        declared.len() > 40,
        "parsed only {} `#[tauri::command]` declarations — the parser has broken, not the \
         app, and a parser that finds nothing passes this test. Found: {declared:?}",
        declared.len()
    );
    assert!(
        arms.len() > 20,
        "parsed only {} arms out of src/ipc/mock.ts — the scan has broken. Found: {arms:?}",
        arms.len()
    );

    let excused: BTreeSet<&str> = NO_MOCK_ARM.iter().map(|(name, _)| *name).collect();

    let missing: Vec<&String> = declared
        .iter()
        .filter(|name| !arms.contains(*name) && !excused.contains(name.as_str()))
        .collect();

    assert!(
        missing.is_empty(),
        "{} command(s) have no arm in src/ipc/mock.ts, so whatever calls them cannot be \
         exercised in `npm run dev:web` at all: {missing:?}\n\
         \n\
         Add an arm that mirrors what Rust does, or add the command to NO_MOCK_ARM with \
         the reason a browser tab cannot serve it.",
        missing.len()
    );
}

#[test]
fn the_mock_answers_no_command_that_does_not_exist() {
    // The mirror image, and the way this pair rots: a command is renamed on the Rust side,
    // the mock keeps the old arm, and the harness goes on answering a question nothing asks
    // while the new name falls through to `default`. Asserted rather than printed, unlike
    // `no_registered_command_is_unreachable` below — a *front end* may legitimately land
    // before its command, but a double answering for a command that was never declared is
    // always either a typo or a leftover.
    let declared = declared_commands();
    let arms = mock_arms();
    let orphaned: Vec<&String> = arms
        .iter()
        .filter(|name| !declared.contains(*name))
        .collect();

    assert!(
        orphaned.is_empty(),
        "src/ipc/mock.ts answers {} command(s) no `#[tauri::command]` declares: {orphaned:?}. \
         Renamed, or removed? Either way the harness is answering for something the binary \
         will never be asked.",
        orphaned.len()
    );
}

#[test]
fn every_armless_command_still_exists_and_carries_a_real_reason() {
    // The exemption list's own hygiene, on `settings_coverage.rs`'s model. Two ways it
    // rots: an arm gets written and the excuse stays, so the *next* missing arm inherits
    // an entry nobody notices; or a command is renamed and the excuse silently stops
    // covering anything.
    let declared = declared_commands();
    let arms = mock_arms();
    let mut seen = BTreeSet::new();

    for (name, reason) in NO_MOCK_ARM {
        assert!(
            declared.contains(*name),
            "NO_MOCK_ARM names '{name}', which no `#[tauri::command]` declares — renamed?"
        );
        assert!(
            !arms.contains(*name),
            "'{name}' has an arm in src/ipc/mock.ts now, so remove it from NO_MOCK_ARM"
        );
        assert!(
            reason.len() > name.len() && reason.contains(' '),
            "'{name}' is excused with '{reason}', which is not a reason. Say what a browser \
             tab cannot do, in a sentence."
        );
        assert!(seen.insert(*name), "'{name}' is excused twice");
    }
}

#[test]
fn every_surface_has_a_window_to_render_in() {
    // The bug: `SurfaceId::Settings` existed, the whole settings UI existed and
    // passed 78 tests, and there was no window in tauri.conf.json for it — so it
    // could not be opened at all. Nothing in either language could catch that.
    let conf = read(&repo_root().join("src-tauri/tauri.conf.json"));
    let contracts = read(&repo_root().join("src-tauri/src/contracts.rs"));

    // The labels `SurfaceId::label` returns, read from the match arms so the two
    // cannot drift apart.
    let labels: Vec<String> = contracts
        .split("SurfaceId::")
        .skip(1)
        .filter_map(|rest| {
            let (_variant, tail) = rest.split_once("=> \"")?;
            let label: String = tail.chars().take_while(|c| *c != '"').collect();
            (!label.is_empty() && label.chars().all(|c| c.is_ascii_lowercase())).then_some(label)
        })
        .collect();

    assert!(
        !labels.is_empty(),
        "parsed zero surface labels from contracts.rs — the parser has broken"
    );

    for label in &labels {
        if let Some(reason) = SURFACES_WITHOUT_A_WINDOW
            .iter()
            .find_map(|(l, why)| (l == label).then_some(why))
        {
            // Exempt, and the reason is recorded rather than assumed — the same
            // discipline `DELIBERATELY_UNREGISTERED` uses above. An exemption without
            // a reason is how this test stops being a test.
            assert!(
                !conf.contains(&format!("\"label\": \"{label}\"")),
                "`{label}` is listed as having no window ({reason}), but tauri.conf.json \
                 declares one. Remove the exemption or remove the window."
            );
            continue;
        }

        let needle = format!("\"label\": \"{label}\"");
        assert!(
            conf.contains(&needle),
            "SurfaceId's label `{label}` has no window in tauri.conf.json, so that \
             surface cannot be shown. Add a window, or stop returning the label."
        );
    }
}

/// `SurfaceId` labels that deliberately have no window, and why.
///
/// `SurfaceId` is frozen (spec §5), so a variant cannot be removed when the thing it
/// named stops being a window. This is where that gap is written down.
const SURFACES_WITHOUT_A_WINDOW: &[(&str, &str)] = &[(
    "settings",
    "Settings is a pane of the hub, not a window. It was an ordinary decorated \
     window and failed twice to be visible — once to ActivationPolicy::Accessory, \
     once by opening beneath the alwaysOnTop panel that launched it. A pane inside \
     the panel cannot be behind the panel. The variant stays because SurfaceId is \
     frozen; the window does not, because a declared window costs a webview process \
     at startup whether or not anything opens it.",
)];

#[test]
fn no_registered_command_is_unreachable() {
    // The mirror image: a command nothing calls is either dead code or a feature
    // whose front end was never wired. Both are worth knowing about; neither is
    // an error, so this reports rather than fails.
    let registered = registered_commands();
    let root = repo_root();
    let mut all_ts = Vec::new();
    collect_ts(&root.join("src"), &mut all_ts);

    let haystack: String = all_ts.iter().map(|p| read(p)).collect();

    let unreachable: Vec<&String> = registered.iter().filter(|c| !haystack.contains(*c)).collect();

    // Printed, not asserted: a command may legitimately land before its UI.
    if !unreachable.is_empty() {
        println!("note: {} registered command(s) no front-end file mentions: {unreachable:?}", unreachable.len());
    }
}
