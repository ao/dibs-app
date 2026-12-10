//! Every shipped preference is read by something.
//!
//! ## Why this test exists
//!
//! `AGENTS.md` §1.1 — *never ship a control that silently does nothing* — is the rule this
//! codebase keeps breaking, and a settings pane is where it breaks most quietly. A preference
//! is drawn from `SCHEMA` automatically, so appending an entry produces a working-looking
//! control with a tooltip promising behaviour, whether or not a single line of code ever reads
//! the value.
//!
//! That is not hypothetical. `clipboard.searchMode` shipped with **four modes** and a tooltip
//! describing them, and for months nothing anywhere read it: the user could pick a mode and
//! the app's behaviour did not change. It was found by grepping, not by a test, and only
//! because someone happened to ask how search worked.
//!
//! So this makes it a **build failure**. Every visible schema key must appear in production
//! source outside the schema itself. There is no exemption list: a setting is wired or it is
//! absent, because an excused control still lies to the person using it (AGENTS.md §1.7).
//!
//! ## What counts as "read"
//!
//! A key string in production Rust or TypeScript, outside comments and test-only files/modules.
//! This remains deliberately modest: the test proves production looked at the value, while the
//! feature's own tests prove it was used correctly. Comments and tests no longer count because
//! they can repeat a key while the visible control changes nothing. That false green is more
//! dangerous than the small scanner needed to exclude them.

use std::path::{Path, PathBuf};

#[test]
fn every_visible_schema_control_has_a_production_reader() {
    let haystack = production_haystack();
    let unread: Vec<&str> = dibs_lib::settings::SCHEMA
        .iter()
        .filter_map(|def| (!haystack.contains(def.key)).then_some(def.key))
        .collect();

    assert!(
        unread.is_empty(),
        "these preferences are drawn in Settings and read by nothing, so the control does \
         nothing (AGENTS.md §1.1):\n  {}\n\nWire each one up or delete its schema entry \
         (AGENTS.md §1.7).",
        unread.join("\n  ")
    );
}

#[test]
fn comments_and_test_files_do_not_make_a_dead_setting_look_read() {
    let stripped = without_comments(
        "let live = \"general.live\"; // dead.settingInLineComment\n\
         /* dead.settingInBlockComment */ let url = 'http://localhost/general.live';",
    );
    assert!(stripped.contains("general.live"));
    assert!(stripped.contains("http://localhost/general.live"));
    assert!(!stripped.contains("dead.settingInLineComment"));
    assert!(!stripped.contains("dead.settingInBlockComment"));
    assert!(is_test_file(Path::new("SettingControl.test.tsx")));
    assert!(!is_test_file(Path::new("settings.ts")));
}

/// Every hand-written Rust and TypeScript source file.
///
/// Excludes `packages/api/src/generated/**` (ts-rs output), `src/fixtures/**` (a generated
/// copy of the schema, which would make every key look read), `node_modules` and `target`.
fn source_files() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri has a parent")
        .to_path_buf();

    let mut out = Vec::new();
    for dir in [root.join("src-tauri/src"), root.join("src")] {
        collect(&dir, &mut out);
    }
    out
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            if matches!(name.as_str(), "node_modules" | "target" | "generated" | "fixtures") {
                continue;
            }
            collect(&path, out);
            continue;
        }
        let is_source = matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("rs" | "ts" | "tsx")
        );
        if is_source {
            out.push(path);
        }
    }
}

fn production_haystack() -> String {
    let sources = source_files();
    assert!(
        sources.len() > 50,
        "only found {} source files — the walk is broken, not the schema",
        sources.len()
    );
    sources
        .iter()
        .filter(|path| !is_schema(path) && !is_test_file(path))
        .map(|path| production_source(path))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Test files can make a dead setting look read by asserting the schema control exists.
fn is_test_file(path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
    name.contains(".test.") || name.ends_with("_test.rs")
}

/// Source as production can read it: no prose comments and no inline Rust test module.
///
/// A comment or a test mentioning a key proves only that somebody knew its spelling. Both can
/// make an unread setting pass while no production path reads it. Strings are kept because a real
/// settings lookup is itself a string literal. Comment markers inside quoted strings are therefore
/// ignored.
fn production_source(path: &Path) -> String {
    let source = std::fs::read_to_string(path).unwrap_or_default();
    let production = if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
        source.split("\n#[cfg(test)]").next().unwrap_or_default()
    } else {
        &source
    };
    without_comments(production)
}

fn without_comments(source: &str) -> String {
    #[derive(Clone, Copy)]
    enum State {
        Code,
        Line,
        Block(usize),
        Quoted { end: char, escaped: bool },
    }

    let chars: Vec<char> = source.chars().collect();
    let mut out = String::with_capacity(source.len());
    let mut state = State::Code;
    let mut at = 0;
    while at < chars.len() {
        let current = chars[at];
        let next = chars.get(at + 1).copied();
        match state {
            State::Code if current == '/' && next == Some('/') => {
                state = State::Line;
                at += 2;
            }
            State::Code if current == '/' && next == Some('*') => {
                state = State::Block(1);
                at += 2;
            }
            State::Code if matches!(current, '\'' | '"' | '`') => {
                out.push(current);
                state = State::Quoted {
                    end: current,
                    escaped: false,
                };
                at += 1;
            }
            State::Code => {
                out.push(current);
                at += 1;
            }
            State::Line if current == '\n' => {
                out.push('\n');
                state = State::Code;
                at += 1;
            }
            State::Line => at += 1,
            State::Block(depth) if current == '/' && next == Some('*') => {
                state = State::Block(depth + 1);
                at += 2;
            }
            State::Block(depth) if current == '*' && next == Some('/') => {
                state = if depth == 1 {
                    State::Code
                } else {
                    State::Block(depth - 1)
                };
                at += 2;
            }
            State::Block(_) => at += 1,
            State::Quoted { end, escaped: true } => {
                out.push(current);
                state = State::Quoted {
                    end,
                    escaped: false,
                };
                at += 1;
            }
            State::Quoted { end, escaped: false } if current == '\\' => {
                out.push(current);
                state = State::Quoted { end, escaped: true };
                at += 1;
            }
            State::Quoted { end, escaped: false } if current == end => {
                out.push(current);
                state = State::Code;
                at += 1;
            }
            State::Quoted { end, escaped: false } => {
                out.push(current);
                state = State::Quoted {
                    end,
                    escaped: false,
                };
                at += 1;
            }
        }
    }
    out
}

/// The schema definition itself names every key by construction.
fn is_schema(path: &Path) -> bool {
    path.ends_with("settings/schema.rs")
}
