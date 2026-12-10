//! What sync carries, and what it never reads — the integrator's rulings of 2026-10-29 (stream S3),
//! as censuses over the schema and the source, and the pure gates that enforce them.
//!
//! The engine-level halves — a setting refused end to end, the ignored-apps pair converging, file
//! references and derived clips kept here, the erase pruning every Mac's copy — are in
//! `tests/sync_engine.rs`; the convergence proof for pruning is in `tests/sync_convergence.rs`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use dibs_lib::settings::SCHEMA;
use dibs_lib::sync::local::{
    self, admit, never_synced, shareable, ClipFacts, LocalChange, LocalClip, LocalFlavor, Policy, Refusal,
    DEFAULT_SYNCED_SETTINGS, NEVER_SYNCED,
};

// ---------------------------------------------------------------------------------------------
// Rulings 1 and 2: which settings sync
// ---------------------------------------------------------------------------------------------

/// The settings that may sync if the user adds them to `sync.settings`, and do not by default: how
/// one Mac's Dibs looks or behaves that another Mac might sensibly share, but that differ often
/// enough between a laptop and a desktop not to be shared unasked. Every key of the schema is in
/// exactly one of this list, `DEFAULT_SYNCED_SETTINGS` or `NEVER_SYNCED` — a decision, made once
/// per setting, which a new setting cannot skip.
const SYNCED_IF_CHOSEN: &[&str] = &[
    "general.showInStatusBar",
    "general.showTourOnLaunch",
    "clipboard.historySize",
    "clipboard.maxTotalBytes",
    "clipboard.purgeAfterDays",
    "clipboard.concealedTypeExceptions",
    // 0.5.0: "Never capture from password managers". Chosen only, for the exceptions' reason:
    // another Mac's "off" must not let this Mac record Passwords' copies.
    "clipboard.ignorePasswordManagers",
    "clipboard.ignoredRegexps",
    "clipboard.enabledPasteboardTypes",
    "clipboard.clearHistoryOnQuit",
    "clipboard.maxFlavorBytes",
    "privacy.excludeFromScreenCapture",
    "appearance.highlightColor",
    "appearance.popupAt",
    "appearance.previewWidth",
    "appearance.previewAutoOpen",
    "appearance.pinnedSectionMaxRows",
    "appearance.showSearch",
    "appearance.showTitle",
    "ui.showTabs",
    "launcher.enabled",
    // System Settings in the field's results (0.4.0, stream FX-SS): a preference like the launcher's.
    "launcher.systemSettings",
    "updates.checkAutomatically",
    "answers.live",
    "recall.sourceUrls",
    "recall.semantic",
    "recall.ocr",
    "vault.enabled",
    "vault.notesAsFiles",
    // The first-run switches (0.5.0, stream S-FIRST): preferences like the launcher's. Read live —
    // `files_search` and the field ask the switch at each use — so a value another Mac sends, once
    // chosen, holds on the next keystroke.
    "files.enabled",
    // Its menu bar item and chord are moved by `set_setting`'s arm; a value another Mac sent, once
    // chosen, is honoured at each door (`stickies::commands::refuse_unless_on`) at once and by the
    // item and the chord at the next launch — and a click on a stale item says Stickies are off.
    "stickies.enabled",
];

/// RULING 1, AS A CENSUS: every setting has a sync decision, 0.3.0's are not in the default list,
/// and nothing that names a folder or a path can sync.
#[test]
fn every_setting_has_one_sync_decision_and_none_of_0_3_0s_syncs_by_default() {
    let mut undecided = Vec::new();
    let mut twice = Vec::new();
    for def in SCHEMA.iter() {
        let key = def.key;
        let decisions = [DEFAULT_SYNCED_SETTINGS.contains(&key), never_synced(key), SYNCED_IF_CHOSEN.contains(&key)];
        match decisions.iter().filter(|d| **d).count() {
            0 => undecided.push(key),
            1 => {}
            _ => twice.push((key, decisions)),
        }
    }
    assert!(
        undecided.is_empty(),
        "these settings have no sync decision — put each in sync::local::DEFAULT_SYNCED_SETTINGS, \
         sync::local::NEVER_SYNCED, or this file's SYNCED_IF_CHOSEN: {undecided:?}"
    );
    assert!(twice.is_empty(), "these settings have two decisions (default, never, if chosen): {twice:?}");
    for listed in DEFAULT_SYNCED_SETTINGS.iter().chain(SYNCED_IF_CHOSEN) {
        assert!(SCHEMA.iter().any(|d| d.key == *listed), "{listed} is not a setting");
    }
    for entry in NEVER_SYNCED {
        assert!(
            SCHEMA.iter().any(|d| if entry.ends_with('.') { d.key.starts_with(entry) } else { d.key == *entry }),
            "{entry} in NEVER_SYNCED names no setting"
        );
    }
    // The orchestrator's ruling of 2026-10-29: the capture filters a user types secrets into, or
    // that weaken what is captured, do not sync unless chosen — one Mac's patterns hold literal
    // secrets, and another Mac's exceptions would let a password manager's types through here.
    for key in ["clipboard.ignoredRegexps", "clipboard.concealedTypeExceptions", "clipboard.ignorePasswordManagers"] {
        assert!(!DEFAULT_SYNCED_SETTINGS.contains(&key), "{key} syncs by default");
    }
    // 0.3.0's settings stay out of the default list (and are never synced at all, ruling 2).
    for key in DEFAULT_SYNCED_SETTINGS {
        for prefix in ["shortcuts.", "agenda.", "ai.", "hotkey.", "shell.", "sync."] {
            assert!(!key.starts_with(prefix), "{key} syncs by default");
        }
    }
    // A key that names a folder or a path names one Mac's disk.
    for def in SCHEMA.iter() {
        let lower = def.key.to_ascii_lowercase();
        if ["path", "folder", "directory", "dir."].iter().any(|w| lower.contains(w)) {
            assert!(never_synced(def.key), "{} names a place on one Mac's disk and may sync", def.key);
        }
    }
    // What Settings › Sync starts from is this list.
    let shipped = SCHEMA.iter().find(|d| d.key == "sync.settings").expect("sync.settings").default.clone();
    assert_eq!(shipped, serde_json::json!(DEFAULT_SYNCED_SETTINGS));
}

/// RULING 2: the never-sync list holds whatever the user chooses — the policy built from a chosen
/// list drops them, and the gate refuses them even from a policy that holds them.
#[test]
fn a_never_synced_setting_is_refused_whatever_the_user_chose() {
    let ruled = [
        "hotkey.surface.clipboard",
        "hotkey.doubleTapCommand",
        "ai.enabled",
        "ai.defaultProvider",
        "ai.defaultModel",
        "ai.tools",
        "ai.aboutMe",
        "shell.enabled",
        "shell.importHistory",
        "vault.path",
        "launcher.searchPaths",
        "agenda.enabled",
        "agenda.readAsYouType",
        "shortcuts.enabled",
        "clipboard.capturePaused",
        "sync.enabled",
        "sync.folder",
        "sync.settings",
    ];
    let chosen = Policy::chosen_settings(ruled.iter().map(|k| (*k).to_owned()).chain(["appearance.textSize".to_owned()]));
    assert_eq!(chosen, ["appearance.textSize".to_owned()].into_iter().collect::<BTreeSet<_>>());
    let stale = Policy { synced_settings: ruled.iter().map(|k| (*k).to_owned()).collect(), ..Policy::default() };
    for key in ruled {
        assert!(never_synced(key), "{key}");
        assert!(!stale.syncs_setting(key), "{key} syncs from a policy that holds it");
        let change = LocalChange::SettingChanged { key: key.into(), value_json: "true".into() };
        assert_eq!(admit(&change, &stale, &|_| true), Err(Refusal::NeverSyncedSetting(key.into())), "{key}");
    }
    // Positive control: a chosen setting that may sync does.
    let ok = Policy { synced_settings: ["appearance.textSize".to_owned()].into_iter().collect(), ..Policy::default() };
    assert!(ok.syncs_setting("appearance.textSize"));
}

