//! The names an installed copy is known by, pinned.
//!
//! 0.5.1 gave Dibs one name, its identity included: the bundle id, the signing certificate, the
//! updater key's names, the Keychain services and the history's file name each changed once, in
//! that release, and what 0.5.1 carries over from 0.5.0 it carries in one module,
//! `bridge_0_5_0.rs`, which 0.5.2 deletes. From 0.5.1 on these names are fixed, because each one is
//! how an installed copy finds its own data, its permissions, its keys and its next update:
//!
//! - the bundle id keys the TCC grants, the single-instance socket, and the folder Dibs keeps its
//!   history in, Tauri's for the bundle id (`data_dir.rs`), and it is the login item's label
//!   (pinned below);
//! - the signing certificate is the designated requirement every installed copy checks an update
//!   against, so a release signed by any other would never install again (pinned below);
//! - the updater key and its password are found by name on the Mac that cuts a release (pinned
//!   below);
//! - the Keychain services hold the AI keys and the sync key, which 0.5.1 moved once, at its first
//!   launch, to the bundle id's names (pinned below);
//! - the handover flags and report files are what a running copy waits for from its successor;
//! - the history's file name, which 0.5.1 changed once, in place, to `dibs.db` (pinned below);
//! - the crate and library names are what every test id in `baselines/`, the integration tests
//!   and the fuzz targets are keyed and linked by (the executable takes the product's name
//!   instead, through `mainBinaryName`; see below);
//! - the sync folder, the suffix of every file in it, and the folder in the user's Obsidian vault
//!   their notes are copied to, which 0.5.1 named "Dibs Sync", `.dibs` and "Dibs" before any file
//!   carried the old names (pinned below).
//!
//! A rename of any of them compiles, passes every other test, and breaks every installed copy at
//! its next update. These read the source and config text, as `architecture.rs` does, and fail on
//! the first such edit.
//!
//! And the names a person or a program looks for it by, pinned the same way, because each is
//! somewhere one will look the day a release ships: the bundle and the executable in it, the
//! feed, the data folder, the log, the login item, the cask and the tokens that lead to it.
//! Every earlier name is held out of the whole tree by `scripts/check-name.mjs`, a gate step, so
//! these tests pin what the names are and leave what they are not to it.
use std::fs;
use std::path::PathBuf;

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(relative: &str) -> String {
    let path = manifest_dir().join(relative);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("could not read {}: {e}", path.display()))
}

fn json(relative: &str) -> serde_json::Value {
    serde_json::from_str(&read(relative)).unwrap_or_else(|e| panic!("{relative} is not JSON: {e}"))
}

fn assert_contains(relative: &str, needle: &str, why: &str) {
    assert!(read(relative).contains(needle), "{relative} no longer contains `{needle}`: {why}");
}

/// The `key = "value"` lines of one `[section]` of a TOML file, in order. Enough for
/// `Cargo.toml`'s two flat tables; not a TOML parser.
fn toml_section(text: &str, section: &str) -> Vec<(String, String)> {
    let header = format!("[{section}]");
    let mut lines = text.lines().skip_while(|line| line.trim() != header);
    lines.next();
    lines
        .take_while(|line| !line.trim_start().starts_with('['))
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            Some((key.trim().to_owned(), value.trim().trim_matches('"').to_owned()))
        })
        .collect()
}

/// The bundle id, `tauri.conf.json`'s `identifier`: the one home every other spelling of it is
/// checked against.
fn identifier() -> String {
    json("tauri.conf.json")["identifier"].as_str().expect("tauri.conf.json names the bundle id").to_owned()
}

/// The value of the one `NAME="value"` line at the start of a line in a shell script, or a panic
/// naming what is missing. Two such lines are a panic too: the script would mean the second.
fn shell_value(relative: &str, name: &str) -> String {
    let prefix = format!("{name}=\"");
    let text = read(relative);
    let values: Vec<&str> = text
        .lines()
        .filter_map(|line| line.strip_prefix(&prefix)?.split('"').next())
        .collect();
    assert_eq!(values.len(), 1, "{relative} sets {name} {} times, not once: {values:?}", values.len());
    values[0].to_owned()
}

