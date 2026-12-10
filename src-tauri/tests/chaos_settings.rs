//! Chaos for the files Dibs keeps beside the history: `settings.json` and
//! `window-state.json` — malformed, of the wrong types, huge, carrying keys this build does not
//! know, or written by a newer version of Dibs.
//!
//! Two promises, both from `AGENTS.md`. A file Dibs cannot read must never stop it starting,
//! and must never be destroyed to recover from (§1.6: "Never delete a user's data to recover
//! from an error. Quarantine it, keep going, and say so") — `settings.json` holds
//! `clipboard.ignoredApps`, the user's own list of apps Dibs must not record. And a value
//! Rust cannot read must never be the reason something is removed or sent somewhere.
//!
//! The safe mode an unreadable file starts is stab-fix-updater's (`settings::store::fail_safe`,
//! `startup::for_settings`); stab-chaos's own fix for the same file, and its "nearest value"
//! reading of a mistyped one (`honoured`, 4c35394 and 1f090d9), were not taken by the
//! integration of 2026-10-26. The tests below hold the merged design.

mod chaos;

use dibs_lib::settings::schema::{SettingKind, SCHEMA};
use dibs_lib::settings::Settings;
use serde_json::{json, Value};
use std::path::Path;

fn write(dir: &Path, name: &str, bytes: &[u8]) {
    std::fs::write(dir.join(name), bytes).unwrap();
}

/// Everything in `dir` whose name starts with `settings.json`, so a quarantined copy is found
/// whatever it is called.
fn settings_files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut found: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("settings.json"))
        .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read(&p).unwrap()))
        .collect();
    found.sort();
    found
}

/// A `settings.json` that does not parse — cut short by a full disk, garbage from a sync tool, a
/// hand edit with a missing comma — must not stop Dibs starting, and must not be lost: the very
/// first thing a launch does is write the file (`general.showTourOnLaunch`, which defaults on), and
/// that write must not be what erases the user's ignore list.
#[test]
fn a_settings_file_that_does_not_parse_is_kept_rather_than_written_over() {
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("cut short", br#"{"clipboard.ignoredApps": ["com.example.vault", "com.exa"#.to_vec()),
        ("garbage", chaos::Rng::new(3).bytes(512)),
        ("an array", b"[1, 2, 3]".to_vec()),
        ("a bare string", b"\"settings\"".to_vec()),
        ("null", b"null".to_vec()),
        ("a stray comma", br#"{"clipboard.ignoredApps": ["com.example.vault"],}"#.to_vec()),
    ];
    for (what, bytes) in cases {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "settings.json", &bytes);

        let settings = std::panic::catch_unwind(|| Settings::load(dir.path()))
            .unwrap_or_else(|_| panic!("{what}: loading panicked"));
        assert_eq!(settings.get_string_list("clipboard.ignoredApps"), Some(Vec::new()), "{what}");
        // The exclusions are unknown, so nothing is recorded until the user has looked.
        assert!(settings.unreadable().is_some(), "{what}: read as settings");
        assert_eq!(settings.get_bool("clipboard.capturePaused"), Some(true), "{what}: capture is not paused");
        // What `lib.rs` does on every first-run-shaped launch.
        let _ = settings.set("general.showTourOnLaunch", json!(false));

        let kept = settings_files(dir.path());
        assert!(
            kept.iter().any(|(_, b)| *b == bytes),
            "{what}: the file that did not parse is gone, written over by the next save: {:?}",
            kept.iter().map(|(n, _)| n).collect::<Vec<_>>()
        );
    }
}

/// A value of the wrong kind — a hand edit, or a newer version whose enum has a variant this one
/// lacks — must never be the reason Dibs removes a clip or sends a prompt somewhere the user did
/// not choose.
///
/// stab-chaos read every such value as "the nearest value its kind can hold" (`honoured`,
/// 4c35394), so the pane and Rust would agree — and the nearest value for a byte budget is the
/// 2 GiB default, which evicted a history kept under a larger budget for a typo, while an unknown
/// provider read as Anthropic. The integration of 2026-10-26 kept the typed readers' own rule
/// instead: a value they cannot read is none. So a mistyped budget is no budget, an unknown
/// provider is an error naming the four that exist, and a switch of the wrong kind is reported to
/// the pane as its default, the one normalisation `Settings::effective` makes. What is left open —
/// the pane drawing a mistyped number as the default while Rust reads it as unlimited — is in
/// `docs/superpowers/chaos-native-checklist.md`.
#[test]
fn a_value_of_the_wrong_kind_removes_nothing_and_routes_no_prompt() {
    let wrong = [json!(null), json!(true), json!(-7), json!(1e300), json!("2GB"), json!([1, "x"]), json!({"a": 1})];
    for value in &wrong {
        for budget in dibs_lib::store::clips::BUDGET_KEYS {
            let dir = tempfile::tempdir().unwrap();
            write(dir.path(), "settings.json", serde_json::to_string(&json!({ budget: value })).unwrap().as_bytes());
            let settings = Settings::load(dir.path());
            assert!(settings.unreadable().is_none(), "the premise: a file that reads");
            let policy = dibs_lib::store::clips::EvictionPolicy::from_settings(&settings);
            let limit = match budget {
                "clipboard.historySize" => policy.max_items,
                "clipboard.maxTotalBytes" => policy.max_total_bytes,
                _ => u64::from(policy.purge_after_days),
            };
            assert_eq!(limit, 0, "{budget} = {value} is a budget that evicts");
        }

        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "settings.json", serde_json::to_string(&json!({ "ai.defaultProvider": value })).unwrap().as_bytes());
        let provider = dibs_lib::ai::default_provider_id(&Settings::load(dir.path()));
        assert!(provider.is_err(), "ai.defaultProvider = {value} routed a prompt to {provider:?}");
    }
    for value in [json!("frecency"), json!("anthropic ")] {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "settings.json", serde_json::to_string(&json!({ "ai.defaultProvider": value })).unwrap().as_bytes());
        assert!(dibs_lib::ai::default_provider_id(&Settings::load(dir.path())).is_err(), "{value}");
    }

    for def in SCHEMA.iter().filter(|d| matches!(d.kind, SettingKind::Bool)) {
        for value in wrong.iter().filter(|v| !v.is_boolean()) {
            let dir = tempfile::tempdir().unwrap();
            write(dir.path(), "settings.json", serde_json::to_string(&json!({ def.key: value })).unwrap().as_bytes());
            let settings = Settings::load(dir.path());
            assert_eq!(settings.get_bool(def.key), None, "{}: {value} read as a switch", def.key);
            assert_eq!(settings.effective()[def.key], def.default, "{}: {value} as told to the pane", def.key);
        }
    }
}

