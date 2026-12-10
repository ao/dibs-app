//! The vault's IPC commands. Thin: each is one `Vault` call, run off the main thread when it
//! touches the disk, and a clip is resolved by id here — never sent as text by the webview — so
//! the hidden-clip rule is applied in Rust, where it cannot be skipped.

use super::{AppendTarget, NewNote, Vault, VaultStatus, VaultTemplate, VaultWrite};
use crate::ipc::commands::AppState;
use crate::vault::index::VaultHit;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

/// The event every surface listens on for the badge and Settings › Obsidian.
pub const CHANGED_EVENT: &str = "vault:changed";

/// Wire `vault:changed` to `app`. Called once from `lib.rs`.
pub fn emit_changes_to(vault: &Vault, app: AppHandle) {
    vault.on_change(Arc::new(move |status: VaultStatus| {
        let _ = app.emit(CHANGED_EVENT, status);
    }));
}

/// Why a clip from a password manager, or one marked private by its app, or one made from such a
/// clip (`capture::secrecy::clip_is_uncertain`), is never written to the vault: the user can
/// explicitly attach or choose a vault note for Ask, and may sync the vault by other means — the
/// reason Ask's own `append_to_obsidian` refuses one (ruling 110; the bug hunt, F2-4).
pub const UNCERTAIN_TO_VAULT: &str = "This clip came from a password manager or was marked private by its app, or was made \
     from such a clip, so it is never written to your vault, which Ask can read.";

/// Why `clip` is never written to the vault, if it is: hidden, for the reason `actions` refuses
/// such a clip every verb — its text must not reach a file the mask cannot follow — or one Ask
/// never reads ([`UNCERTAIN_TO_VAULT`]). The privacy census finds this gate by its first line.
fn kept_from_the_vault(clip: &crate::contracts::Clip) -> Option<&'static str> {
    if crate::store::clips::is_secret(clip) {
        return Some("a hidden clip is never written to the vault");
    }
    crate::capture::secrecy::clip_is_uncertain(clip).then_some(UNCERTAIN_TO_VAULT)
}

/// A clip's full text for writing into the vault — or why it cannot be written, decided before any
/// of its text is read ([`kept_from_the_vault`]).
fn clip_text(state: &AppState, clip_id: &str) -> Result<(crate::contracts::Clip, String), String> {
    let clip = crate::store::clips::get(&state.store, clip_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "that clip is gone".to_owned())?;
    if let Some(why) = kept_from_the_vault(&clip) {
        return Err(why.to_owned());
    }
    if !crate::actions::carries_text(clip.kind) {
        return Err("only a clip with text can go to Obsidian".to_owned());
    }
    let text = crate::store::clips::plain_text(&state.store, clip_id)
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| clip.preview_text.clone());
    Ok((clip, text))
}

/// The frontmatter a note made from a clip carries: where it came from and when.
pub fn clip_frontmatter(clip: &crate::contracts::Clip) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(url) = clip.meta.get("sourceUrl").and_then(serde_json::Value::as_str).and_then(source_link) {
        out.push(("source".to_owned(), url));
    }
    if let Some(app) = clip.source.app_name.as_deref().filter(|a| !a.trim().is_empty()) {
        out.push(("app".to_owned(), app.to_owned()));
    }
    out.push(("captured".to_owned(), clip.first_copied_at.clone()));
    out
}

/// A page's address fit to keep in a note: http(s) only, and without what identifies the
/// user rather than the page — a username or password in it, the query string (session ids,
/// tracking, tokens in a magic link) and the fragment.
pub fn source_link(raw: &str) -> Option<String> {
    let mut url = url::Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    Some(url.to_string())
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f).await.map_err(|_| "the vault call stopped unexpectedly".to_owned())?
}

/// Off the main thread like every vault command: it can wait on the index while a batch of
/// the first pass is being written.
#[tauri::command(async)]
pub fn vault_status(vault: State<'_, Arc<Vault>>) -> VaultStatus {
    vault.status()
}

/// Notes matching `query`, best first; the most recently edited for an empty query.
///
/// Off the main thread: on the owner's 580 notes a search is a few milliseconds, but at the
/// 50,000 the index is designed for, a word in nearly every passage takes 50–300 ms to rank
/// (`sync::tests::vault_scale`), and on the main thread that is a frozen window per keystroke.
#[tauri::command(async)]
pub fn vault_search(vault: State<'_, Arc<Vault>>, query: String, limit: Option<u32>) -> Result<Vec<VaultHit>, String> {
    vault.search(&query, limit.unwrap_or(20).min(200)).map_err(|e| e.to_string())
}