/// 0.5.1 gave the app the bundle id `com.ataiva.dibs`, the name its data folder and its login
/// item already had, so the three are one name. From here on it is fixed: it keys every macOS
/// permission, the Keychain's access and the single-instance socket, and names the folder the
/// history is kept in, so a new one is a new app to macOS, with none of the user's grants and an
/// empty history. The premise of the pin this replaces, "the bundle id never changes", is the one
/// 0.5.1 ended, once, by decision (the 0.5.1 design, decision 1).
///
/// And it is not the id 0.5.0 had, which the bridge finds a 0.5.0 by (`OLD_BUNDLE_ID`): with the
/// two the same, every running copy of 0.5.1 would look like a 0.5.0 to the next launch, which
/// would wait for it to quit and then refuse to start.
#[test]
fn the_bundle_id_is_com_ataiva_dibs_the_folder_and_the_login_item_label() {
    let identifier = identifier();
    assert_eq!(
        identifier, "com.ataiva.dibs",
        "the bundle id keys every macOS permission, the Keychain's access, the single-instance socket \
         and the data folder: a new one is a new app to macOS, with none of the user's grants"
    );
    assert_contains(
        "src/login_item.rs",
        &format!(r#"pub const LABEL: &str = "{identifier}";"#),
        "the login item is labelled by the bundle id, the one reverse-DNS name the app owns",
    );
    assert_ne!(
        dibs_lib::bridge_0_5_0::OLD_BUNDLE_ID,
        identifier,
        "the bridge would take every running 0.5.1 for a 0.5.0 still running"
    );
}

/// The release is signed by "Dibs Signing", the certificate minted for 0.5.1 (2026-12-10, valid
/// until 2036-12-07), and every spelling of it agrees: the overlay `tauri build` signs with,
/// release.sh's own check of the keychain, and the leaf the installer pins. Each installed copy
/// from 0.5.1 on was granted Accessibility under, and accepts an update only by, the designated
/// requirement naming that leaf, so from here on it is fixed: a release signed by any other
/// certificate, one also called "Dibs Signing" included, costs every user paste-back and cannot
/// be installed as an update. 0.5.1 changed the certificate once, with the bundle id, because a
/// new bundle id already costs every grant (the 0.5.1 design, decision 1); that was the premise of
/// the pin this replaces, "the signing identity never changes", and 0.5.1 ended it.
#[test]
fn the_release_signs_with_dibs_signing_and_pins_that_certificate() {
    let overlay = json("tauri.release.conf.json");
    let signs_with = overlay["bundle"]["macOS"]["signingIdentity"].as_str().expect("the overlay's signingIdentity");
    let checks_for = shell_value("../scripts/release.sh", "IDENTITY");
    assert_eq!(signs_with, "Dibs Signing", "tauri build signs with another identity");
    assert_eq!(checks_for, signs_with, "release.sh checks the keychain for another identity than the one the build signs with");
    let leaf = shell_value("../scripts/release.sh", "SIGNER_SHA1");
    assert_eq!(
        leaf, "BE2DFD508EA2A77E14D90CFB75B23F9D42ABCE7F",
        "every copy from 0.5.1 on accepts only an update signed by this certificate, and holds its \
         Accessibility grant under it"
    );
    assert_eq!(
        shell_value("../scripts/install.sh", "DIBS_SIGNER_LEAF"),
        leaf.to_lowercase(),
        "install.sh would refuse every release, or accept one signed by another certificate"
    );
    assert_eq!(shell_value("../scripts/install.sh", "DIBS_SIGNER"), signs_with, "install.sh's refusal names another certificate");
}

/// The updater's minisign key and the Keychain item holding its password were renamed for Dibs
/// once, at 0.5.1, on the Mac that cuts releases: the same key material, so `tauri.conf.json`'s
/// public key, which every installed copy checks an update with, did not change. release.sh finds
/// both by these names, and distribution.md's backup steps name the same ones; a release.sh
/// naming others would refuse to release and send the owner restoring a key that was never lost.
#[test]
fn the_updater_key_and_its_password_carry_dibs_names() {
    let why = "release.sh finds the updater key and its password by these names";
    for line in [
        r#"UPDATER_KEY="$HOME/.tauri/dibs-updater.key""#,
        r#"KEYCHAIN_SERVICE="dibs-updater-key""#,
        r#"KEYCHAIN_ACCOUNT="dibs-updater""#,
    ] {
        assert_contains("../scripts/release.sh", &format!("\n{line}\n"), why);
    }
    assert_contains(
        "../docs/distribution.md",
        "security find-generic-password -s dibs-updater-key -a dibs-updater -w",
        "the backup steps print the password from another item than the one release.sh reads",
    );
}

/// 0.5.1 moved the saved keys, once, at its first launch (`bridge_0_5_0::move_keychain`), to
/// services named after the bundle id: the bundle id itself for the API keys and `<bundle
/// id>.sync` for the sync key. From then on every copy finds them there, by service, and a new
/// name finds none: the user's keys would look lost. And neither may be among the names the move
/// is from, or a launch would move a key onto itself and then delete it.
#[test]
fn the_keychain_services_are_the_bundle_id_s() {
    let identifier = identifier();
    let why = "the Keychain finds the user's saved keys by service; a new one finds none";
    assert_contains("src/secrets.rs", &format!(r#"pub(crate) const SERVICE: &str = "{identifier}";"#), why);
    let sync = dibs_lib::sync::KEYCHAIN_SERVICE;
    assert_eq!(sync, format!("{identifier}.sync"), "{why}");
    let old: Vec<&str> = dibs_lib::bridge_0_5_0::OLD_KEYCHAIN.iter().map(|(old, _)| *old).collect();
    for new in [identifier.as_str(), sync] {
        assert!(!old.contains(&new), "{new} is among the names the move is from: {old:?}");
    }
    let new: Vec<&str> = dibs_lib::bridge_0_5_0::OLD_KEYCHAIN.iter().map(|(_, new)| *new).collect();
    assert_eq!(new, [identifier.as_str(), sync], "the move is to other names than the ones the keys are read from");
}

/// The handover protocol between a running copy and its successor: the flags it starts the
/// successor with, the files it waits for, and the answer flag, its answer files and the answering
/// marker a launch asks a running copy through. No copy before 0.5.1 can hand over to one, because
/// the bundle id and the signer differ, so these names were free to change once, to `dibs-`; they
/// are pinned again from here. The regression this catches is one half of the protocol renamed
/// without the other: the waiting copy would look for a file the successor never writes, decide
/// the successor never started, and bring the previous version back (review M12); and a launch
/// would decide a running copy never answered.
#[test]
fn the_handover_names_are_dibs_names() {
    let why = "a running copy starts its successor with these flags and waits for these files";
    for needle in [
        r#""--dibs-handoff=""#,
        r#""--dibs-ready=""#,
        r#""--dibs-handover-failed=""#,
        r#""dibs-handover-""#,
        r#"pub const ANSWER_FLAG: &str = "--dibs-answer=";"#,
        r#"dir.join(format!("dibs-answer-{pid}-{attempt}.answer"))"#,
        r#"name.starts_with("dibs-answer-") && name.ends_with(".answer")"#,
        r#"dir.join(format!("dibs-{identifier}.answers"))"#,
        r#"dir.join(format!("dibs-handover-{pid}-{attempt}.ready"))"#,
        r#"pub const OPENING_SUFFIX: &str = ".opening";"#,
    ] {
        assert_contains("src/instance.rs", needle, why);
    }
}

/// 0.5.1 gave the history its own name, once, in place (`bridge_0_5_0::before_open`): from then on
/// it is `dibs.db`, and another name opens an empty history beside it. The name is one constant,
/// which every path to the history in the launch is built from: a literal in `lib.rs` would be a
/// second name for the file, which the next change of the name would miss.
#[test]
fn the_history_is_dibs_db() {
    assert_contains(
        "src/store/mod.rs",
        r#"pub const HISTORY_FILE: &str = "dibs.db";"#,
        "the history is this file in App Support; another name opens an empty one",
    );
    let lib = read("src/lib.rs");
    assert!(lib.contains("config_dir.join(store::HISTORY_FILE)"), "the launch no longer opens the history by its constant");
    assert!(!lib.contains(".db\""), "lib.rs names a database file by a literal, beside the constant");
}

/// The crate is `dibs` and the library `dibs_lib`. The names are what `cargo` builds
/// (`target/*/dibs`, before `tauri build` renames it to `mainBinaryName`), what every integration
/// test and fuzz target links, and the tracing target in a log line. They took the name before
/// 0.5.1 until then, and a rename reads in `baselines/` as every test gone missing: so the
/// baselines are re-keyed `dibs_lib` in the same release (Task 19), and the names are pinned again
/// from here.
#[test]
fn the_crate_and_library_are_dibs() {
    let cargo = read("Cargo.toml");
    let name = |section: &str| {
        toml_section(&cargo, section)
            .into_iter()
            .find(|(key, _)| key == "name")
            .map(|(_, value)| value)
    };
    assert_eq!(
        name("package").as_deref(),
        Some("dibs"),
        "the package is what `cargo` builds, `target/*/dibs`, before `tauri build` renames it to \
         mainBinaryName; the shared target directory and the fuzz crate are keyed by it"
    );
    assert_eq!(name("lib").as_deref(), Some("dibs_lib"), "main.rs, the tests and the fuzz targets link dibs_lib");
}

/// 0.5.1 named the sync folder, the Nest's files and the vault's notes folder for Dibs, once. It
/// could, because no file on any disk carried the old names: sync had never been set up (no sync
/// folder, no sync key) and the vault had no notes folder of the old name, both checked on the only
/// 0.5.0 install on 2026-12-08. From now on these names are pinned for the reason the old ones
/// were: every Mac syncing reads and writes this folder in iCloud Drive, and another name splits
/// them into two Nests; every file in the Nest is found by its suffix, and another one leaves the
/// files already there unread; and "Copy notes into the vault" fills this folder and maps its
/// files by path in `vault-notes-files.json`, so another name copies every note again beside the
/// copies already there.
#[test]
fn the_sync_folder_the_nest_files_and_the_vault_folder_say_dibs() {
    assert_contains(
        "src/sync/service.rs",
        r#"pub const ICLOUD_FOLDER_NAME: &str = "Dibs Sync";"#,
        "every Mac syncing reads and writes this folder in iCloud Drive; another name splits them into two Nests",
    );
    assert_contains(
        "src/sync/keys.rs",
        r#"pub const OBJECT_SUFFIX: &str = ".dibs";"#,
        "every object in the Nest is recognised by this suffix; another one leaves the objects already there unread",
    );
    assert_contains(
        "src/vault/notes_files.rs",
        r#"pub const FOLDER: &str = "Dibs";"#,
        "the notes already copied into the user's vault are in this folder, mapped by path",
    );
}

/// What 0.5.0 changed, so the rename itself is pinned too: the name macOS shows, the windows'
/// titles, and the one feed every copy from 0.5.0 on asks. Copies before it ask the tap
/// repository's URL under its name before 0.5.0, which GitHub redirects to this one after the
/// rename.
#[test]
fn product_is_dibs_and_feed_is_dibs_homebrew_tap() {
    let conf = json("tauri.conf.json");
    assert_eq!(conf["productName"], "Dibs");
    assert_eq!(conf["app"]["windows"][0]["title"], "Dibs");
    assert_eq!(conf["app"]["windows"][1]["title"], "Dibs \u{2014} Ask");
    assert_eq!(
        conf["plugins"]["updater"]["endpoints"],
        serde_json::json!(["https://github.com/ao/dibs-homebrew-tap/releases/latest/download/latest.json"])
    );
}

/// The bundle is `<productName>.app` — the bundler names it so. The executable inside is the
/// product's name too, `Contents/MacOS/Dibs`, through `mainBinaryName`: `tauri build` renames cargo's
/// `dibs` to it, and the name is what `ps`, Console's crash reports, spindumps and the Login Items
/// "Allow in the Background" row show a user. 0.4.1's bundle held cargo's binary, under the name
/// before 0.5.1, because it had no `mainBinaryName`.
///
/// Nothing that finds a running or installed copy depends on the old name: 0.4.1's handover waiter
/// and updater match `<bundle>/Contents/MacOS/*` and start the successor with `open`, the 0.5.0
/// login item is written from `current_exe()` at every launch, TCC's requirement names the bundle
/// id and the certificate, and release.sh and smoke-launch.sh find a running copy by bundle id and
/// by both names (`scripts/lib/smoke-launch.sh`'s `running_copy_pid`).
#[test]
fn the_bundle_and_the_executable_are_both_the_product_name() {
    let conf = json("tauri.conf.json");
    let product = conf["productName"].as_str().expect("productName");
    assert_eq!(
        conf["mainBinaryName"].as_str(),
        Some(product),
        "the executable is Contents/MacOS/<productName>, the name a user reads in ps and a crash report"
    );
}

/// The folder Dibs keeps its history in is Tauri's for the bundle id, and the launch opens no
/// other: its name is the identifier pinned above, so it changes only with that, and a second
/// folder chosen beside it would split the history in two.
#[test]
fn data_folder_names_never_change() {
    let why = "the history is kept in the bundle id's folder and nowhere else";
    assert_contains("src/data_dir.rs", "    app.path().app_config_dir()\n", why);
    assert_contains("src/lib.rs", "let tauri_dir = app.path().app_config_dir()?;\n            let config_dir = tauri_dir.clone();", why);
}

/// "Launch at login" is `~/Library/LaunchAgents/com.ataiva.dibs.plist`, labelled
/// `com.ataiva.dibs`: fixed, rather than the plugin's default of the product name, so it is a
/// reverse-DNS label, one no other vendor's agent is called, and one a later rename cannot orphan
/// — as 0.4.1's, under its product name, was orphaned by the rename at 0.5.0. The plugin is told
/// it in `lib.rs`; the cask unloads and zaps it by the same constant (`login_item.rs`'s tests).
#[test]
fn the_login_item_is_com_ataiva_dibs() {
    let why = "the login item a copy writes is the one the cask removes and the next launch finds";
    assert_contains("src/login_item.rs", r#"pub const LABEL: &str = "com.ataiva.dibs";"#, why);
    assert_contains("src/lib.rs", ".app_name(login_item::LABEL)", why);
}

/// The private pasteboard type Dibs marks its own writes with, so capture does not take them back
/// in. Every other clipboard manager and pasteboard viewer lists it among an item's types (Maccy's
/// "ignored types" field is where a user meets it), so it carries the owner's namespace, the same
/// one as the data folder and the login item. It is not continuity-bound: 0.4.1 has no such type,
/// and the marker only means something beside the writing process's own registration, so a
/// marked item from another build is already treated as external (`self_write.rs`).
#[test]
fn the_own_write_marker_is_in_the_owners_namespace() {
    let why = "the type other apps show for Dibs's own writes says whose they are";
    assert_contains("src/self_write.rs", r#"pub const OWN_WRITE_UTI: &str = "com.ataiva.dibs.OwnWrite";"#, why);
    assert_contains("src/login_item.rs", r#"pub const LABEL: &str = "com.ataiva.dibs";"#, why);
}

/// The log a user attaches to a bug report: `~/Library/Logs/Dibs/dibs.log`, rolled to `dibs.1.log`
/// and `dibs.2.log`. Support replies, CONTRIBUTING and the site's download page name the file, so a
/// rename here makes each of them send a user looking for a file that is not there.
/// `diagnostics.rs`'s own test holds the rollovers to the same stem.
#[test]
fn the_log_file_is_dibs_log() {
    let why = "every document that tells a user which file to attach names this one";
    assert_contains("src/diagnostics.rs", r#"pub const LOG_FILE: &str = "dibs.log";"#, why);
    assert_contains("src/diagnostics.rs", r#"pub const LOG_FOLDER: &str = "Dibs";"#, why);
}

/// The cask: `dibs`, in the tap `ataiva/dibs` at ao/dibs-homebrew-tap, installing `Dibs.app`
/// from the release's `Dibs.zip`. It is the only cask the repository carries: no cask under an
/// earlier token is kept, and no rename table is written from here. The folder is listed rather
/// than an earlier token looked for by name, so any second cask fails it, whatever it is called.
///
/// And `brew uninstall` quits the running copy by the bundle id before it deletes the bundle, so
/// the cask names the bundle id and no other: with another, it quits nothing, and the app is
/// deleted from under a running copy.
#[test]
fn the_cask_is_dibs() {
    let why = "brew install --cask dibs must find this cask";
    let cask = "../packaging/homebrew/Casks/dibs.rb";
    assert_contains(cask, r#"cask "dibs" do"#, why);
    assert_contains(cask, r#"  name "Dibs""#, why);
    assert_contains(cask, r#"  app "Dibs.app""#, why);
    assert_contains(
        cask,
        r#"  url "https://github.com/ao/dibs-homebrew-tap/releases/download/v#{version}/Dibs.zip""#,
        why,
    );
    let text = read(cask);
    let quits: Vec<&str> = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("quit:"))
        .map(|value| value.trim().trim_end_matches(',').trim_matches('"'))
        .collect();
    assert_eq!(quits, [identifier()], "brew uninstall quits another app, or none, before it deletes this one");
    let mut casks: Vec<String> = fs::read_dir(manifest_dir().join("../packaging/homebrew/Casks"))
        .expect("the casks folder")
        .map(|entry| entry.expect("a cask").file_name().to_string_lossy().into_owned())
        .collect();
    casks.sort();
    assert_eq!(casks, ["dibs.rb"], "a cask under an earlier token is not carried: {why}");
}