/// Keys this build does not know — a newer version's — and a newer variant of a key it does,
/// survive this build's saves, so a downgrade and an upgrade back cost the user nothing.
#[test]
fn a_newer_dibs_settings_survive_an_older_dibs_save() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "settings.json",
        br#"{"future.somethingNew": {"nested": [1, 2]}, "clipboard.sortBy": "byFrecency", "clipboard.ignoredApps": ["com.example.vault"]}"#,
    );
    let settings = Settings::load(dir.path());
    settings.set("clipboard.historySize", json!(500)).unwrap();

    let saved: Value = serde_json::from_slice(&std::fs::read(dir.path().join("settings.json")).unwrap()).unwrap();
    assert_eq!(saved["future.somethingNew"], json!({"nested": [1, 2]}));
    assert_eq!(saved["clipboard.sortBy"], json!("byFrecency"));
    assert_eq!(saved["clipboard.ignoredApps"], json!(["com.example.vault"]));
    assert_eq!(saved["clipboard.historySize"], json!(500));
}

/// A settings file of tens of megabytes — a runaway list — loads and saves without falling over.
#[test]
fn a_huge_settings_file_loads_and_saves() {
    let dir = tempfile::tempdir().unwrap();
    let apps: Vec<String> = (0..400_000).map(|i| format!("com.example.application-number-{i}")).collect();
    write(dir.path(), "settings.json", serde_json::to_string(&json!({ "clipboard.ignoredApps": apps })).unwrap().as_bytes());
    let started = std::time::Instant::now();
    let settings = Settings::load(dir.path());
    assert_eq!(settings.get_string_list("clipboard.ignoredApps").map(|l| l.len()), Some(400_000));
    settings.set("clipboard.historySize", json!(10)).unwrap();
    eprintln!("[chaos] a {} MB settings file loaded and saved in {:?}", std::fs::metadata(dir.path().join("settings.json")).unwrap().len() / 1_000_000, started.elapsed());
}

/// `window-state.json` is runtime state, and the panel it positions is the window the user would
/// fix it from — so whatever is in it, the panel comes back on screen at a usable size or at the
/// configured position, and never at a size or place it cannot be recovered from.
#[test]
fn a_window_state_file_of_any_shape_never_puts_the_panel_somewhere_it_cannot_be_reached() {
    use dibs_lib::contracts::SurfaceId;
    use dibs_lib::window_state::WindowState;
    let cases: Vec<&[u8]> = vec![
        b"",
        b"{",
        b"[]",
        br#"{"clipboard": {"x_fraction": 1e308, "y_fraction": -1e308, "width": 4294967295, "height": 0, "points": true}}"#,
        br#"{"clipboard": {"x_fraction": "left", "y_fraction": 0.5, "width": 800, "height": 600}}"#,
        br#"{"clipboard": {"x_fraction": 0.5, "y_fraction": 0.5, "width": -800, "height": 600}}"#,
        br#"{"clipboard": null, "ask": 7}"#,
    ];
    for bytes in cases {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "window-state.json", bytes);
        let state = WindowState::load(dir.path());
        if let Some(g) = state.get(SurfaceId::Clipboard) {
            assert!((0.0..=0.98).contains(&g.x_fraction) && (0.0..=0.98).contains(&g.y_fraction), "{g:?}");
            assert!((200..=4000).contains(&g.width) && (120..=4000).contains(&g.height), "{g:?}");
            // And what is restored is a size the user could have dragged the panel to, or none
            // (stab-fix-panel: a size below the minimum keeps the configured one).
            let (min_width, min_height) = dibs_lib::platform::geometry::MIN_PANEL_SIZE;
            if let Some((width, height)) = g.size_in_points() {
                assert!(width >= min_width && height >= min_height, "{g:?}");
            }
        }
    }
}
