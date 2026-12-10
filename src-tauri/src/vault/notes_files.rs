//! DIBS-118, behind `vault.notesAsFiles` (off by default): Dibs's notes as files in
//! `<vault>/Dibs/`.
//!
//! **What is built — the copy, and only the copy.** [`migrate`] writes each note to
//! `<vault>/Dibs/<title>.md`, holding exactly the note's body — no frontmatter, no title
//! line (DIBS-118 criterion 1: *"its bytes are exactly the 8 bytes of `ship it\n`"*). It
//! creates with `O_EXCL` and **never** writes a numbered duplicate: each copy is recorded in
//! [`MAP_FILE`] by note id, so a note copied before is recognised by its id, not by its name —
//! unchanged it is `copied`, edited since it is `changed` (reported, not rewritten: the copy in
//! the vault may have been edited too), and a name some other file already has is `taken`
//! (reported, skipped). **The SQLite rows are not touched**, so the notes keep working in
//! Dibs exactly as before, pins and ⌥-aliases included, until a later step makes the files
//! the source of truth and the user confirms it.
//!
//! **The map lives in Dibs's data directory, not beside the index**: the index is a cache,
//! in `~/Library/Caches`, that the system may purge and "Erase everything" deletes, and losing
//! the map would turn the next copy into duplicates — the bug it exists to prevent.
//!
//! **What is not built yet**, and why: reading and saving Dibs's notes *through* the files.
//! That replaces `store::notes`' seven functions (DIBS-118 "Mechanism") and moves pin and alias
//! to a table keyed by path, which `dibs.db` cannot gain on `next` (no schema change).
//!
//! The file name is the note's title — or, untitled, its first line, as the Notes list shows it
//! (`notesIpc.ts::noteTitle`) — made safe for Obsidian by `write::file_stem`.

use super::write::{self, Target};
use super::{Vault, VaultError, SETTING_NOTES_AS_FILES};
use crate::settings::Settings;
use crate::store::Store;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use ts_rs::TS;

/// The folder in the vault Dibs's notes are copied to. Named for Dibs in 0.5.1, before any
/// vault held a folder of the earlier name, and pinned from here: the notes already copied are
/// in it, mapped by path (`tests/identity.rs`).
pub const FOLDER: &str = "Dibs";
/// Which note went to which file, in which vault, holding what.
pub const MAP_FILE: &str = "vault-notes-files.json";

#[derive(Debug, thiserror::Error)]
pub enum MigrateError {
    #[error("turn on “Copy Dibs notes into the vault” in Settings › Obsidian first")]
    FlagOff,
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error("could not read Dibs's notes: {0}")]
    Store(String),
    #[error("could not record which notes were copied: {0}")]
    Map(String),
}

/// One note's place in the vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct NoteFile {
    pub note_id: String,
    pub path: String,
    /// `new` (will be or was written), `copied` (already in the vault as it is now), `changed`
    /// (edited in Dibs since it was copied; not rewritten), `taken` (another file has its
    /// name; skipped), `missing` (copied once, since deleted from the vault; not recreated),
    /// `not_downloaded` (in the cloud and not compared), `templater` (holds `<%`, which Templater
    /// would run), `failed`.
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct MigrationReport {
    pub files: Vec<NoteFile>,
    /// How many files this call wrote. 0 for a dry run.
    pub written: u32,
    pub applied: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Copied {
    path: String,
    /// SHA-256 of the body as copied, hex.
    sha256: String,
}

/// vault root → note id → what was copied.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Map {
    vaults: BTreeMap<String, BTreeMap<String, Copied>>,
}

impl Map {
    fn load(path: &Path) -> Result<Self, MigrateError> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| MigrateError::Map(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(MigrateError::Map(e.to_string())),
        }
    }

    fn save(&self, path: &Path) -> Result<(), MigrateError> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| MigrateError::Map(e.to_string()))?;
        #[cfg(unix)]
        let written = crate::private_files::replace(path, &bytes, crate::private_files::Flush::ToStableStorage).map(|_| ());
        #[cfg(not(unix))]
        let written = std::fs::write(path, &bytes);
        written.map_err(|e| MigrateError::Map(e.to_string()))
    }
}

