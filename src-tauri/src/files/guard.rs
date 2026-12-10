//! What a file verb may touch — checked in Rust, on every call, whatever the panel sent.
//!
//! The path arrives from the webview, so it is checked as it arrives (`actions::FileNoun::
//! from_wire`: absolute, no `..`, there, never one of Dibs's own files) and then by the verb's
//! own rules here:
//!
//! - **Never Dibs's own data, from above either.** `from_wire` refuses a path *into* Dibs's
//!   folders but allows their ancestors — `~/Library`, `~` — because Reveal or Get info on those
//!   is harmless. A verb that acts on a folder's **contents** is not: zipping, copying, moving or
//!   trashing `~/Library` would take `dibs.db` with it. [`holds_dibs_data`] refuses those,
//!   and a walk ([`super::ops::summary`]) steps around the folders.
//! - **Never a secret's contents.** `~/.ssh`, `~/.aws`, `~/.gnupg`, keychains, `.env` files and
//!   private keys are refused to every verb that would read them out — into a question for a
//!   model, a clip, or a paste ([`holds_credentials`]). Judged on the path as given and on where it
//!   really is, so a symlink on the Desktop to `~/.ssh/id_ed25519` is the key it points at.
//! - **Rename refused inside the vault** ([`in_vault`]): a note's name is its links' target, and
//!   renaming it outside Obsidian breaks every `[[link]]` to it. Obsidian renames and relinks.
//!   **And the vault guarded from above** as Dibs's own folders are ([`holds_vault`]): the vault
//!   and a folder holding it (`~/src` over `~/src/vault`) are never renamed, moved or trashed, and
//!   no note is moved into or out of it — a move breaks links as a rename does.

use std::path::{Path, PathBuf};

/// Why a verb will not act. The message is the user's and never quotes the path.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("{0}")]
    Noun(String),
    #[error("That holds keys or passwords, so Dibs does not read it out.")]
    Secret,
    #[error("That folder holds Dibs's own data, so this does not act on it.")]
    DibsData,
    #[error("That note is in your Obsidian vault: rename it in Obsidian, which updates the links to it.")]
    InVault,
    #[error("That folder is or holds your Obsidian vault, so this does not act on it.")]
    HoldsVault,
    #[error("That would move a note into or out of your Obsidian vault and break the links to it: move it in Obsidian, which updates them.")]
    VaultMove,
    #[error("Move notes inside the vault in Obsidian, so it can update the links.")]
    MoveInVault,
    #[error("That note is in your Obsidian vault: move it in Obsidian, which updates the links to it.")]
    NoteMove,
    #[error("That is not a folder.")]
    NotAFolder,
    #[error("That is not a file.")]
    NotAFile,
}

/// Folders under home whose contents are credentials.
const SECRET_DIRS: &[&str] = &[
    ".ssh", ".aws", ".gnupg", ".gpg", "Library/Keychains", ".config/gcloud", ".kube", ".docker", ".password-store", ".azure",
    ".config/gh",
];
/// File names that are credentials wherever they are — and the shell and REPL histories, which
/// hold every password ever typed or pasted at a prompt.
const SECRET_NAMES: &[&str] = &[
    ".netrc", ".pgpass", ".npmrc", ".pypirc", "id_rsa", "id_dsa", "id_ecdsa", "id_ed25519", "credentials", ".git-credentials",
    "credentials.toml", ".zsh_history", ".zhistory", ".bash_history", ".sh_history", "fish_history", ".python_history",
    ".psql_history", ".mysql_history", ".sqlite_history", ".node_repl_history", ".irb_history", ".lesshst", ".vault-token",
];
/// Extensions that are keys or keychains.
const SECRET_EXTENSIONS: &[&str] = &["keychain", "keychain-db", "pem", "p12", "pfx", "ppk", "kdbx", "agilekeychain", "opvault", "1pif"];

