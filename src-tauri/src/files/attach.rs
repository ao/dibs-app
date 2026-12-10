//! ⌘↵ on a file row: the file as an attachment to a question — `ask_attachment` kind `file`.
//!
//! Nothing is sent by attaching: this reads the file **on this Mac** so the chip can say what
//! will go and how much, and the question goes only on ↵, with this text as its context. The
//! read follows every rule a verb's does, and Ask's own:
//!
//! - **Refused outright** for anything that holds keys or passwords — `~/.ssh`, `~/.aws`, `.env`
//!   files, keychains, private keys ([`super::guard::holds_credentials`]) — and for Dibs's own files
//!   (the noun check).
//! - **A placeholder is not read** without the user's OK ([`super::read::Download`]): attached
//!   with `download: false`, a OneDrive file not on this Mac answers "not on this Mac", and the
//!   chip asks.
//! - **A passage that looks like a credential is left out** — `vault::privacy::Secrets`, the
//!   detector the vault's attachments use, with the user's `clipboard.ignoredRegexps` — and the
//!   chip says how many were.
//! - **Capped**: [`MAX_CHARS`] of text, from at most [`MAX_BYTES`] of file; a PDF's text through
//!   PDFKit (`FileShell::pdf_text`); a folder as its offline summary (names and counts, never a
//!   file's bytes); a package — a Keynote deck, an RTF with pictures — as the document it is
//!   ([`package`]), never as the folder it is made of.

use std::path::{Path, PathBuf};

use super::read::{self, Download, ReadError};
use super::system::FileShell;

/// The most text one file attaches — the same ceiling as a clip's attachment.
pub const MAX_CHARS: usize = 64 * 1024;
/// The most of a text file read to find it.
pub const MAX_BYTES: usize = 256 * 1024;

/// What a file attaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attached {
    pub name: String,
    /// "~/Clients/Q3.pdf · PDF text · 2 passages left out: they look like passwords or keys".
    pub detail: String,
    pub text: String,
    pub truncated: bool,
    /// `dibs://file/…` (`crate::links::FILE` and the absolute path), what an answer cites it by.
    pub cite: String,
}