/// The ruling of 2026-10-29 (phase 2): snippets' date and time formats sync by default — how the
/// user writes a date, which the snippets that now sync fill in — and boards' hotkey never does,
/// whatever the user lists.
#[test]
fn the_snippet_formats_sync_by_default_and_the_board_hotkey_never_does() {
    let shipped = Policy { synced_settings: Policy::chosen_settings(DEFAULT_SYNCED_SETTINGS.iter().map(|k| (*k).to_owned())), ..Policy::default() };
    for key in ["snippets.dateFormat", "snippets.timeFormat"] {
        assert!(DEFAULT_SYNCED_SETTINGS.contains(&key), "{key} does not sync by default");
        assert!(shipped.syncs_setting(key), "{key} does not sync from the shipped list");
        let change = LocalChange::SettingChanged { key: key.into(), value_json: "\"d MMMM yyyy\"".into() };
        assert_eq!(admit(&change, &shipped, &|_| true), Ok(()), "{key}");
    }
    let chosen = Policy { synced_settings: ["hotkey.addToBoard".to_owned()].into_iter().collect(), ..Policy::default() };
    assert!(never_synced("hotkey.addToBoard"));
    let change = LocalChange::SettingChanged { key: "hotkey.addToBoard".into(), value_json: "\"Alt+B\"".into() };
    assert_eq!(admit(&change, &chosen, &|_| true), Err(Refusal::NeverSyncedSetting("hotkey.addToBoard".into())));
}

// ---------------------------------------------------------------------------------------------
// Ruling 3: the ignored apps and their polarity, as one pair
// ---------------------------------------------------------------------------------------------