fn name_is_credential(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    // `.env`, `.env.local`, `.env.production` — and `prod.env`.
    if lower == ".env" || lower.starts_with(".env.") || lower.ends_with(".env") {
        return true;
    }
    // `id_rsa`, `id_ed25519_work` — an SSH key's name, which has no extension (its `.pub` does).
    if SECRET_NAMES.contains(&lower.as_str()) || (lower.starts_with("id_") && !lower.contains('.')) {
        return true;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| SECRET_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Whether `path` starts with `prefix`, component by component, **case aside** — the comparison
/// a case-insensitive APFS makes, so `~/.SSH/config` is `~/.ssh/config`.
fn starts_with_any_case(path: &Path, prefix: &Path) -> bool {
    let mut p = path.components();
    prefix.components().all(|want| {
        p.next().is_some_and(|got| got.as_os_str().to_string_lossy().eq_ignore_ascii_case(&want.as_os_str().to_string_lossy()))
    })
}

fn under_secret_dir(path: &Path, home: &Path) -> bool {
    SECRET_DIRS.iter().any(|dir| starts_with_any_case(path, &home.join(dir))) || starts_with_any_case(path, Path::new("/Library/Keychains"))
}

/// Whether reading `path` out would hand over a credential: by its name and by its folder, both
/// as given and as it really is (symlinks followed — one `realpath`), case aside.
pub fn holds_credentials(path: &Path, home: &Path) -> bool {
    let check = |p: &Path| {
        name_is_credential(p)
            || under_secret_dir(p, home)
            || p.ancestors().any(|a| a.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(".ssh")))
    };
    if check(path) {
        return true;
    }
    super::disk::canonicalize(path).is_ok_and(|real| check(&real))
}

/// A folder's identity on disk — device and inode — which no spelling of its path can change.
fn identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    super::disk::metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

/// Whether the folder `outer` is `inner` or one of the folders above it — by identity, walking up
/// from where `inner` really is, as `FileNoun::from_wire` decides "inside Dibs's folders". So a
/// symlink, a second spelling of the case on APFS, or a `/private` prefix cannot hide the
/// relation. Falls back to the names when either is not there to ask.
fn is_within(inner: &Path, outer: &Path) -> bool {
    let Some(target) = identity(outer) else {
        return starts_with_any_case(inner, outer);
    };
    let real = super::disk::canonicalize(inner).unwrap_or_else(|_| inner.to_path_buf());
    real.ancestors().any(|folder| identity(folder) == Some(target)) || starts_with_any_case(inner, outer)
}

/// Whether one of Dibs's own folders is inside `folder` (or is it).
pub fn holds_dibs_data(folder: &Path, own: &[PathBuf]) -> bool {
    own.iter().any(|o| is_within(o, folder))
}

/// Whether `path` is in the vault at `vault`, or is the vault.
pub fn in_vault(path: &Path, vault: Option<&Path>) -> bool {
    vault.is_some_and(|vault| is_within(path, vault))
}

/// Whether `folder` is the vault or a folder holding it — by identity, as [`holds_dibs_data`].
pub fn holds_vault(folder: &Path, vault: Option<&Path>) -> bool {
    vault.is_some_and(|vault| is_within(vault, folder))
}

fn is_link(path: &Path) -> bool {
    super::disk::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// [`holds_vault`] for an entry renamed, moved or put in the Trash — judged as the entry itself:
/// a link to the vault (or to a folder holding it) holds nothing, and renaming, moving or
/// trashing it moves only the link.
pub fn entry_holds_vault(path: &Path, vault: Option<&Path>) -> bool {
    !is_link(path) && holds_vault(path, vault)
}

/// [`in_vault`] for an entry renamed, moved or put in the Trash: where it is, its folder followed
/// and the entry itself not — a link in the vault is in it, a link elsewhere to a note is not.
pub fn entry_in_vault(path: &Path, vault: Option<&Path>) -> bool {
    if is_link(path) {
        path.parent().is_some_and(|folder| in_vault(folder, vault))
    } else {
        in_vault(path, vault)
    }
}

/// The path the webview named, as a checked noun: `FileNoun::from_wire`'s rules, its message.
pub fn noun(path: &str, own: &[PathBuf]) -> Result<crate::actions::FileNoun, Refusal> {
    crate::actions::FileNoun::from_wire(path, own).map_err(|r| Refusal::Noun(r.to_string()))
}

/// Whether a name is one a file may be given: not empty, not `.` or `..`, no `/` or NUL, at most
/// 255 bytes — and not starting with a space or ending with one, which Finder would keep and no
/// one would see.
pub fn valid_name(name: &str) -> Result<&str, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err("Give it a name.".into());
    }
    if trimmed.contains('/') || trimmed.contains('\0') {
        return Err("A name cannot hold a “/”.".into());
    }
    if trimmed.len() > 255 {
        return Err("That name is too long.".into());
    }
    Ok(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn keys_passwords_and_env_files_are_secret_wherever_they_are() {
        let home = Path::new("/Users/me");
        for secret in [
            "/Users/me/.ssh/id_ed25519",
            "/Users/me/.ssh/config",
            "/Users/me/.aws/credentials",
            "/Users/me/src/app/.env",
            "/Users/me/src/app/.env.local",
            "/Users/me/Library/Keychains/login.keychain-db",
            "/Users/me/Desktop/server.pem",
            "/Users/me/Downloads/id_rsa",
            "/Users/me/vault.kdbx",
            "/Users/me/.netrc",
        ] {
            assert!(holds_credentials(Path::new(secret), home), "{secret}");
        }
        for fine in ["/Users/me/Documents/Q3.pdf", "/Users/me/.ssh-notes.md", "/Users/me/env.md", "/Users/me/id_rsa.pub", "/Users/me/Keynote.key", "/Users/me/id_card.jpg"] {
            assert!(!holds_credentials(Path::new(fine), home), "{fine}");
        }
    }

    /// A nit of the 0.3.0 hunt's: tokens and histories the list did not know — Cargo's and the
    /// GitHub CLI's tokens, Azure's, and the shell histories that hold every pasted password.
    #[test]
    fn tokens_and_shell_histories_are_secret_too() {
        let home = Path::new("/Users/me");
        for secret in [
            "/Users/me/.cargo/credentials.toml",
            "/Users/me/.cargo/credentials",
            "/Users/me/.config/gh/hosts.yml",
            "/Users/me/.azure/msal_token_cache.json",
            "/Users/me/.zsh_history",
            "/Users/me/.bash_history",
            "/Users/me/.local/share/fish/fish_history",
            "/Users/me/.python_history",
            "/Users/me/.psql_history",
        ] {
            assert!(holds_credentials(Path::new(secret), home), "{secret}");
        }
        for fine in ["/Users/me/.cargo/config.toml", "/Users/me/.config/git/config", "/Users/me/src/history.md"] {
            assert!(!holds_credentials(Path::new(fine), home), "{fine}");
        }
    }

    #[test]
    fn a_symlink_to_a_key_is_the_key() {
        let root = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(root.path()).unwrap();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::write(home.join(".ssh/work"), "-----BEGIN OPENSSH PRIVATE KEY-----").unwrap();
        std::os::unix::fs::symlink(home.join(".ssh/work"), home.join("notes.txt")).unwrap();
        assert!(holds_credentials(&home.join("notes.txt"), &home));
    }

    #[test]
    fn case_never_hides_a_key_or_dibs_data_on_a_case_insensitive_disk() {
        let home = Path::new("/Users/me");
        assert!(holds_credentials(Path::new("/Users/me/.SSH/config"), home));
        assert!(holds_credentials(Path::new("/Users/me/.Aws/credentials"), home));
        let own = vec![PathBuf::from("/Users/me/Library/Application Support/com.ataiva.dibs")];
        assert!(holds_dibs_data(Path::new("/Users/me/library/application support"), &own));
        // On a real folder, by identity: a second name for the same folder (a symlink) holds it too.
        let root = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(root.path()).unwrap();
        let support = base.join("Support/com.ataiva.dibs");
        std::fs::create_dir_all(&support).unwrap();
        std::os::unix::fs::symlink(base.join("Support"), base.join("Other")).unwrap();
        assert!(holds_dibs_data(&base.join("Other"), std::slice::from_ref(&support)));
        assert!(in_vault(&base.join("Other/com.ataiva.dibs"), Some(&base.join("Support"))));
        assert!(in_vault(&base.join("Support"), Some(&base.join("Support"))), "the vault itself is in the vault");
    }

    #[test]
    fn a_folder_above_dibs_data_holds_it_and_a_sibling_does_not() {
        let own = vec![PathBuf::from("/Users/me/Library/Application Support/com.ataiva.dibs")];
        assert!(holds_dibs_data(Path::new("/Users/me/Library"), &own));
        assert!(holds_dibs_data(Path::new("/Users/me"), &own));
        assert!(holds_dibs_data(Path::new("/"), &own));
        assert!(!holds_dibs_data(Path::new("/Users/me/Documents"), &own));
        assert!(!holds_dibs_data(Path::new("/Users/me/Library/Application Support/com.ataiva.dibster"), &own));
    }

    #[test]
    fn names_that_could_hide_or_climb_are_refused() {
        assert_eq!(valid_name("  Q3 final.pdf "), Ok("Q3 final.pdf"));
        for bad in ["", " ", ".", "..", "a/b", "x\0y"] {
            assert!(valid_name(bad).is_err(), "{bad:?}");
        }
        assert!(valid_name(&"x".repeat(256)).is_err());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(300))]

        /// Anything under a secret folder is secret, whatever follows it.
        #[test]
        fn everything_under_ssh_or_aws_holds_credentials(rest in "[A-Za-z0-9._-]{1,12}(/[A-Za-z0-9._-]{1,12}){0,3}", dir in prop_oneof![Just(".ssh"), Just(".aws"), Just(".gnupg")]) {
            prop_assume!(!rest.split('/').any(|p| p == ".." || p == "."));
            let home = Path::new("/Users/me");
            prop_assert!(holds_credentials(&home.join(dir).join(&rest), home));
        }

        /// A valid name is never a path: no separator, never a climb.
        #[test]
        fn a_valid_name_is_one_component(name in "\\PC{0,40}") {
            if let Ok(ok) = valid_name(&name) {
                let p = Path::new(ok);
                prop_assert_eq!(p.components().count(), 1);
                prop_assert!(!matches!(p.components().next(), Some(std::path::Component::ParentDir | std::path::Component::CurDir | std::path::Component::RootDir)));
            }
        }
    }
}
