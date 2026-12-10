//! *Paste as…* on a file row (⌥↵): the forms a path is wanted in, worked out here so the panel
//! shows exactly what will be pasted.
//!
//! | Form | Pastes |
//! |---|---|
//! | `path` | `/Users/me/Clients/Q3 final.pdf` |
//! | `tilde` | `~/Clients/Q3 final.pdf` |
//! | `quoted` | `'/Users/me/Clients/Q3 final.pdf'` — one shell word, whatever the name holds |
//! | `file` | the file itself, as Finder copies it (`public.file-url`), for Mail, Slack or Finder |
//! | `markdown` | `[Q3 final.pdf](file:///Users/me/Clients/Q3%20final.pdf)` |
//! | `wiki` | `[[Q3 final.pdf]]`, or the note's vault path inside the vault (`[[Clients/Q3]]`) |

use std::path::Path;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Which form. Crosses IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum PasteForm {
    Path,
    Tilde,
    Quoted,
    File,
    Markdown,
    Wiki,
}

impl PasteForm {
    pub const ALL: &'static [PasteForm] =
        &[PasteForm::Path, PasteForm::Tilde, PasteForm::Quoted, PasteForm::File, PasteForm::Markdown, PasteForm::Wiki];

    pub fn label(self) -> &'static str {
        match self {
            PasteForm::Path => "Path",
            PasteForm::Tilde => "Path from ~",
            PasteForm::Quoted => "Quoted path, for a shell",
            PasteForm::File => "The file itself",
            PasteForm::Markdown => "Markdown link",
            PasteForm::Wiki => "[[Link]]",
        }
    }
}

/// One form, as the panel lists it. Crosses IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct PasteChoice {
    pub form: PasteForm,
    pub label: String,
    /// Exactly what is pasted (for `file`, the path the file is pasted from).
    pub preview: String,
}

/// `file:///…`, every byte outside the unreserved set and `/` percent-encoded.
pub fn file_url(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut out = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// The `[[link]]` for `path`: inside the vault, its vault-relative path (a note without `.md`, as
/// Obsidian writes it); outside, its name.
pub fn wiki_link(path: &Path, vault: Option<&Path>) -> String {
    let inner = match vault.and_then(|v| path.strip_prefix(v).ok()) {
        Some(rel) if !rel.as_os_str().is_empty() => {
            let rel = rel.to_string_lossy();
            rel.strip_suffix(".md").unwrap_or(&rel).to_owned()
        }
        _ => {
            let name = name_of(path);
            name.strip_suffix(".md").map(str::to_owned).unwrap_or(name)
        }
    };
    // `]]` and `|` would end or split the link; Obsidian refuses them in names anyway.
    format!("[[{}]]", inner.replace(['[', ']', '|'], ""))
}

/// The text of `form` for `path`.
pub fn text(form: PasteForm, path: &Path, home: &Path, vault: Option<&Path>) -> String {
    match form {
        PasteForm::Path | PasteForm::File => path.to_string_lossy().into_owned(),
        PasteForm::Tilde => super::display(path, home),
        PasteForm::Quoted => {
            let s = path.to_string_lossy();
            format!("'{}'", s.replace('\'', r"'\''"))
        }
        PasteForm::Markdown => {
            let label = name_of(path).replace(['[', ']'], "");
            format!("[{label}]({})", file_url(path))
        }
        PasteForm::Wiki => wiki_link(path, vault),
    }
}

/// Every form for `path`, for the panel's list.
pub fn choices(path: &Path, home: &Path, vault: Option<&Path>) -> Vec<PasteChoice> {
    PasteForm::ALL
        .iter()
        .map(|&form| PasteChoice { form, label: form.label().to_owned(), preview: text(form, path, home, vault) })
        .collect()
}

/// What goes on the pasteboard for `form`: the text as plain text — and for `file`, the file's
/// URL first, so an app that takes files takes the file, and the path as text for one that
/// does not.
pub fn flavours(form: PasteForm, path: &Path, home: &Path, vault: Option<&Path>) -> Vec<(String, Vec<u8>)> {
    let plain = (crate::capture::classify::UTI_TEXT.to_owned(), text(form, path, home, vault).into_bytes());
    match form {
        PasteForm::File => vec![("public.file-url".to_owned(), file_url(path).into_bytes()), plain],
        _ => vec![plain],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn each_form_reads_as_the_table_says() {
        let home = Path::new("/Users/me");
        let file = Path::new("/Users/me/Clients/Q3 final's.pdf");
        assert_eq!(text(PasteForm::Path, file, home, None), "/Users/me/Clients/Q3 final's.pdf");
        assert_eq!(text(PasteForm::Tilde, file, home, None), "~/Clients/Q3 final's.pdf");
        assert_eq!(text(PasteForm::Quoted, file, home, None), r"'/Users/me/Clients/Q3 final'\''s.pdf'");
        assert_eq!(text(PasteForm::Markdown, file, home, None), "[Q3 final's.pdf](file:///Users/me/Clients/Q3%20final%27s.pdf)");
        assert_eq!(text(PasteForm::Wiki, file, home, None), "[[Q3 final's.pdf]]");
        let vault = Path::new("/Users/me/Notes");
        assert_eq!(text(PasteForm::Wiki, Path::new("/Users/me/Notes/Clients/Q3.md"), home, Some(vault)), "[[Clients/Q3]]");
        let f = flavours(PasteForm::File, file, home, None);
        assert_eq!(f[0], ("public.file-url".to_owned(), b"file:///Users/me/Clients/Q3%20final%27s.pdf".to_vec()));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(300))]

        /// The quoted form is one shell word that reads back as the path, whatever the name.
        #[test]
        fn the_quoted_path_is_one_word_that_reads_back(name in "[^/\\x00]{1,24}") {
            let path = Path::new("/Users/me").join(&name);
            let quoted = text(PasteForm::Quoted, &path, Path::new("/Users/me"), None);
            // Undo the quoting the way `sh` reads it: '…' segments and \' between them.
            let mut out = String::new();
            let mut rest = quoted.as_str();
            while !rest.is_empty() {
                if let Some(r) = rest.strip_prefix('\'') {
                    let end = r.find('\'').expect("a closing quote");
                    out.push_str(&r[..end]);
                    rest = &r[end + 1..];
                } else if let Some(r) = rest.strip_prefix("\\'") {
                    out.push('\'');
                    rest = r;
                } else {
                    prop_assert!(false, "unquoted text in {quoted:?}");
                }
            }
            prop_assert_eq!(out, path.to_string_lossy().into_owned());
        }

        /// A file URL has nothing in it a Markdown link or a URL parser would stop at.
        #[test]
        fn a_file_url_is_all_safe_characters(name in "\\PC{1,24}") {
            prop_assume!(!name.contains('/') && !name.contains('\0'));
            let url = file_url(&Path::new("/x").join(&name));
            prop_assert!(url.bytes().all(|b| b.is_ascii_alphanumeric() || b"/-._~%:".contains(&b)), "{url}");
            prop_assert!(!url.contains(' ') && !url.contains(')'));
        }
    }
}