#[test]
fn either_half_of_the_ignored_apps_chooses_the_pair_and_neither_half_travels_alone() {
    for half in [local::IGNORED_APPS, local::IGNORED_APPS_INVERTED] {
        let policy = Policy { synced_settings: [half.to_owned()].into_iter().collect(), ..Policy::default() };
        assert!(policy.syncs_setting(local::IGNORED_APPS_PAIR), "choosing {half} syncs the pair");
        assert!(!policy.syncs_setting(local::IGNORED_APPS) && !policy.syncs_setting(local::IGNORED_APPS_INVERTED));
    }
    assert!(!Policy::default().syncs_setting(local::IGNORED_APPS_PAIR), "neither chosen, no pair");
    // One spelling, so an unchanged pair is seen as unchanged.
    let a = local::ignored_apps_pair(r#"[ "com.a" ]"#, " true").expect("whole");
    let b = local::ignored_apps_pair(r#"["com.a"]"#, "true").expect("whole");
    assert_eq!(a, b);
    let LocalChange::SettingChanged { key, value_json } = a else { panic!("a setting") };
    assert_eq!(key, local::IGNORED_APPS_PAIR);
    let written = local::settings_to_write(&key, &value_json).expect("whole");
    assert_eq!(
        written,
        vec![
            (local::IGNORED_APPS.to_owned(), serde_json::json!(["com.a"])),
            (local::IGNORED_APPS_INVERTED.to_owned(), serde_json::json!(true)),
        ]
    );
    assert!(local::ignored_apps_pair("not a list", "true").is_none());
    assert!(local::ignored_apps_pair("[]", "\"yes\"").is_none());
}

// ---------------------------------------------------------------------------------------------
// Ruling 4: file references
// ---------------------------------------------------------------------------------------------

fn clip(flavors: &[(&str, &str)], paths: &[&str]) -> LocalClip {
    LocalClip {
        hash: "h".into(),
        id: "id".into(),
        utis: flavors.iter().map(|(u, _)| (*u).to_owned()).collect(),
        preview: String::new(),
        source_bundle_id: "com.apple.finder".into(),
        source_name: "Finder".into(),
        first_copied_at: "2026-10-29T09:00:00.000Z".into(),
        last_copied_at: "2026-10-29T09:00:00.000Z".into(),
        pinned: false,
        pin_alias: None,
        label: None,
        secret: false,
        flavors: flavors
            .iter()
            .map(|(u, text)| LocalFlavor { uti: (*u).to_owned(), size: text.len() as u64, inline_hex: Some(hex::encode(text)), path: None })
            .collect(),
        facts: ClipFacts { file_paths: paths.iter().map(|p| (*p).to_owned()).collect(), file_count: paths.len(), ..ClipFacts::default() },
    }
}

const URL: &str = "public.file-url";
const TEXT: &str = "public.utf8-plain-text";

#[test]
fn an_apple_sensitive_marker_is_refused_by_sync_even_with_different_capitalisation() {
    // Regression: the sync defence gate omitted Apple's marker and matched the remaining marker
    // strings exactly, so either gap could publish content capture should have kept on this Mac.
    let marker = "COM.APPLE.IS-SENSITIVE";
    let c = clip(&[(marker, "hunter2"), (TEXT, "hunter2")], &[]);

    assert_eq!(
        admit(&LocalChange::Captured { clip: c }, &Policy::default(), &|_| false),
        Err(Refusal::ConcealedType(marker.into()))
    );
}

#[test]
fn a_clip_that_is_only_a_file_reference_stays_here_and_the_rest_travel_without_the_reference() {
    let policy = Policy::default();
    let refused = |c: &LocalClip| admit(&LocalChange::Captured { clip: c.clone() }, &policy, &|_| false);
    // Finder's ⌘C on one file, and on two: the URL and the files' names, Finder's way (`\r`).
    let one = clip(&[(URL, "file:///Users/me/Q3%20final.pdf"), (TEXT, "Q3 final.pdf")], &["/Users/me/Q3 final.pdf"]);
    let two = clip(&[(URL, "file:///Users/me/a.pdf"), (TEXT, "a.pdf\rb.txt")], &["/Users/me/a.pdf", "/Users/me/b.txt"]);
    // "Copy the file": the URL and the path. And a reference with no text at all.
    let copied = clip(&[(URL, "file:///Users/me/a.pdf"), (TEXT, "/Users/me/a.pdf")], &[]);
    let bare = clip(&[(URL, "file:///Users/me/a.pdf")], &[]);
    // The URL with the path written with `~`, as Paste as › ~ path writes it.
    let tilde = clip(&[(URL, "file:///Users/me/a.pdf"), (TEXT, "~/a.pdf")], &["/Users/me/a.pdf"]);
    for (name, c) in [("one", &one), ("two", &two), ("copied", &copied), ("bare", &bare), ("tilde", &tilde)] {
        assert_eq!(refused(c), Err(Refusal::FileReference), "{name}");
        assert!(shareable(c).is_none(), "{name}");
    }
    // Finder's copy with the file's icon beside it, and a copy of more files than meta.filePaths
    // lists, whose names cannot all be checked: both stay here.
    let iconed = clip(&[(URL, "file:///Users/me/a.pdf"), (TEXT, "a.pdf"), ("com.apple.icns", "icns")], &["/Users/me/a.pdf"]);
    let mut many = clip(&[(URL, "file:///Users/me/a.pdf"), (TEXT, "a.pdf\rnot-listed.pdf")], &["/Users/me/a.pdf"]);
    many.facts.file_count = 1_001;
    // And one whose names are too long to hold inline — a text flavour kept in a file, which this
    // gate cannot read — is the reference's too.
    let mut held = clip(&[(URL, "file:///Users/me/a.pdf"), (TEXT, "a.pdf")], &["/Users/me/a.pdf"]);
    held.flavors[1].inline_hex = None;
    held.flavors[1].path = Some("/Users/me/Library/Application Support/com.ataiva.dibs/blobs/x/text".into());
    for (name, c) in [("iconed", &iconed), ("many", &many), ("held", &held)] {
        assert_eq!(refused(c), Err(Refusal::FileReference), "{name}");
    }
    // A picture with a file promise or a file URL — Photos' ⌘C, a screenshot tool's Copy — is a
    // picture: it travels, without the reference.
    let photo = clip(&[("com.apple.pasteboard.promised-file-url", "file:///Users/me/IMG_1.heic"), ("public.png", "PNG")], &[]);
    let shot = clip(&[(URL, "file:///Users/me/shot.png"), ("public.png", "PNG"), (TEXT, "shot.png")], &["/Users/me/shot.png"]);
    for (name, c) in [("photo", &photo), ("shot", &shot)] {
        assert_eq!(refused(c), Ok(()), "{name}");
        assert!(shareable(c).expect("it travels").flavors.iter().any(|f| f.uti == "public.png"), "{name}");
    }
    // A reference that also carries words of its own, and one with a rich flavour: the reference
    // is dropped, the rest travels.
    let worded = clip(&[(URL, "file:///Users/me/a.pdf"), (TEXT, "see the attached report")], &["/Users/me/a.pdf"]);
    let rich = clip(&[(URL, "file:///Users/me/a.pdf"), (TEXT, "a.pdf"), ("public.html", "<b>a</b>")], &["/Users/me/a.pdf"]);
    for (name, c) in [("worded", &worded), ("rich", &rich)] {
        assert_eq!(refused(c), Ok(()), "{name}");
        let travels = shareable(c).expect("it travels");
        assert!(travels.utis.iter().all(|u| u != URL) && travels.flavors.iter().all(|f| f.uti != URL), "{name}");
        assert_eq!(travels.flavors.len(), c.flavors.len() - 1, "{name}: only the reference was dropped");
    }
    // A path copied as text is text, whatever it looks like.
    let path = clip(&[(TEXT, "/Users/me/Q3 final.pdf")], &[]);
    assert_eq!(refused(&path), Ok(()));
    assert_eq!(shareable(&path), Some(path.clone()));
}

// ---------------------------------------------------------------------------------------------
// Ruling 5: derived clips
// ---------------------------------------------------------------------------------------------

#[test]
fn a_derived_clip_inherits_its_sources_exclusion_as_the_list_stands_when_it_is_published() {
    let mut c = clip(&[(TEXT, "a summary")], &[]);
    c.facts.derived = Some(local::Derivation { from: vec!["src".into()], apps: vec!["com.work.app".into()], kept_here: false });
    let captured = LocalChange::Captured { clip: c.clone() };
    assert_eq!(admit(&captured, &Policy::default(), &|_| false), Ok(()), "an ordinary source: it syncs");
    let excluding = Policy { exclude_apps: ["com.work.app".to_owned()].into_iter().collect(), ..Policy::default() };
    assert_eq!(admit(&captured, &excluding, &|_| false), Err(Refusal::ExcludedApp("com.work.app".into())));
    let seeded = LocalChange::Seeded { clip: c.clone(), copies: 2, imported: false };
    assert_eq!(admit(&seeded, &excluding, &|_| false), Err(Refusal::ExcludedApp("com.work.app".into())), "a seed too");
    c.facts.derived = Some(local::Derivation { kept_here: true, ..Default::default() });
    assert_eq!(admit(&LocalChange::Captured { clip: c }, &Policy::default(), &|_| false), Err(Refusal::DerivedFromKeptHere));
}

/// ui-sync-polish: capture matches its ignored apps' ids ignoring case, and sync matched
/// `sync.excludeApps` exactly — so a hand-typed `com.apple.terminal` kept Terminal out of capture
/// and not out of sync. Sync now matches as capture does: whatever the case, and never by a blank
/// entry; a derived clip's source apps too.
#[test]
fn an_excluded_app_typed_in_another_case_keeps_its_clips_here_as_capture_would() {
    let mut c = clip(&[(TEXT, "from the terminal")], &[]);
    c.source_bundle_id = "com.apple.Terminal".into();
    let typed = Policy { exclude_apps: ["com.apple.terminal".to_owned(), "  ".to_owned()].into_iter().collect(), ..Policy::default() };
    assert_eq!(admit(&LocalChange::Captured { clip: c.clone() }, &typed, &|_| false), Err(Refusal::ExcludedApp("com.apple.Terminal".into())));
    let mut d = clip(&[(TEXT, "a summary of it")], &[]);
    d.facts.derived = Some(local::Derivation { from: vec!["src".into()], apps: vec!["COM.APPLE.TERMINAL".into()], kept_here: false });
    assert_eq!(admit(&LocalChange::Captured { clip: d }, &typed, &|_| false), Err(Refusal::ExcludedApp("COM.APPLE.TERMINAL".into())));
    let blank = Policy { exclude_apps: ["".to_owned(), " ".to_owned()].into_iter().collect(), ..Policy::default() };
    c.source_bundle_id = String::new();
    assert_eq!(admit(&LocalChange::Captured { clip: c }, &blank, &|_| false), Ok(()), "a blank entry matched an app with no id");
}

// ---------------------------------------------------------------------------------------------
// 0.5.0 (spec §6 item 2): a clip whose secrecy is uncertain never syncs
// ---------------------------------------------------------------------------------------------

use dibs_lib::capture::secrecy::Uncertain;

fn from(bundle_id: &str) -> LocalClip {
    let mut c = clip(&[(TEXT, "hunter2")], &[]);
    c.source_bundle_id = bundle_id.into();
    c
}

fn password_manager(bundle_id: &str) -> Refusal {
    Refusal::UncertainSecret(Uncertain::PasswordManager { bundle_id: bundle_id.into() })
}

/// "Never capture from password managers" off lets a Passwords copy into the history, and nothing
/// about the row — not hidden, no concealed type — would keep it here. Every way a clip is offered
/// to the Nest is refused: a copy, a seed of the history, and a clip un-hidden that never synced.
#[test]
fn a_copy_from_a_password_manager_never_syncs_even_when_capture_let_it_in() {
    let c = from("com.apple.Passwords");
    let refused = Err(password_manager("com.apple.Passwords"));
    assert_eq!(admit(&LocalChange::Captured { clip: c.clone() }, &Policy::default(), &|_| false), refused);
    assert_eq!(admit(&LocalChange::Seeded { clip: c.clone(), copies: 3, imported: false }, &Policy::default(), &|_| false), refused);
    let unhidden = LocalChange::Hidden { hash: c.hash.clone(), secret: false, clip: Some(c) };
    assert_eq!(admit(&unhidden, &Policy::default(), &|_| false), refused, "un-hidden, it still never syncs");
    assert_eq!(admit(&LocalChange::Captured { clip: from("com.apple.Safari") }, &Policy::default(), &|_| false), Ok(()), "the control");
    assert_eq!(local::tally(&[password_manager("com.apple.Passwords")]).get("password manager"), Some(&1));
}

/// A Firefox private window's copy, let in by the concealed-type exception: the marker type is not
/// stored, so the mark capture writes (`capture::secrecy::META_MARKED_CONCEALED`) is what keeps it.
#[test]
fn a_copy_marked_concealed_never_syncs() {
    let mut c = from("org.mozilla.firefox");
    c.facts.marked_concealed = true;
    assert_eq!(
        admit(&LocalChange::Captured { clip: c.clone() }, &Policy::default(), &|_| false),
        Err(Refusal::UncertainSecret(Uncertain::MarkedConcealed))
    );
    assert_eq!(local::tally(&[Refusal::UncertainSecret(Uncertain::MarkedConcealed)]).get("marked concealed"), Some(&1));
    c.facts.marked_concealed = false;
    assert_eq!(admit(&LocalChange::Captured { clip: c }, &Policy::default(), &|_| false), Ok(()), "the control");
}

/// A summary or rewrite of a password manager's clip carries its text. Before 0.5.0 nothing marked
/// such a clip kept here, so its source app — which `derived.apps` records — is what keeps it now,
/// counted as made from a clip kept here: Settings › Sync must not call a summary a password
/// manager's copy.
#[test]
fn a_clip_made_from_a_password_managers_clip_never_syncs() {
    let mut c = clip(&[(TEXT, "a summary")], &[]);
    c.facts.derived = Some(local::Derivation { from: vec!["src".into()], apps: vec!["com.bitwarden.desktop".into()], kept_here: false });
    assert_eq!(admit(&LocalChange::Captured { clip: c }, &Policy::default(), &|_| false), Err(Refusal::DerivedFromKeptHere));
}

/// Capture matches a bundle id trimmed and ignoring case (`capture::filter`); a rule at sync that
/// matched only the exact spelling would send what capture would have refused.
#[test]
fn the_uncertain_rule_matches_bundle_ids_as_capture_does() {
    let c = from(" COM.APPLE.PASSWORDS ");
    assert_eq!(admit(&LocalChange::Captured { clip: c }, &Policy::default(), &|_| false), Err(password_manager("com.apple.Passwords")));
}

/// Review focus 1: the ignored-apps pair synced from a 0.4.1 Mac — the user's own list, with no
/// password manager on it — is applied here, and Passwords is still refused, as a password manager.
/// This is why the rule is not a default of that list: the pair would have replaced it.
#[test]
fn an_ignored_apps_pair_from_another_mac_leaves_password_managers_refused() {
    use dibs_lib::capture::filter::should_capture;
    use dibs_lib::capture::RejectReason;
    use dibs_lib::sync::apply::{Apply, LocalHistory};
    let dir = tempfile::tempdir().expect("scratch");
    let settings = std::sync::Arc::new(dibs_lib::settings::Settings::load(dir.path()));
    let store = std::sync::Arc::new(dibs_lib::store::Store::open_in_memory().expect("a store"));
    let mut executor = dibs_lib::sync::store_history::StoreHistory::new(store, settings.clone(), dir.path().to_path_buf());
    let change = local::ignored_apps_pair(&serde_json::json!(["com.work.vpn"]).to_string(), "false").expect("whole");
    let LocalChange::SettingChanged { key, value_json } = change else { panic!("a setting") };
    executor.apply(&Apply::SetSetting { key, value_json }).expect("applied");
    assert_eq!(dibs_lib::capture::filter::ignored_apps(&settings), (vec!["com.work.vpn".to_owned()], false), "the premise: applied");

    let passwords = dibs_lib::platform::AppInfo { bundle_id: Some("com.apple.Passwords".into()), name: Some("Passwords".into()) };
    let decision = should_capture(&[TEXT.to_owned()], Some(&passwords), &settings);
    assert_eq!(decision.reason(), Some(&RejectReason::PasswordManager { bundle_id: "com.apple.Passwords".into() }));
}

/// A capture through the real pipeline, from `bundle_id`, of `types` (each flavour carrying
/// `text`), and the change sync is told of — `sync::service::captured`, which reads the stored row
/// back (`local_clip` → `facts_of`), as `tell_capture` does.
fn captured_through_the_pipeline(
    h: &(dibs_lib::platform::fake::FakeClipboard, dibs_lib::platform::fake::FakeFocusedApp, dibs_lib::store::Store, dibs_lib::settings::Settings, tempfile::TempDir),
    bundle_id: &str,
    types: &[&str],
    text: &str,
) -> LocalChange {
    let (clipboard, app, store, settings, dir) = h;
    app.set_frontmost(bundle_id, bundle_id);
    let contents: Vec<(&str, Vec<u8>)> =
        types.iter().map(|t| (*t, if *t == TEXT { text.as_bytes().to_vec() } else { Vec::new() })).collect();
    clipboard.set_contents(&contents);
    let outcome = dibs_lib::capture::capture_once(clipboard, app, store, settings, dir.path()).expect("no error").expect("recorded");
    let clip = outcome.clip().expect("a clip").clone();
    dibs_lib::sync::service::captured(store, &clip).expect("the stored row")
}

fn pipeline() -> (dibs_lib::platform::fake::FakeClipboard, dibs_lib::platform::fake::FakeFocusedApp, dibs_lib::store::Store, dibs_lib::settings::Settings, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("scratch");
    let settings = dibs_lib::settings::Settings::load(dir.path());
    (
        dibs_lib::platform::fake::FakeClipboard::new(),
        dibs_lib::platform::fake::FakeFocusedApp::new(),
        dibs_lib::store::Store::open_in_memory().expect("a store"),
        settings,
        dir,
    )
}

/// Review I2: the one link from the stored mark to the gate — `facts_of` reading
/// `meta.markedConcealed` back — held end to end. A Firefox private-window copy let in by the
/// exception is captured, read back as sync reads it, and refused; with that line broken, every
/// such copy went to the Nest and every other test stayed green.
#[test]
fn a_copy_an_exception_lets_in_is_refused_by_sync_as_capture_stored_it() {
    let h = pipeline();
    h.3.set(dibs_lib::capture::filter::KEY_CONCEALED_EXCEPTIONS, serde_json::json!(["org.mozilla.firefox"])).unwrap();
    let change = captured_through_the_pipeline(&h, "org.mozilla.firefox", &[TEXT, "org.nspasteboard.ConcealedType"], "copied in private");
    assert_eq!(admit(&change, &Policy::default(), &|_| false), Err(Refusal::UncertainSecret(Uncertain::MarkedConcealed)));
    let control = captured_through_the_pipeline(&h, "org.mozilla.firefox", &[TEXT], "an ordinary copy");
    assert_eq!(admit(&control, &Policy::default(), &|_| false), Ok(()), "the control");
}

/// The same for a password manager's copy recorded with the switch off — and copied again from
/// another app, the re-copy S-BUGS's rebase will move the source on: the clip must stay refused
/// (review's merge hazard, S-BUGS C1). It must ask `local::source_kept_here` before it moves it.
#[test]
fn a_password_managers_copy_stays_off_the_nest_through_the_real_capture_and_a_re_copy() {
    let h = pipeline();
    h.3.set(dibs_lib::capture::secrecy::KEY_IGNORE_PASSWORD_MANAGERS, serde_json::json!(false)).unwrap();
    let change = captured_through_the_pipeline(&h, "com.1password.1password", &[TEXT], "hunter2 in the vault");
    assert_eq!(admit(&change, &Policy::default(), &|_| false), Err(password_manager("com.1password.1password")));
    let again = captured_through_the_pipeline(&h, "com.apple.Notes", &[TEXT], "hunter2 in the vault");
    let LocalChange::Captured { clip } = &again else { panic!("a capture") };
    assert!(local::source_kept_here(&Policy::default(), &clip.source_bundle_id), "re-copied, its source still keeps it here");
    assert!(admit(&again, &Policy::default(), &|_| false).is_err(), "a re-copy elsewhere published it");
}

/// The one rule S-BUGS's re-copy, `admit` and the note verbs share: a password manager, or an app
/// kept out of sync, each matched trimmed and ignoring case — never a blank entry.
#[test]
fn source_kept_here_is_one_rule_for_password_managers_and_excluded_apps() {
    let policy = Policy { exclude_apps: [" com.Work.Vault ".to_owned(), " ".to_owned()].into_iter().collect(), ..Policy::default() };
    assert!(local::source_kept_here(&policy, "COM.APPLE.PASSWORDS"));
    assert!(local::source_kept_here(&policy, "com.work.vault"));
    assert!(!local::source_kept_here(&policy, "com.apple.Safari"));
    assert!(!local::source_kept_here(&policy, ""), "no app, no match");
    assert!(local::source_kept_here(&Policy::default(), "com.bitwarden.desktop"), "whatever the list says");
}

// ---------------------------------------------------------------------------------------------
// Ruling 6: what sync never reads — a census of the source
// ---------------------------------------------------------------------------------------------

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("readable").flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Every file of `src/sync/**` outside its tests: where it is, how many `super::` reach `crate::sync`
/// from it (so a chain that climbs past it can be resolved), and its non-comment lines.
struct Source {
    rel: String,
    depth: usize,
    lines: Vec<(usize, String)>,
}

fn sync_source() -> Vec<Source> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/sync");
    let mut files = Vec::new();
    rust_files(&root, &mut files);
    files.sort();
    assert!(files.len() >= 15, "found only {} files under {}", files.len(), root.display());
    let mut out = Vec::new();
    for path in files {
        let rel = path.strip_prefix(&root).expect("under root").to_string_lossy().replace('\\', "/");
        let src = std::fs::read_to_string(&path).expect("readable");
        // A test module may name anything it builds a fixture from; what sync READS is what it
        // does outside one.
        let production = &src[..src.find("\n#[cfg(test)]").unwrap_or(src.len())];
        let lines = production
            .lines()
            .enumerate()
            .filter(|(_, line)| !line.trim_start().starts_with("//"))
            .map(|(n, line)| (n + 1, line.to_owned()))
            .collect();
        // `super::` from a file climbs to its directory's module; from a `mod.rs` it climbs one
        // level further, because that file IS its directory's module.
        let depth = rel.matches('/').count();
        let depth = if rel.ends_with("mod.rs") { depth } else { depth + 1 };
        out.push(Source { depth, rel, lines });
    }
    out
}

/// What a line names through `super::` chains that climb out of `src/sync/` to the crate root —
/// `super::super::files::X` from `src/sync/local.rs` is `crate::files::X` — as crate paths.
fn super_paths(line: &str, depth: usize) -> Vec<String> {
    let climb = "super::".repeat(depth + 1);
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(at) = rest.find(&climb) {
        let after = &rest[at + climb.len()..];
        let path: String = after.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == ':').collect();
        out.push(path.trim_end_matches(':').to_owned());
        rest = &after[1.min(after.len())..];
    }
    out
}