/// Why a file was not attached. `NotHere` is the one the chip asks about.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AttachError {
    #[error("{0}")]
    Refused(#[from] super::guard::Refusal),
    #[error("{0}")]
    Read(#[from] ReadError),
    #[error("That file has no text Dibs can read — try Image text for a picture, or open it.")]
    NoText,
}

/// What `kind == "pdf"` and friends are, by extension.
fn is_pdf(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

/// Split into passages at blank lines, and leave out each that looks like a credential.
fn without_secrets(text: &str, secrets: &crate::vault::privacy::Secrets) -> (String, usize) {
    let mut out = String::new();
    let mut withheld = 0;
    for passage in text.split("\n\n") {
        if secrets.found_in(passage) {
            withheld += 1;
            continue;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(passage);
    }
    (out, withheld)
}

/// Read `path` for a question. `own` is Dibs's folders; `fence` home and the folders a folder's
/// summary never walks into (`Files::fence`); `ignored` the user's `clipboard.ignoredRegexps`.
pub fn attach(
    path: &str,
    own: &[PathBuf],
    fence: &super::fence::Fence,
    ignored: &[String],
    shell: &dyn FileShell,
    download: Download,
) -> Result<Attached, AttachError> {
    let home = fence.home();
    let noun = super::guard::noun(path, own)?;
    let path = noun.path.as_path();
    if super::guard::holds_credentials(path, home) {
        return Err(super::guard::Refusal::Secret.into());
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let shown = super::friendly(path, home);
    // A package by its name or by where it really is, as its row judges it (`files::hit`): a link
    // to a deck is the deck, and was attached as a summary of its `Data/` and `Index/`.
    let document = if !noun.is_dir {
        None
    } else if super::is_package(path) {
        Some(path.to_path_buf())
    } else {
        super::disk::canonicalize(path).ok().filter(|real| super::is_package(real))
    };
    let (raw, how, cut) = if let Some(document) = &document {
        package(document, own, fence, shell, download)?
    } else if noun.is_dir {
        if super::guard::holds_dibs_data(path, own) {
            return Err(super::guard::Refusal::DibsData.into());
        }
        (super::ops::summary(path, own, fence), "the folder's contents, by name", false)
    } else if is_pdf(path) {
        // PDFKit reads the file, so the placeholder rule is asked first.
        read::open(path, home, download)?;
        let text = shell.pdf_text(path, MAX_CHARS + 1).filter(|t| !t.trim().is_empty()).ok_or(AttachError::NoText)?;
        let cut = text.chars().count() > MAX_CHARS;
        (text, "PDF text", cut)
    } else {
        let read = match read::text(path, home, MAX_BYTES, download) {
            Err(ReadError::NotText) => return Err(AttachError::NoText),
            other => other?,
        };
        (read.text, "text", read.truncated)
    };
    let secrets = crate::vault::privacy::Secrets::new(ignored);
    let (kept, withheld) = without_secrets(&raw, &secrets);
    let (text, capped) = crate::ai::tools::clip_text(&kept, MAX_CHARS);
    if text.trim().is_empty() {
        return Err(AttachError::NoText);
    }
    let mut detail = format!("{shown} · {how}");
    match withheld {
        0 => {}
        1 => detail.push_str(" · 1 passage left out: it looks like a password or key"),
        n => detail.push_str(&format!(" · {n} passages left out: they look like passwords or keys")),
    }
    Ok(Attached {
        name,
        detail,
        text,
        truncated: cut || capped || withheld > 0,
        cite: format!("{}{}", crate::links::FILE, super::paste_as::file_url(path).trim_start_matches("file://")),
    })
}

/// Where some apps keep a PDF of the document inside its package (Quick Look reads it too).
const PACKAGE_PREVIEW: &str = "QuickLook/Preview.pdf";

/// A package attached as the document it is: what Get info says of it — its name, kind and size
/// (`ops::info`) — and its text where Dibs has a reader: the PDF preview some apps keep inside
/// ([`PACKAGE_PREVIEW`]), read under the placeholder rule as a PDF is. Never a summary of its
/// insides: `Data/`, `Index/`, `preview.jpg` are how the app stores the document, not what it says.
fn package(path: &Path, own: &[PathBuf], fence: &super::fence::Fence, shell: &dyn FileShell, download: Download) -> Result<(String, &'static str, bool), AttachError> {
    let about = super::ops::info(path, own, fence).map_err(|e| ReadError::Io(e.kind().to_string()))?;
    let preview = path.join(PACKAGE_PREVIEW);
    if !super::disk::symlink_metadata(&preview).is_ok_and(|m| m.is_file()) {
        return Ok((about, "what the document is", false));
    }
    read::open(&preview, fence.home(), download)?;
    match shell.pdf_text(&preview, MAX_CHARS + 1).filter(|t| !t.trim().is_empty()) {
        Some(text) => {
            let cut = text.chars().count() > MAX_CHARS;
            Ok((format!("{about}\n\n{text}"), "the document and its preview's text", cut))
        }
        None => Ok((about, "what the document is", false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::system::FakeShell;

    struct Disk {
        _root: tempfile::TempDir,
        home: PathBuf,
        own: Vec<PathBuf>,
    }

    fn disk() -> Disk {
        let root = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(root.path()).unwrap().join("me");
        let own = home.join("Library/Application Support/com.ataiva.dibs");
        for d in [&own, &home.join(".ssh"), &home.join("Clients"), &home.join("src/app")] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(own.join("dibs.db"), "history").unwrap();
        std::fs::write(home.join(".ssh/id_ed25519"), "-----BEGIN OPENSSH PRIVATE KEY-----").unwrap();
        std::fs::write(home.join("src/app/.env"), "API_KEY=abc").unwrap();
        std::fs::write(home.join("Clients/brief.md"), "# Brief\n\nShip in March.\n\npassword: hunter2hunter2\n\nBudget is fine.").unwrap();
        std::fs::write(home.join("Clients/Q3.pdf"), "%PDF-1.7").unwrap();
        Disk { _root: root, home, own: vec![own] }
    }

    fn go(d: &Disk, rel: &str, shell: &FakeShell) -> Result<Attached, AttachError> {
        let fence = crate::files::fence::Fence::new(&d.home, Path::new(crate::files::fence::VOLUMES));
        attach(d.home.join(rel).to_str().unwrap(), &d.own, &fence, &[], shell, Download::Refuse)
    }

    #[test]
    fn a_text_file_attaches_without_the_passage_that_looks_like_a_password() {
        let d = disk();
        let got = go(&d, "Clients/brief.md", &FakeShell::default()).unwrap();
        assert!(got.text.contains("Ship in March.") && got.text.contains("Budget is fine."), "{}", got.text);
        assert!(!got.text.contains("hunter2"), "{}", got.text);
        assert!(got.detail.ends_with("1 passage left out: it looks like a password or key"), "{}", got.detail);
        assert!(got.truncated);
    }

    #[test]
    fn keys_env_files_and_dibs_own_files_are_refused() {
        let d = disk();
        let shell = FakeShell::default();
        assert_eq!(go(&d, ".ssh/id_ed25519", &shell), Err(AttachError::Refused(super::super::guard::Refusal::Secret)));
        assert_eq!(go(&d, "src/app/.env", &shell), Err(AttachError::Refused(super::super::guard::Refusal::Secret)));
        assert!(matches!(go(&d, "Library/Application Support/com.ataiva.dibs/dibs.db", &shell), Err(AttachError::Refused(_))));
        // A folder above Dibs's data is refused as a folder to attach.
        assert_eq!(go(&d, "Library", &shell), Err(AttachError::Refused(super::super::guard::Refusal::DibsData)));
    }

    #[test]
    fn a_pdf_is_its_text_and_a_folder_its_summary() {
        let d = disk();
        let shell = FakeShell { pdf: Some("Quarterly revenue rose.".into()), ..FakeShell::default() };
        let pdf = go(&d, "Clients/Q3.pdf", &shell).unwrap();
        assert_eq!(pdf.text, "Quarterly revenue rose.");
        assert!(pdf.detail.contains("PDF text"));
        assert!(pdf.cite.starts_with(&format!("{}/", crate::links::FILE)), "{}", pdf.cite);
        let scan = FakeShell::default();
        assert_eq!(go(&d, "Clients/Q3.pdf", &scan), Err(AttachError::NoText));
        let folder = go(&d, "Clients", &scan).unwrap();
        assert!(folder.text.starts_with("Clients — 2 files"), "{}", folder.text);
    }

    /// The re-check of the hunt's 8: a package is a document everywhere else, and ⌘↵ attached a
    /// Keynote deck as a folder — a summary of `Data/` and `Index/`, how Keynote stores a deck, not
    /// what it says. Attached as a file: its name, kind and size, and its text where a reader exists
    /// (the preview PDF some apps keep inside); never its insides.
    #[test]
    fn a_package_is_attached_as_the_document_it_is_and_never_as_its_insides() {
        let d = disk();
        for f in ["Clients/Deck.key/Data/image-1.png", "Clients/Deck.key/Index/Slide.iwa", "Clients/Notes.rtfd/TXT.rtf"] {
            let path = d.home.join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "bytes").unwrap();
        }
        std::fs::create_dir_all(d.home.join("Clients/Deck.key/QuickLook")).unwrap();
        std::fs::write(d.home.join("Clients/Deck.key/QuickLook/Preview.pdf"), "%PDF-1.7").unwrap();
        let shell = FakeShell { pdf: Some("Q3: revenue rose.".into()), ..FakeShell::default() };
        let deck = go(&d, "Clients/Deck.key", &shell).unwrap();
        assert!(deck.text.starts_with("Deck.key · KEY · "), "{}", deck.text);
        assert!(deck.text.ends_with("Q3: revenue rose."), "{}", deck.text);
        let notes = go(&d, "Clients/Notes.rtfd", &FakeShell::default()).unwrap();
        assert!(notes.text.starts_with("Notes.rtfd · RTFD · "), "{}", notes.text);
        for attached in [&deck, &notes] {
            for inside in ["files", "Data", "Index", "png", "TXT.rtf"] {
                assert!(!attached.text.contains(inside), "{inside} in {}", attached.text);
            }
        }
    }

    /// The re-check of the re-check: the package was told by the path's own name, so a link to a
    /// deck — a row the field shows as the deck it is (`files::hit` judges both names) — was
    /// attached as a folder, a summary of the deck's `Data/` and `Index/`. Through the link it is
    /// the deck, attached as the deck is.
    #[test]
    fn a_link_to_a_package_is_attached_as_the_package_and_never_as_its_insides() {
        let d = disk();
        for f in ["Clients/Deck.key/Data/image-1.png", "Clients/Deck.key/Index/Slide.iwa"] {
            let path = d.home.join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "bytes").unwrap();
        }
        std::os::unix::fs::symlink(d.home.join("Clients/Deck.key"), d.home.join("Clients/The deck")).unwrap();
        let shell = FakeShell::default();
        let direct = go(&d, "Clients/Deck.key", &shell).unwrap();
        let linked = go(&d, "Clients/The deck", &shell).unwrap();
        assert_eq!(linked.text, direct.text, "through the link it is the deck");
        for inside in ["files", "Data", "Index", "png", "iwa"] {
            assert!(!linked.text.contains(inside), "{inside} in {}", linked.text);
        }
    }
}