/// Open a note in Obsidian, falling back to the file.
#[tauri::command(async)]
pub fn vault_open(vault: State<'_, Arc<Vault>>, path: String) -> Result<(), String> {
    vault.open_note(&path).map_err(|e| e.to_string())
}

/// Open the note an Ask citation names — `[[Folder/Note#Heading]]`, or a bare title — in
/// Obsidian (`Vault::open_link`).
#[tauri::command(async)]
pub fn vault_open_link(vault: State<'_, Arc<Vault>>, link: String) -> Result<(), String> {
    vault.open_link(&link).map_err(|e| e.to_string())
}

/// `[[link]]` or `[Title](path.md)`, per the vault's own setting.
#[tauri::command(async)]
pub fn vault_link(vault: State<'_, Arc<Vault>>, path: String, heading: Option<String>) -> Result<String, String> {
    vault.link(&path, heading.as_deref()).map_err(|e| e.to_string())
}

/// The core Templates plugin's templates.
#[tauri::command(async)]
pub fn vault_templates(vault: State<'_, Arc<Vault>>) -> Result<Vec<VaultTemplate>, String> {
    vault.templates().map_err(|e| e.to_string())
}

/// Append a clip to today's note or to a chosen note, always at its end — the user chose this in
/// ⌘K. Middle-note rewrites are deliberately absent because another editor may hold the old file
/// descriptor and lose a concurrent save.
#[tauri::command]
pub async fn vault_append_clip(
    state: State<'_, AppState>,
    vault: State<'_, Arc<Vault>>,
    clip_id: String,
    target: AppendTarget,
    vault_root: Option<String>,
) -> Result<VaultWrite, String> {
    let (_, text) = clip_text(&state, &clip_id)?;
    let vault = vault.inner().clone();
    blocking(move || {
        let scope = scope(&vault, vault_root.as_deref())?;
        vault.append(&scope, target, &text).map_err(|e| e.to_string())
    })
    .await
}

/// The vault the sheet was opened on, when it says; else the configured one.
fn scope(vault: &Vault, root: Option<&str>) -> Result<super::WriteScope, String> {
    match root {
        Some(root) => vault.scope_for(root),
        None => vault.scope(),
    }
    .map_err(|e| e.to_string())
}

/// A new note from a clip, with its source in the frontmatter.
#[tauri::command]
pub async fn vault_create_from_clip(
    state: State<'_, AppState>,
    vault: State<'_, Arc<Vault>>,
    clip_id: String,
    title: String,
    template: Option<String>,
    vault_root: Option<String>,
) -> Result<VaultWrite, String> {
    let (clip, text) = clip_text(&state, &clip_id)?;
    let vault = vault.inner().clone();
    let new = NewNote { title, body: text, template, frontmatter: clip_frontmatter(&clip), folder: None };
    blocking(move || {
        let scope = scope(&vault, vault_root.as_deref())?;
        vault.create_note(&scope, new).map_err(|e| e.to_string())
    })
    .await
}