/// The `store::<module>` a line names without `crate::` — after a `use crate::store::{self, …}`.
fn bare_store_paths(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(at) = rest.find("store::") {
        let before = rest[..at].chars().next_back();
        let after = &rest[at + "store::".len()..];
        let bare = !rest[..at].ends_with("crate::") && !before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        if bare {
            let ident: String = after.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            if !ident.is_empty() {
                out.push(format!("store::{ident}"));
            }
        }
        rest = after;
    }
    out
}

/// What crate modules a line names — `crate::files`, `crate::store::conversations` — by the path it
/// spells, with a `crate::a::{b, c::D}` group expanded to `a::b` and `a::c::D`.
fn crate_paths(line: &str) -> Vec<String> {
    let word = |s: &str| -> String { s.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == ':').collect() };
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(at) = rest.find("crate::") {
        let after = &rest[at + "crate::".len()..];
        let spelled = word(after);
        let tail = &after[spelled.len()..];
        let prefix = spelled.trim_end_matches(':').to_owned();
        if let Some(group) = tail.strip_prefix('{') {
            let inner = group.split('}').next().unwrap_or("");
            for member in inner.split(',').map(str::trim).filter(|m| !m.is_empty()) {
                let member = word(member);
                let member = member.trim_end_matches(':');
                out.push(if prefix.is_empty() { member.to_owned() } else { format!("{prefix}::{member}") });
            }
        } else {
            out.push(prefix);
        }
        rest = &after[1.min(after.len())..];
    }
    out
}