fn sha(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// A note's file stem: its title, else its first line, else `Untitled`.
pub fn stem_for(title: &str, body: &str) -> String {
    let named = title.trim();
    let source = if named.is_empty() { body.trim().lines().next().unwrap_or("").trim() } else { named };
    write::file_stem(source)
}

/// Plan (`apply: false`) or perform (`apply: true`) the copy. See the module docs.
pub fn migrate(vault: &Vault, store: &Store, settings: &Settings, apply: bool) -> Result<MigrationReport, MigrateError> {
    migrate_with_create(vault, store, settings, apply, &write::create)
}

fn migrate_with_create(
    vault: &Vault,
    store: &Store,
    settings: &Settings,
    apply: bool,
    create: &dyn Fn(&Target, &str) -> write::Result<write::Written>,
) -> Result<MigrationReport, MigrateError> {
    if !settings.get_bool(SETTING_NOTES_AS_FILES).unwrap_or(false) {
        return Err(MigrateError::FlagOff);
    }
    let root = vault.writable_root()?;
    let runs_on_create = vault.templater_runs_on_create();
    let map_path = vault.data_dir().join(MAP_FILE);
    let mut map = Map::load(&map_path)?;
    let root_key = root.to_string_lossy().into_owned();
    let summaries = crate::store::notes::list(store, "", u32::MAX).map_err(|e| MigrateError::Store(e.to_string()))?;
    let mut report = MigrationReport { applied: apply, ..MigrationReport::default() };
    let mut first_create_error: Option<VaultError> = None;
    // Oldest first, so the first note to claim a title keeps it on every run.
    let mut ids: Vec<(String, String)> = summaries.into_iter().map(|s| (s.created_at, s.id)).collect();
    ids.sort();
    let mut claimed: Vec<String> = map.vaults.get(&root_key).map(|m| m.values().map(|c| c.path.to_lowercase()).collect()).unwrap_or_default();
    for (_, id) in ids {
        let Some(note) = crate::store::notes::get(store, &id).map_err(|e| MigrateError::Store(e.to_string()))? else {
            continue;
        };
        let copies = map.vaults.entry(root_key.clone()).or_default();
        let (path, state) = place(&root, &note, copies.get(&note.id), &claimed, runs_on_create);
        let mut state = state.to_owned();
        if state == "new" || state == "adopt" {
            if state == "new" && apply {
                let created = Target::resolve(&root, &path)
                    .map_err(VaultError::from)
                    .and_then(|target| create(&target, &note.body).map_err(VaultError::from));
                match created {
                    Ok(_) => report.written += 1,
                    Err(error) => {
                        state = "failed".into();
                        if first_create_error.is_none() {
                            first_create_error = Some(error);
                        }
                    }
                }
            }
            if state != "failed" {
                claimed.push(path.to_lowercase());
                if apply {
                    copies.insert(note.id.clone(), Copied { path: path.clone(), sha256: sha(&note.body) });
                }
                if state == "adopt" {
                    state = "copied".into();
                }
            }
        }
        report.files.push(NoteFile { note_id: note.id, path, state });
    }
    if apply {
        map.save(&map_path)?;
    }
    match first_create_error {
        Some(error) => Err(error.into()),
        None => Ok(report),
    }
}

/// Where a note goes and what state it is in. `adopt` is a file already in the vault holding
/// exactly this note — a copy made before the map existed — recorded rather than rewritten.
fn place(root: &Path, note: &crate::store::notes::Note, copied: Option<&Copied>, claimed: &[String], runs_on_create: bool) -> (String, &'static str) {
    #[cfg(target_os = "macos")]
    let policy = crate::platform::macos::dataless::MacDatalessFilePolicy;
    #[cfg(not(target_os = "macos"))]
    let policy = crate::platform::PortableDatalessFilePolicy;
    place_with_policy(root, note, copied, claimed, runs_on_create, &|facts| facts.is_dataless(), &policy)
}

fn place_with_policy(
    root: &Path,
    note: &crate::store::notes::Note,
    copied: Option<&Copied>,
    claimed: &[String],
    runs_on_create: bool,
    is_dataless: &dyn Fn(crate::fs_anchor::Facts) -> bool,
    policy: &dyn crate::platform::DatalessFilePolicy,
) -> (String, &'static str) {
    if let Some(c) = copied {
        let at: PathBuf = super::scan::absolute(root, &c.path);
        return (
            c.path.clone(),
            if !at.is_file() {
                "missing"
            } else if sha(&note.body) == c.sha256 {
                "copied"
            } else {
                "changed"
            },
        );
    }
    let rel = format!("{FOLDER}/{}.md", stem_for(&note.title, &note.body));
    if runs_on_create && note.body.contains("<%") {
        return (rel, "templater");
    }
    if claimed.contains(&rel.to_lowercase()) {
        return (rel, "taken");
    }
    match Target::resolve(root, &rel) {
        Ok(t) => match t.inspect() {
            Ok(checked) => {
                let same_size = checked.len == note.body.len() as u64;
                if is_dataless(checked) {
                    (rel, "not_downloaded")
                } else if !same_size {
                    (rel, "taken")
                } else {
                    match t.read_bounded_checked_with_policy(checked, super::scan::MAX_NOTE_BYTES, policy) {
                        Ok(existing) if existing == note.body.as_bytes() => (rel, "adopt"),
                        Ok(_) => (rel, "taken"),
                        Err(write::WriteError::NotDownloaded) => (rel, "not_downloaded"),
                        Err(write::WriteError::Missing) => (rel, "new"),
                        Err(_) => (rel, "failed"),
                    }
                }
            }
            Err(write::WriteError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => (rel, "new"),
            Err(_) => (rel, "failed"),
        },
        Err(_) => (rel, "failed"),
    }
}

impl Vault {
    /// The vault root when writing is possible.
    pub(crate) fn writable_root(&self) -> Result<PathBuf, VaultError> {
        self.writable().map(|(root, _, _)| root)
    }

    pub(crate) fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub(crate) fn templater_runs_on_create(&self) -> bool {
        self.writable().is_ok_and(|(_, _, o)| o.templater.runs_on_create())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Arc;

    struct NoOpen;
    impl super::super::Opener for NoOpen {
        fn open(&self, _: &str, _: bool) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn setup() -> (tempfile::TempDir, tempfile::TempDir, Arc<Vault>, Arc<Settings>, Store) {
        let data = tempfile::tempdir().unwrap();
        let vault_dir = tempfile::tempdir().unwrap();
        let settings = Arc::new(Settings::load(data.path()));
        settings.set(super::super::SETTING_PATH, serde_json::json!(vault_dir.path().to_string_lossy())).unwrap();
        let vault = Vault::new(&super::super::Dirs::in_one(data.path()), settings.clone(), None, Arc::new(NoOpen));
        let store = Store::open_in_memory().unwrap();
        (data, vault_dir, vault, settings, store)
    }

    fn note(store: &Store, title: &str, body: &str) -> String {
        let n = crate::store::notes::create(store).unwrap();
        crate::store::notes::update(store, &n.id, title, body).unwrap();
        n.id
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn every_note_file_state_is_named_in_the_wire_contract_doc() {
        // R14A-6: TypeScript keeps `state` as a string, so only this maintained field doc tells a
        // consumer which values are real. A newly emitted value must not be invisible there.
        let source = include_str!("notes_files.rs");
        let state_doc = source
            .split_once("pub struct NoteFile")
            .and_then(|(_, rest)| rest.split_once("pub state: String"))
            .map(|(doc, _)| doc)
            .expect("the NoteFile.state field");

        for state in ["new", "copied", "changed", "taken", "missing", "not_downloaded", "templater", "failed"] {
            assert!(state_doc.contains(&format!("`{state}`")), "NoteFile.state does not document {state}");
        }
    }

    #[test]
    fn a_saved_note_is_its_title_dot_md_and_nothing_else() {
        let (_d, v, vault, settings, store) = setup();
        settings.set(SETTING_NOTES_AS_FILES, serde_json::json!(true)).unwrap();
        note(&store, "Deploy runbook", "ship it\n");
        let r = migrate(&vault, &store, &settings, true).unwrap();
        assert_eq!(r.written, 1);
        assert_eq!(files(&v.path().join(FOLDER)), vec!["Deploy runbook.md"]);
        assert_eq!(fs::read(v.path().join("Dibs/Deploy runbook.md")).unwrap(), b"ship it\n");
    }

    #[test]
    fn the_copy_is_refused_with_the_flag_off_and_a_dry_run_writes_nothing() {
        let (_d, v, vault, settings, store) = setup();
        note(&store, "A", "a");
        assert!(matches!(migrate(&vault, &store, &settings, true), Err(MigrateError::FlagOff)));
        settings.set(SETTING_NOTES_AS_FILES, serde_json::json!(true)).unwrap();
        let plan = migrate(&vault, &store, &settings, false).unwrap();
        assert_eq!(plan.files[0].state, "new");
        assert!(!v.path().join(FOLDER).exists());
        assert!(!vault.data_dir().join(MAP_FILE).exists(), "a dry run records nothing");
    }

    #[test]
    fn a_copy_failure_reaches_settings_with_the_partial_files_name() {
        // R14A-5: Settings already renders a rejected migration as its alert. The migration must
        // preserve the create error instead of returning a successful report whose state is failed.
        let (_d, _v, vault, settings, store) = setup();
        settings.set(SETTING_NOTES_AS_FILES, serde_json::json!(true)).unwrap();
        note(&store, "Plan", "complete note");

        let error = migrate_with_create(&vault, &store, &settings, true, &|_, _| {
            Err(write::WriteError::CreateIncomplete {
                rel: "Dibs/Plan.md".into(),
                why: "No space left on device".into(),
            })
        })
        .unwrap_err();

        assert_eq!(
            error.to_string(),
            "Dibs created Dibs/Plan.md, but only part of the note may have been written: No space left on device; check that file before trying again"
        );
    }

    #[test]
    fn one_failed_copy_does_not_hide_or_forget_the_notes_copied_around_it() {
        // A4: one full disk must not strand an earlier copy outside the map or prevent a later
        // independent note from being copied. The first error still reaches Settings after the
        // successful mappings are durable.
        let (_d, v, vault, settings, store) = setup();
        settings.set(SETTING_NOTES_AS_FILES, serde_json::json!(true)).unwrap();
        let alpha = note(&store, "Alpha", "alpha");
        let bravo = note(&store, "Bravo", "bravo");
        let charlie = note(&store, "Charlie", "charlie");
        let attempted = std::cell::RefCell::new(Vec::new());

        let error = migrate_with_create(&vault, &store, &settings, true, &|target, body| {
            attempted.borrow_mut().push(target.rel.clone());
            if target.rel.ends_with("Bravo.md") {
                Err(write::WriteError::Io(std::io::Error::from_raw_os_error(libc::ENOSPC)))
            } else {
                write::create(target, body)
            }
        })
        .unwrap_err();

        assert!(error.to_string().contains("No space left on device"), "{error}");
        let attempted = attempted.into_inner();
        assert_eq!(attempted.len(), 3, "a failed create stopped the remaining copies: {attempted:?}");
        assert!(attempted.iter().any(|path| path.ends_with("Bravo.md")), "the injected failure was not reached");
        assert!(v.path().join("Dibs/Alpha.md").is_file());
        assert!(!v.path().join("Dibs/Bravo.md").exists());
        assert!(v.path().join("Dibs/Charlie.md").is_file());

        let retry = migrate(&vault, &store, &settings, true).unwrap();
        assert_eq!(retry.written, 1, "successful copies were absent from the saved map");
        let state = |id: &str| retry.files.iter().find(|file| file.note_id == id).unwrap().state.as_str();
        assert_eq!(state(&alpha), "copied");
        assert_eq!(state(&bravo), "new");
        assert_eq!(state(&charlie), "copied");
    }

    #[test]
    fn a_dry_run_does_not_read_a_cloud_placeholder() {
        // R13A-5: merely opening the plan must not download an evicted note. The injected check
        // makes this headless proof exercise the same branch as SF_DATALESS on macOS.
        let (_d, v, _vault, _settings, store) = setup();
        let id = note(&store, "Plan", "same bytes");
        fs::create_dir_all(v.path().join(FOLDER)).unwrap();
        fs::write(
            v.path().join("Dibs/Plan.md"),
            "a placeholder's logical bytes need not match this note",
        )
        .unwrap();
        let note = crate::store::notes::get(&store, &id).unwrap().unwrap();
        let checks = std::cell::Cell::new(0);
        let policy = crate::platform::fake::FakeDatalessFilePolicy::default();

        let (path, state) = place_with_policy(
            v.path(),
            &note,
            None,
            &[],
            false,
            &|_| {
                checks.set(checks.get() + 1);
                true
            },
            &policy,
        );

        assert_eq!(checks.get(), 1);
        assert_eq!(policy.read_count(), 0);
        assert_eq!((path.as_str(), state), ("Dibs/Plan.md", "not_downloaded"));
    }

    #[test]
    #[cfg(unix)]
    fn a_copy_candidate_swapped_for_a_symlink_after_the_check_is_refused() {
        // R14A-2: the candidate lookup used to leave the vault anchor after this check and follow
        // a replacement link. The copy plan must never read the link target.
        let (_d, v, _vault, _settings, store) = setup();
        let id = note(&store, "Plan", "same bytes");
        let folder = v.path().join(FOLDER);
        fs::create_dir_all(&folder).unwrap();
        let candidate = folder.join("Plan.md");
        fs::write(&candidate, "same bytes").unwrap();
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.md");
        fs::write(&secret, "same bytes").unwrap();
        let note = crate::store::notes::get(&store, &id).unwrap().unwrap();
        let policy = crate::platform::fake::FakeDatalessFilePolicy::default();

        let (_, state) = place_with_policy(v.path(), &note, None, &[], false, &|_| {
            fs::remove_file(&candidate).unwrap();
            std::os::unix::fs::symlink(&secret, &candidate).unwrap();
            false
        }, &policy);

        assert_eq!(state, "failed");
        assert_eq!(policy.read_count(), 0, "the symlink target was never read");
    }

    #[test]
    #[cfg(unix)]
    fn a_copy_candidate_swapped_for_a_fifo_after_the_check_is_refused() {
        // R14A-2: O_NONBLOCK plus the opened descriptor's regular-file check must reject a FIFO.
        // A writer supplies bytes to the old blocking path so this regression proof fails instead
        // of hanging when the anchored read is removed.
        use std::io::Write as _;
        use std::os::unix::ffi::OsStrExt as _;

        let (_d, v, _vault, _settings, store) = setup();
        let id = note(&store, "Plan", "same bytes");
        let folder = v.path().join(FOLDER);
        fs::create_dir_all(&folder).unwrap();
        let candidate = folder.join("Plan.md");
        fs::write(&candidate, "same bytes").unwrap();
        let note = crate::store::notes::get(&store, &id).unwrap().unwrap();
        let policy = crate::platform::fake::FakeDatalessFilePolicy::default();

        let (_, state) = place_with_policy(v.path(), &note, None, &[], false, &|_| {
            fs::remove_file(&candidate).unwrap();
            let path = std::ffi::CString::new(candidate.as_os_str().as_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
            let writer_path = candidate.clone();
            std::thread::spawn(move || {
                if let Ok(mut writer) = fs::OpenOptions::new().write(true).open(writer_path) {
                    let _ = writer.write_all(b"same bytes");
                }
            });
            false
        }, &policy);

        assert_eq!(state, "failed");
        assert_eq!(policy.read_count(), 0, "the FIFO was never read");
    }

    #[test]
    fn a_copy_candidate_over_the_note_read_cap_is_refused_without_reading_it() {
        // R14A-2: a hostile candidate cannot make the copy plan allocate from its unbounded size.
        let (_d, v, _vault, _settings, store) = setup();
        let body = "x".repeat(super::super::scan::MAX_NOTE_BYTES as usize + 1);
        let id = note(&store, "Plan", &body);
        fs::create_dir_all(v.path().join(FOLDER)).unwrap();
        fs::write(v.path().join("Dibs/Plan.md"), &body).unwrap();
        let note = crate::store::notes::get(&store, &id).unwrap().unwrap();
        let policy = crate::platform::fake::FakeDatalessFilePolicy::default();

        let (_, state) = place_with_policy(v.path(), &note, None, &[], false, &|_| false, &policy);

        assert_eq!(state, "failed");
        assert_eq!(policy.read_count(), 0, "the oversized candidate was never read");
    }

    #[test]
    fn a_copy_candidate_evicted_after_the_check_is_not_downloaded() {
        // R14A-3: the materialisation-off policy is installed immediately before the read. The
        // fake returns the EDEADLK macOS uses when File Provider wins that final interval.
        let (_d, v, _vault, _settings, store) = setup();
        let id = note(&store, "Plan", "same bytes");
        fs::create_dir_all(v.path().join(FOLDER)).unwrap();
        fs::write(v.path().join("Dibs/Plan.md"), "same bytes").unwrap();
        let note = crate::store::notes::get(&store, &id).unwrap().unwrap();
        let policy = crate::platform::fake::FakeDatalessFilePolicy::default();

        let (_, state) = place_with_policy(v.path(), &note, None, &[], false, &|_| {
            policy.fail_next_read();
            false
        }, &policy);

        assert_eq!(state, "not_downloaded");
        assert_eq!(policy.read_count(), 1);
    }

    #[test]
    fn a_note_edited_since_its_copy_is_changed_never_a_numbered_duplicate() {
        let (_d, v, vault, settings, store) = setup();
        settings.set(SETTING_NOTES_AS_FILES, serde_json::json!(true)).unwrap();
        let id = note(&store, "Plan", "v1");
        migrate(&vault, &store, &settings, true).unwrap();
        crate::store::notes::update(&store, &id, "Plan", "v2").unwrap();
        let again = migrate(&vault, &store, &settings, true).unwrap();
        assert_eq!(again.written, 0);
        assert_eq!(again.files[0].state, "changed");
        assert_eq!(files(&v.path().join(FOLDER)), vec!["Plan.md"]);
        assert_eq!(fs::read_to_string(v.path().join("Dibs/Plan.md")).unwrap(), "v1", "the copy is not rewritten");
    }

    #[test]
    fn a_taken_name_is_skipped_and_a_rerun_writes_nothing() {
        let (_d, v, vault, settings, store) = setup();
        settings.set(SETTING_NOTES_AS_FILES, serde_json::json!(true)).unwrap();
        fs::create_dir_all(v.path().join(FOLDER)).unwrap();
        fs::write(v.path().join("Dibs/Plan.md"), "the user's own Plan").unwrap();
        let plan = note(&store, "Plan", "dibs's plan");
        let twin = note(&store, "Other", "x");
        let twin2 = note(&store, "Other", "y");
        note(&store, "", "untitled first line\nmore");
        let r = migrate(&vault, &store, &settings, true).unwrap();
        let state = |id: &str| r.files.iter().find(|f| f.note_id == id).unwrap().state.clone();
        assert_eq!(state(&plan), "taken");
        assert_eq!(state(&twin), "new");
        assert_eq!(state(&twin2), "taken", "two notes, one name: the second is not numbered");
        assert_eq!(files(&v.path().join(FOLDER)), vec!["Other.md", "Plan.md", "untitled first line.md"]);
        assert_eq!(fs::read_to_string(v.path().join("Dibs/Plan.md")).unwrap(), "the user's own Plan");
        let again = migrate(&vault, &store, &settings, true).unwrap();
        assert_eq!(again.written, 0);
        assert_eq!(crate::store::notes::count(&store).unwrap(), 4, "the SQLite rows are kept");
    }

    #[test]
    fn a_copy_deleted_from_the_vault_is_reported_not_recreated() {
        let (_d, v, vault, settings, store) = setup();
        settings.set(SETTING_NOTES_AS_FILES, serde_json::json!(true)).unwrap();
        note(&store, "Gone", "g");
        migrate(&vault, &store, &settings, true).unwrap();
        fs::remove_file(v.path().join("Dibs/Gone.md")).unwrap();
        let r = migrate(&vault, &store, &settings, true).unwrap();
        assert_eq!((r.files[0].state.as_str(), r.written), ("missing", 0));
        assert!(!v.path().join("Dibs/Gone.md").exists());
    }
}