/// One "Choose folder…" at a time.
static CHOOSING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct Chosen;
impl Drop for Chosen {
    fn drop(&mut self) {
        CHOOSING.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Settings › Obsidian's "Choose folder…": `NSOpenPanel` at the panel's level
/// (`platform::FolderDialog`). `None` when the user cancels; an error when the folder is not a
/// vault.
///
/// The dialog blocks the thread that asks for as long as the user takes, so it is asked from a
/// thread of its own and the answer awaited over a channel — no executor thread is held.
#[tauri::command]
pub async fn vault_choose_folder(vault: State<'_, Arc<Vault>>) -> Result<Option<String>, String> {
    let dialog = vault.folder_dialog().ok_or_else(|| "choosing a folder needs macOS".to_owned())?;
    if CHOOSING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return Err("the folder chooser is already open".to_owned());
    }
    let guard = Chosen;
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("dibs-choose-vault".into())
        .spawn(move || {
            let _guard = guard;
            let _ = tx.send(dialog.ask("Choose your Obsidian vault — the folder that has .obsidian in it"));
        })
        .map_err(|e| format!("could not show the folder chooser: {e}"))?;
    let answer = rx.await.map_err(|_| "the folder chooser closed without an answer".to_owned())?;
    match answer.map_err(|e| e.to_string())? {
        None => Ok(None),
        Some(folder) => super::vault_folder(&folder, vault.home()).map(|p| Some(p.to_string_lossy().into_owned())),
    }
}

/// Delete the index and start it again.
#[tauri::command(async)]
pub fn vault_rebuild(vault: State<'_, Arc<Vault>>) -> VaultStatus {
    vault.rebuild();
    vault.status()
}

/// Delete the index and stop indexing for this session.
#[tauri::command(async)]
pub fn vault_erase_index(vault: State<'_, Arc<Vault>>) -> VaultStatus {
    vault.erase_index();
    vault.status()
}

/// DIBS-118's migration, behind `vault.notesAsFiles`: what copying Dibs's notes into
/// `<vault>/Dibs/` would do (`apply: false`), or doing it (`apply: true`). The SQLite rows
/// are kept either way.
#[tauri::command(async)]
pub fn vault_notes_migrate(
    state: State<'_, AppState>,
    vault: State<'_, Arc<Vault>>,
    apply: bool,
) -> Result<super::notes_files::MigrationReport, String> {
    super::notes_files::migrate(&vault, &state.store, &state.settings, apply).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{Clip, ClipKind, ClipSource};

    fn clip(meta: serde_json::Value, app: Option<&str>) -> Clip {
        Clip {
            id: "c".into(),
            kind: ClipKind::Text,
            hash: "h".into(),
            preview_text: "p".into(),
            flavors: vec![],
            source: ClipSource { bundle_id: None, app_name: app.map(Into::into) },
            first_copied_at: "2026-10-27T09:00:00Z".into(),
            last_copied_at: "2026-10-27T10:00:00Z".into(),
            copy_count: 2,
            pinned: false,
            pin_alias: None,
            meta,
        }
    }

    #[test]
    fn a_clip_note_records_where_it_came_from_and_when() {
        let fm = clip_frontmatter(&clip(serde_json::json!({"sourceUrl": "https://example.com/x"}), Some("Safari")));
        assert_eq!(
            fm,
            vec![
                ("source".to_owned(), "https://example.com/x".to_owned()),
                ("app".to_owned(), "Safari".to_owned()),
                ("captured".to_owned(), "2026-10-27T09:00:00Z".to_owned()),
            ]
        );
        let fm = clip_frontmatter(&clip(serde_json::json!({"sourceUrl": "https://me:hunter2@example.com/reset?token=abc#k"}), None));
        assert_eq!(fm[0], ("source".to_owned(), "https://example.com/reset".to_owned()));
        // A `file:` or `javascript:` source is not a source worth a link.
        let fm = clip_frontmatter(&clip(serde_json::json!({"sourceUrl": "javascript:alert(1)"}), None));
        assert_eq!(fm, vec![("captured".to_owned(), "2026-10-27T09:00:00Z".to_owned())]);
    }

    /// The privacy census's vault row, and the bug hunt's F2-4: a hidden clip, a password manager's
    /// and one marked private by its app are never written to the vault; an ordinary one is.
    #[test]
    fn a_hidden_or_uncertain_clip_is_never_written_to_the_vault() {
        let hidden = clip(serde_json::json!({ crate::store::clips::META_SECRET_KEY: true }), None);
        assert_eq!(kept_from_the_vault(&hidden), Some("a hidden clip is never written to the vault"));
        let mut manager = clip(serde_json::json!({}), Some("1Password"));
        manager.source.bundle_id = Some("com.1password.1password".into());
        assert_eq!(kept_from_the_vault(&manager), Some(UNCERTAIN_TO_VAULT));
        let marked = clip(serde_json::json!({ crate::capture::secrecy::META_MARKED_CONCEALED: true }), None);
        assert_eq!(kept_from_the_vault(&marked), Some(UNCERTAIN_TO_VAULT));
        assert_eq!(kept_from_the_vault(&clip(serde_json::json!({}), Some("Safari"))), None, "the control");
        // The browser double says the same words (AGENTS.md §1.5).
        let mock = include_str!("../../../src/ipc/mockPrivacy.ts");
        assert!(mock.contains(UNCERTAIN_TO_VAULT), "mockPrivacy.ts does not say {UNCERTAIN_TO_VAULT:?}");
    }
}