/// The string literals of a text — `"…"` with its escapes, and raw `r"…"` / `r#"…"#` — for the
/// SQL in them.
fn string_literals(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'r' && (b.get(i + 1) == Some(&b'"') || b.get(i + 1) == Some(&b'#')) && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_')) {
            let hashes = b[i + 1..].iter().take_while(|c| **c == b'#').count();
            if b.get(i + 1 + hashes) == Some(&b'"') {
                let start = i + 2 + hashes;
                let close = format!("\"{}", "#".repeat(hashes));
                if let Some(len) = text[start..].find(&close) {
                    out.push(text[start..start + len].to_owned());
                    i = start + len + close.len();
                    continue;
                }
            }
        }
        if b[i] == b'"' && (i == 0 || b[i - 1] != b'\'') {
            let mut j = i + 1;
            let mut lit = String::new();
            while j < b.len() && b[j] != b'"' {
                if b[j] == b'\\' {
                    j += 1;
                }
                if j < b.len() {
                    lit.push(b[j] as char);
                }
                j += 1;
            }
            out.push(lit);
            i = j + 1;
            continue;
        }
        i += 1;
    }
    out
}

/// The tables a literal names when it is SQL — it starts with a statement's verb, in any case —
/// after FROM, INTO, UPDATE, JOIN or TABLE in any case. The uppercase scan below finds SQL in any
/// text; this one finds lowercase SQL without taking prose for it.
fn sql_literal_tables(literal: &str) -> Vec<String> {
    let words: Vec<String> = literal
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let is_sql = words.first().is_some_and(|w| ["select", "insert", "update", "delete", "create", "with", "replace", "pragma"].contains(&w.as_str()));
    if !is_sql {
        return Vec::new();
    }
    words
        .windows(2)
        .filter(|w| ["from", "into", "update", "join", "table"].contains(&w[0].as_str()))
        .map(|w| w[1].clone())
        .filter(|t| !["select", "set", "values", "where", "or", "if", "not", "exists", "temp", "temporary"].contains(&t.as_str()))
        .collect()
}

/// The names a file gives `crate::store` — `use crate::store as s;`, `use crate::store::{self as st, …}`
/// — so `s::conversations` is read as `store::conversations`.
fn store_aliases(lines: &[(usize, String)]) -> Vec<String> {
    let mut out = Vec::new();
    for (_, line) in lines {
        if let Some(at) = line.find("crate::store as ") {
            let name: String = line[at + "crate::store as ".len()..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            out.push(name);
        }
        if let Some(at) = line.find("crate::store::{") {
            let inner = line[at + "crate::store::{".len()..].split('}').next().unwrap_or("");
            for member in inner.split(',') {
                if let Some(name) = member.trim().strip_prefix("self as ") {
                    out.push(name.trim().to_owned());
                }
            }
        }
    }
    out.retain(|n| !n.is_empty());
    out
}

/// What a line names through `alias::` for each of `aliases`, as `store::<module>`.
fn aliased_store_paths(line: &str, aliases: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for alias in aliases {
        let pattern = format!("{alias}::");
        let mut rest = line;
        while let Some(at) = rest.find(&pattern) {
            let before = rest[..at].chars().next_back();
            let after = &rest[at + pattern.len()..];
            if !before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':') {
                let ident: String = after.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                if !ident.is_empty() {
                    out.push(format!("store::{ident}"));
                }
            }
            rest = after;
        }
    }
    out
}

/// The SQL tables a text names after FROM, INTO, UPDATE, JOIN or TABLE — across lines, so a
/// statement split over several is read whole.
fn tables(text: &str) -> Vec<String> {
    let words: Vec<&str> = text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).collect();
    words
        .windows(2)
        .filter(|w| ["FROM", "INTO", "UPDATE", "JOIN", "TABLE"].contains(&w[0]))
        .map(|w| w[1].to_owned())
        .filter(|t| t.chars().all(|c| c.is_ascii_lowercase() || c == '_'))
        .collect()
}

/// RULING 6, AS A CENSUS. Sync reads clips, notes and settings and nothing else: never the
/// Selection, `places.db`, Calendar and Reminders, the Shortcuts list, Ask conversations,
/// `semantic.db` or `commands.db`. So nothing under `src/sync/` names the modules that hold them,
/// queries a table beyond clips, their flavours, notes and its own, opens a database other than
/// `dibs.db`, or publishes a collection beyond notes, settings and erase notices — and the
/// changes the app can report are the clip, note and setting ones, enumerated at compile time.
#[test]
fn sync_reads_clips_notes_and_settings_and_nothing_else() {
    // Modules sync may name, and why: the clip contract, the shared filesystem authority, the
    // store's clips, notes, delete window and cost, its boards and snippets and the snippet name
    // rules (phase 2 of the boards and snippets design, §5), the settings, the folder chooser,
    // the dataless-file read policy, and the classifier the apply re-derives a kind with. Each
    // module the ruling names is one this list leaves out.
    const ALLOWED: &[&str] = &[
        "contracts",
        "fs_anchor",
        "store::clips",
        "store::notes",
        "store::trash",
        "store::cost",
        "store::boards",
        "store::snippets",
        "snippets::names",
        "store::Store",
        "settings",
        "platform::FolderDialog",
        "platform::Result",
        // Decision 6: sync reads use one platform seam. The macOS implementation sets only the
        // current thread's dataless-file policy; the portable implementation and trait are the
        // Linux test path. Named exactly so this does not admit another platform service.
        "platform::DatalessFilePolicy",
        "platform::PortableDatalessFilePolicy",
        "platform::macos::dataless::MacDatalessFilePolicy",
        "capture::classify",
        // 0.5.0: the password-manager table and the "uncertain" predicate (`admit`'s refusal of
        // a clip whose secrecy it cannot judge). Pure data and functions over a bundle id and a
        // `meta` value: it reads nothing, so naming it reads nothing beyond clips.
        "capture::secrecy",
        // 0.5.1: the link prefixes, which `derived::cited_clips` reads a clip id after. Constants
        // and two `format!`s: it reads nothing, so naming it reads nothing beyond clips.
        "links",
        "sync",
    ];
    // Named whole, never as a prefix: `store` alone would let in `store::conversations`.
    const ALLOWED_EXACTLY: &[&str] = &["store", "store::self"];
    const NEVER: &[&str] = &["files", "agenda", "shortcuts", "ai", "recall", "shell", "vault", "store::conversations", "answers", "actions", "translate"];
    let mut named = Vec::new();
    let mut queried = Vec::new();
    let mut databases = Vec::new();
    let mut collections = Vec::new();
    for file in sync_source() {
        let whole: String = file.lines.iter().map(|(_, l)| l.as_str()).collect::<Vec<_>>().join("\n");
        let lowercase = string_literals(&whole).iter().flat_map(|l| sql_literal_tables(l)).collect::<Vec<_>>();
        let aliases = store_aliases(&file.lines);
        for table in tables(&whole).into_iter().chain(lowercase) {
            if !(table == "clips" || table == "clip_flavors" || table == "notes" || table == "sqlite_master" || table.starts_with("sync_")) {
                queried.push(format!("src/sync/{}: {table}", file.rel));
            }
        }
        for (n, line) in &file.lines {
            let at = format!("src/sync/{}:{n}", file.rel);
            let paths = crate_paths(line)
                .into_iter()
                .chain(super_paths(line, file.depth))
                .chain(bare_store_paths(line))
                .chain(aliased_store_paths(line, &aliases));
            for path in paths {
                let allowed = ALLOWED_EXACTLY.contains(&path.as_str())
                    || ALLOWED.iter().any(|a| path == *a || path.starts_with(&format!("{a}::")));
                let forbidden = NEVER.iter().any(|n| path == *n || path.starts_with(&format!("{n}::")));
                if forbidden || !allowed {
                    named.push(format!("{at}: crate::{path}"));
                }
            }
            let mut rest = line.as_str();
            while let Some(end) = rest.find(".db\"") {
                let start = rest[..end].rfind('"').map_or(0, |s| s + 1);
                let name = &rest[start..end + 3];
                if name != "dibs.db" {
                    databases.push(format!("{at}: {name}"));
                }
                rest = &rest[end + 4..];
            }
            if let Some(at_new) = line.find("ItemKey::new(") {
                let arg = line[at_new + "ItemKey::new(".len()..].split(',').next().unwrap_or("").trim().to_owned();
                // `local::narrow`'s lookup of what the lattice holds is the one variable collection,
                // and it reads, never publishes: allowed there and nowhere else.
                let lookup = file.rel == "local.rs" && arg == "collection" && line.contains(".get(&ItemKey::new(");
                const COLLECTIONS: &[&str] = &[
                    "NOTES", "SETTINGS", "NOTICES", "BOARDS", "SNIPPETS",
                    "local::NOTES", "local::SETTINGS", "local::NOTICES", "local::BOARDS", "local::SNIPPETS",
                ];
                if !lookup && !COLLECTIONS.contains(&arg.as_str()) {
                    collections.push(format!("{at}: ItemKey::new({arg}"));
                }
            }
        }
    }
    assert!(named.is_empty(), "sync names a module beyond clips, notes, settings, boards and snippets:\n  {}", named.join("\n  "));
    assert!(queried.is_empty(), "sync queries a table beyond clips, notes and its own:\n  {}", queried.join("\n  "));
    assert!(databases.is_empty(), "sync opens a database beyond dibs.db:\n  {}", databases.join("\n  "));
    assert!(collections.is_empty(), "sync publishes a collection beyond notes, settings, notices, boards and snippets:\n  {}", collections.join("\n  "));

    // Positive controls: the scanner sees what it must refuse.
    assert_eq!(crate_paths("use crate::store::conversations::Thread;"), vec!["store::conversations::Thread".to_owned()]);
    assert_eq!(crate_paths("use crate::{files, agenda::Agenda};"), vec!["files".to_owned(), "agenda::Agenda".to_owned()]);
    assert_eq!(crate_paths("use crate::store::{self, conversations};"), vec!["store::self".to_owned(), "store::conversations".to_owned()]);
    assert_eq!(tables(r#""SELECT * FROM places WHERE x""#), vec!["places".to_owned()]);
    assert_eq!(tables("\"SELECT id\n   FROM\n   commands\n WHERE x\""), vec!["commands".to_owned()], "split over lines");
    // `src/sync/local.rs` (1 super to sync), `src/sync/mod.rs` (0), `src/sync/backend/fake.rs` (2).
    assert_eq!(super_paths("use super::super::files::places_db;", 1), vec!["files::places_db".to_owned()]);
    assert_eq!(super_paths("use super::files::places_db;", 0), vec!["files::places_db".to_owned()], "mod.rs's super is the crate");
    assert_eq!(super_paths("use super::super::merge::Record;", 2), Vec::<String>::new(), "backend/'s super::super is sync");
    assert_eq!(super_paths("super::super::super::agenda::Agenda", 2), vec!["agenda::Agenda".to_owned()]);
    assert_eq!(bare_store_paths("let t = store::conversations::list(&s);"), vec!["store::conversations".to_owned()]);
    // Lowercase SQL, and SQL in a raw string, without taking prose for SQL.
    let literals = string_literals(r##"let a = "select id from places where x"; let b = r#"insert into commands (id) values (?1)"#; let c = "Updated from the lattice";"##);
    assert_eq!(literals.len(), 3, "{literals:?}");
    let found: Vec<String> = literals.iter().flat_map(|l| sql_literal_tables(l)).collect();
    assert_eq!(found, vec!["places".to_owned(), "commands".to_owned()]);
    // `store` under another name.
    let aliased = vec![(1, "use crate::store as st;".to_owned()), (2, "use crate::store::{self as db, clips};".to_owned())];
    let names = store_aliases(&aliased);
    assert_eq!(names, vec!["st".to_owned(), "db".to_owned()]);
    assert_eq!(aliased_store_paths("let x = st::conversations::list(); db::Store::open();", &names), vec!["store::conversations".to_owned(), "store::Store".to_owned()]);
    assert!(aliased_store_paths("let x = first::conversations;", &names).is_empty());
    assert_eq!(bare_store_paths("crate::store::clips::get(); super::store_history::X"), Vec::<String>::new());
    assert_eq!(tables(r#""INSERT INTO conversations (id) VALUES (?1)""#), vec!["conversations".to_owned()]);

    // The changes the app can report to sync: clips, notes, settings and the erase. A variant
    // added for anything else — a place visited, a conversation — fails to compile here first.
    fn subject(change: &LocalChange) -> &'static str {
        match change {
            LocalChange::Captured { .. }
            | LocalChange::Seeded { .. }
            | LocalChange::Pinned { .. }
            | LocalChange::Renamed { .. }
            | LocalChange::Aliased { .. }
            | LocalChange::Hidden { .. }
            | LocalChange::Deleted { .. }
            | LocalChange::ImportUndone { .. }
            | LocalChange::ErasedEverything { .. }
            | LocalChange::ErasedCarried { .. } => "clips",
            LocalChange::NoteSaved { .. } | LocalChange::NoteRemoved { .. } => "notes",
            LocalChange::SettingChanged { .. } => "settings",
            LocalChange::BoardChanged { .. } | LocalChange::BoardEdited { .. } | LocalChange::BoardRemoved { .. } => "boards",
            LocalChange::SnippetChanged { .. } | LocalChange::SnippetEdited { .. } | LocalChange::SnippetRemoved { .. } => "snippets",
        }
    }
    assert_eq!(subject(&LocalChange::NoteRemoved { id: "n".into() }), "notes");
}

// ---------------------------------------------------------------------------------------------
// Ruling 8: "Clear history on quit" erases this Mac only
// ---------------------------------------------------------------------------------------------

#[test]
fn clear_history_on_quit_says_it_erases_this_mac_only() {
    let def = SCHEMA.iter().find(|d| d.key == "clipboard.clearHistoryOnQuit").expect("the setting");
    let said = format!("{} {}", def.label, def.tooltip.unwrap_or_default()).to_lowercase();
    assert!(said.contains("this mac"), "{said}");
    assert!(said.contains("other macs"), "it says what happens on the other Macs: {said}");
    // And the quit's erase tells sync nothing: it is `trash::forget_everything`, which knows no
    // sync, and not the erase command, which does (`LocalChange::ErasedEverything`).
    let lib = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs")).expect("lib.rs");
    let on_exit = &lib[lib.find("fn on_exit(").expect("on_exit")..];
    let on_exit = &on_exit[..on_exit.find("\n}\n").expect("its end")];
    assert!(on_exit.contains("forget_on_quit"), "the quit still erases");
    // It reaches sync only to forget sync's own copy here (round 2, item 3), never to tell the
    // other Macs: no ErasedEverything, no hook that queues a change.
    assert!(on_exit.contains("forget_here_on_quit()"), "the quit leaves sync's copy of the history on this Mac");
    assert!(!on_exit.contains("ErasedEverything") && !on_exit.contains("sync::service::tell") && !on_exit.contains(".record("), "the quit's erase reaches the other Macs");
    let trash = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/store/trash.rs")).expect("trash.rs");
    assert!(!trash.contains("crate::sync"), "the store's erase must not tell the other Macs");
}

// ---------------------------------------------------------------------------------------------
// Ruling 9: Dibs Sync's folder is one of Dibs's own
// ---------------------------------------------------------------------------------------------

#[test]
fn the_sync_folders_are_dibs_own_and_no_file_verb_acts_inside_them() {
    let home = tempfile::tempdir().expect("scratch");
    let icloud = dibs_lib::sync::service::icloud_root(Some(home.path())).expect("a root");
    let default_folder = icloud.join(dibs_lib::sync::service::ICLOUD_FOLDER_NAME);
    let chosen = home.path().join("Dropbox/Notes");
    std::fs::create_dir_all(&default_folder).expect("made");
    std::fs::create_dir_all(chosen.join("devices")).expect("made");
    std::fs::write(default_folder.join("x.dibs"), b"sealed").expect("written");
    let settings_dir = tempfile::tempdir().expect("scratch");
    let settings = dibs_lib::settings::Settings::load(settings_dir.path());
    assert_eq!(dibs_lib::sync::service::own_folders(Some(&icloud), &settings), vec![default_folder.clone()]);
    settings.set("sync.folder", serde_json::json!(chosen.to_string_lossy())).expect("set");
    let own = dibs_lib::sync::service::own_folders(Some(&icloud), &settings);
    assert_eq!(own, vec![default_folder.clone(), chosen.clone()]);
    for inside in [default_folder.join("x.dibs"), chosen.join("devices")] {
        assert!(
            matches!(dibs_lib::actions::FileNoun::from_wire(&inside.to_string_lossy(), &own), Err(dibs_lib::actions::FileRefusal::DibsOwn)),
            "{} is not refused",
            inside.display()
        );
    }
    // Positive control: a file beside them is a file like any other.
    let beside = home.path().join("Dropbox/notes.txt");
    std::fs::write(&beside, b"x").expect("written");
    assert!(dibs_lib::actions::FileNoun::from_wire(&beside.to_string_lossy(), &own).is_ok());

    // A FOLDER CHOSEN WHILE THE APP RUNS is Dibs's at once: `Files` reads the list live, not as
    // the launch left it.
    let live_settings = std::sync::Arc::new(dibs_lib::settings::Settings::load(settings_dir.path()));
    live_settings.set("sync.folder", serde_json::json!("")).expect("set");
    let source_settings = live_settings.clone();
    let icloud_for_files = icloud.clone();
    let files = dibs_lib::files::Files::new(std::sync::Arc::new(dibs_lib::platform::fake::FakeBundles::new()), home.path().to_path_buf())
        .with_live_own_folders(Box::new(move || dibs_lib::sync::service::own_folders(Some(&icloud_for_files), &source_settings)));
    let later = home.path().join("Later/Notes");
    std::fs::create_dir_all(later.join("devices")).expect("made");
    let inside_later = later.join("devices");
    assert!(dibs_lib::actions::FileNoun::from_wire(&inside_later.to_string_lossy(), files.own_folders()).is_ok(), "not Dibs's yet");
    live_settings.set("sync.folder", serde_json::json!(later.to_string_lossy())).expect("chosen");
    assert!(
        matches!(dibs_lib::actions::FileNoun::from_wire(&inside_later.to_string_lossy(), files.own_folders()), Err(dibs_lib::actions::FileRefusal::DibsOwn)),
        "a folder chosen after launch is not protected until relaunch"
    );
    let held = files.own_folders();
    live_settings.set("sync.folder", serde_json::json!("")).expect("back to iCloud Drive");
    assert!(held.contains(&later), "a list handed out stays valid while it is held");
    assert!(!files.own_folders().contains(&later), "and the next one is read afresh");
    let lib = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs")).expect("lib.rs");
    let lib = &lib[..lib.find("\n#[cfg(test)]").unwrap_or(lib.len())];
    assert!(lib.contains(".with_live_own_folders("), "the app's Files reads its own folders live");
    assert!(!lib.contains(".with_own_folders("), "the app's Files takes a launch-time copy of its own folders");

    // WHEREVER THE OWN-FOLDER LIST IS BUILT, sync's folders are in it: every call of
    // `own_folders_from` outside its own tests is fed `sync::service::own_folders`.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut builders = 0;
    for file in ["lib.rs", "ipc/commands.rs"] {
        let src = std::fs::read_to_string(root.join(file)).expect("readable");
        let production = &src[..src.find("\n#[cfg(test)]").unwrap_or(src.len())];
        let mut rest = production;
        while let Some(at) = rest.find("own_folders_from(") {
            let call = &rest[at..];
            let before = &rest[..at];
            let is_definition = before.trim_end().ends_with("fn");
            if !is_definition {
                builders += 1;
                let args = &call[..call.find(";").unwrap_or(call.len()).min(1200)];
                assert!(args.contains("sync::service::own_folders("), "{file}: an own-folder list without Dibs Sync's folders:\n{args}");
            }
            rest = &call["own_folders_from(".len()..];
        }
    }
    assert_eq!(builders, 2, "the two places the list is built: the app's setup and a file noun's request");
}

// ---------------------------------------------------------------------------------------------
// Ruling 10: the iCloud Drive usage sentence covers browsing and sync
// ---------------------------------------------------------------------------------------------

#[test]
fn the_file_provider_sentence_covers_file_browsing_and_sync() {
    let plist = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Info.plist")).expect("Info.plist");
    let at = plist.find("<key>NSFileProviderDomainUsageDescription</key>").expect("the key");
    let rest = &plist[at..];
    let sentence = &rest[rest.find("<string>").expect("a string") + "<string>".len()..rest.find("</string>").expect("its end")];
    let lower = sentence.to_lowercase();
    assert!(lower.contains("never downloads a file you"), "browsing's promise: {sentence}");
    assert!(sentence.contains("Dibs Sync"), "sync's own folder is named: {sentence}");
    assert!(lower.contains("sync"), "{sentence}");
    // The owner's ruling 1: ready is not sending. "With sync on, it also keeps your history … in
    // iCloud Drive" was false for a Mac alone, and iCloud's alone (the final hunt's item 8).
    // Either way round (the re-check's #21): this Mac sends once it joins another's sync, too.
    assert!(sentence.contains("only once it syncs with another of your Macs, or you ask it to"), "ruling 1: {sentence}");
    assert!(!sentence.contains("With sync on"), "ready is not sending: {sentence}");
    assert!(sentence.len() < 400, "a sentence a person reads in a dialog: {} characters", sentence.len());
}

// ---------------------------------------------------------------------------------------------
// Decision 9: direct new-clip insertion carries ancestry with arbitrary text
// ---------------------------------------------------------------------------------------------

/// Direct insertion never matches ancestry by output bytes. Line endings, whitespace, long text
/// and non-ASCII all receive the source's uncertainty in the row's insertion transaction.
#[test]
fn direct_new_clips_keep_uncertain_ancestry_whatever_their_text() {
    use dibs_lib::capture::{capture_once, CaptureOutcome};
    use dibs_lib::platform::fake::{FakeClipboard, FakeFocusedApp};
    use dibs_lib::store::{clips, Store};
    use dibs_lib::sync::derived;

    let dir = tempfile::tempdir().expect("scratch");
    let store = Store::open(&dir.path().join("dibs.db")).expect("a store");
    let settings = dibs_lib::settings::Settings::load(dir.path());
    let board = FakeClipboard::new();
    board.set_text("the memo, word for word");
    let work = FakeFocusedApp::with_app("com.work.app", "Work");
    let source = match capture_once(&board, &work, &store, &settings, dir.path()).expect("captures") {
        Some(CaptureOutcome::Inserted { clip, .. }) => clip,
        other => panic!("source was not inserted: {other:?}"),
    };
    clips::mark_concealed(&store, &source.id).expect("marked uncertain");
    let notes = FakeFocusedApp::with_app("com.apple.Notes", "Notes");
    let long = "x".repeat(9_000);
    for text in ["  a summary with spaces around it  \n", "line one\r\nline two\r\n", "naïve café — résumé ✓", long.as_str()] {
        let made = match dibs_lib::self_write::record_new_clip(
            &store,
            &notes,
            &settings,
            dir.path(),
            &[(dibs_lib::capture::classify::UTI_TEXT.to_owned(), text.as_bytes().to_vec())],
            dibs_lib::self_write::WriteProvenance::from_clips(std::slice::from_ref(&source.id)),
        )
        .expect("records directly")
        {
            dibs_lib::self_write::NewClipRecord::Kept(recorded) => match *recorded {
                CaptureOutcome::Inserted { clip, .. } => clip,
                other => panic!("{text:?} was not inserted: {other:?}"),
            },
            other => panic!("{text:?} was not inserted: {other:?}"),
        };
        assert_eq!(made.meta[derived::META_DERIVED_UNCERTAIN], serde_json::json!(true));
        assert_eq!(made.meta[derived::META_DERIVED_FROM], serde_json::json!([source.id.clone()]));
        assert_eq!(made.meta[derived::META_DERIVED_APPS], serde_json::json!(["com.work.app"]));
    }
    let plain = dibs_lib::self_write::record_new_clip(
        &store,
        &notes,
        &settings,
        dir.path(),
        &[(dibs_lib::capture::classify::UTI_TEXT.to_owned(), b"an ordinary copy".to_vec())],
        dibs_lib::self_write::WriteProvenance::default(),
    )
    .expect("ordinary result");
    let dibs_lib::self_write::NewClipRecord::Kept(plain) = plain else {
        panic!("ordinary output was not kept")
    };
    let CaptureOutcome::Inserted { clip: plain, .. } = *plain else {
        panic!("ordinary output deduped unexpectedly")
    };
    assert!(plain.meta.get(derived::META_DERIVED_FROM).is_none());
}

// ---------------------------------------------------------------------------------------------
// Ruling 3, round 2: the pair is written and read in one step
// ---------------------------------------------------------------------------------------------

/// A reader racing the writer — sync applying the pair another Mac sent — over a bounded number of
/// writes: every read of the ignored apps and their allowlist switch — the one capture's step 3
/// and the selection read both make (`capture::filter::ignored_apps`) — is one whole pair, never
/// one half from each write.
#[test]
fn the_ignored_apps_and_their_switch_are_never_seen_one_write_apart() {
    use dibs_lib::capture::filter::{ignored_apps, KEY_IGNORED_APPS, KEY_IGNORED_APPS_INVERTED};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    const WRITES: usize = 200;
    const READS_AT_MOST: usize = 20_000_000;
    use dibs_lib::sync::apply::{Apply, LocalHistory};
    let dir = tempfile::tempdir().expect("scratch");
    let settings = Arc::new(dibs_lib::settings::Settings::load(dir.path()));
    let allow = (vec!["com.work.vpn".to_owned()], true);
    let deny = (vec!["com.spotify.client".to_owned()], false);
    settings
        .set_many(&[(KEY_IGNORED_APPS, serde_json::json!(allow.0)), (KEY_IGNORED_APPS_INVERTED, serde_json::json!(allow.1))])
        .expect("written");
    // The writer is sync's own: the pair another Mac sent, applied by the store's executor.
    let store = Arc::new(dibs_lib::store::Store::open_in_memory().expect("a store"));
    let mut executor = dibs_lib::sync::store_history::StoreHistory::new(store, settings.clone(), dir.path().to_path_buf());
    let mut write = |pair: &(Vec<String>, bool)| {
        let change = dibs_lib::sync::local::ignored_apps_pair(&serde_json::json!(pair.0).to_string(), &pair.1.to_string()).expect("whole");
        let dibs_lib::sync::local::LocalChange::SettingChanged { key, value_json } = change else { panic!("a setting") };
        executor.apply(&Apply::SetSetting { key, value_json }).expect("applied");
    };
    let done = Arc::new(AtomicBool::new(false));
    let (reads, mixed) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let reader = {
        let (settings, done, reads, mixed) = (settings.clone(), done.clone(), reads.clone(), mixed.clone());
        let (allow, deny) = (allow.clone(), deny.clone());
        std::thread::spawn(move || {
            while !done.load(Ordering::Acquire) && reads.load(Ordering::Relaxed) < READS_AT_MOST {
                let seen = ignored_apps(&settings);
                if seen != allow && seen != deny {
                    mixed.fetch_add(1, Ordering::Relaxed);
                }
                reads.fetch_add(1, Ordering::Relaxed);
            }
        })
    };
    // Wait, by count, for the reader to be reading before the first write.
    while reads.load(Ordering::Relaxed) == 0 {
        std::hint::spin_loop();
    }
    for i in 0..WRITES {
        write(if i % 2 == 0 { &deny } else { &allow });
    }
    done.store(true, Ordering::Release);
    reader.join().expect("the reader");
    let (reads, mixed) = (reads.load(Ordering::Relaxed), mixed.load(Ordering::Relaxed));
    eprintln!("ignored apps: {reads} reads over {WRITES} writes, {mixed} mixed");
    assert!(reads > WRITES, "the reader must have read while the writes ran: {reads} reads");
    assert_eq!(mixed, 0, "{mixed} of {reads} reads saw the list from one write and its switch from another");

    // And both readers read the pair through that one function.
    let src = |file: &str| std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file)).expect("readable");
    for (file, function) in [("capture/filter.rs", "pub fn should_capture"), ("ai/selection.rs", "pub fn app_refused")] {
        let text = src(file);
        let body = &text[text.find(function).unwrap_or_else(|| panic!("{function} in {file}"))..];
        let body = &body[..body.find("\n}\n").expect("its end")];
        assert!(body.contains("ignored_apps(settings)"), "{file}'s {function} reads the pair apart");
        assert!(!body.contains("get_bool(KEY_IGNORED_APPS_INVERTED)"), "{file}'s {function} reads the switch on its own");
    }
}
