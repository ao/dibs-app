//! Verbs about a file or a folder — `ActionKind::File`, the `→`/⌘K list on a `~`/`/` row.
//!
//! "what about the Actions for all of this": the design's ranked list (memory,
//! `dibs-file-navigation-design-2026-10-28`) — Ask about it, Quick Look, Paste as…, Copy the
//! file, Copy its contents, Terminal, an editor, a link in today's note, the Trash, Move/Copy to…,
//! Get info, a folder's summary, Open with…, Rename, Duplicate, New folder, Compress, the text in
//! an image or a PDF, SHA-256, Eject, Pin as a place — each one row of [`VERBS`], as `appverbs`
//! are for an application.
//!
//! ## What every verb can rely on, and what it must still check
//!
//! The noun is a [`FileNoun`] — `FileNoun::from_wire` has refused a relative path, a `..`, a
//! path that is not there and one into Dibs's own folders. What it allows on purpose is an
//! *ancestor* of those folders (`~/Library`), so a verb that acts on a folder's **contents**
//! checks [`guard::holds_dibs_data`] itself; one that reads a file's contents out checks
//! [`guard::holds_credentials`]; and one that reads bytes at all goes through [`read`], which refuses a
//! cloud placeholder until the user says yes.
//!
//! ## The two-step verbs
//!
//! Five verbs need a second screen — Paste as…, Move to…, Copy to…, Rename…, Open with… — and
//! the Trash needs its question. Each returns [`ActionResult::Reveal`] naming a `files:*` view
//! and does nothing else; the panel draws it and finishes through `files_op`, which checks the
//! path again. **The Trash cannot be reached without its question**: `files.trash` asks it itself,
//! with macOS's own alert in front of the panel (`FileDeps::confirmer`), which the page can neither
//! answer nor skip — there is no `files_op` that trashes.
//!
//! ## A placeholder
//!
//! A verb that would read a file whose bytes are in the cloud answers `Reveal
//! { view: "files.download:<verb>" }` instead of reading it: the panel asks "it is in OneDrive,
//! not on this Mac — download it?", and a yes runs the verb again with the path granted
//! (`Permission::Fs`) — the one grant these verbs consult, and only ever for that path.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;

use super::{Action, ActionContext, ActionError, FileNoun, Result};
use crate::contracts::{ActionKind, ActionResult, Permission, ToastVariant};
use crate::files::read::{self, Download, ReadError};
use crate::files::system::{FileShell, Runner};
use crate::files::{guard, ops, Files};
use crate::platform::Clipboard;

pub type AnnounceClip = Arc<dyn Fn(crate::capture::CaptureOutcome) + Send + Sync>;

/// What the verbs act through.
#[derive(Clone)]
pub struct FileDeps {
    pub files: Arc<Files>,
    pub store: Arc<crate::store::Store>,
    pub settings: Arc<crate::settings::Settings>,
    pub clipboard: Arc<dyn Clipboard>,
    pub focused_app: Arc<dyn crate::platform::FocusedApp>,
    pub app_data_dir: PathBuf,
    /// The application-shell notification after a direct new-clip insert. Injected so this action
    /// remains testable without a Tauri runtime.
    pub announce_clip: AnnounceClip,
    pub shell: Arc<dyn FileShell>,
    pub runner: Arc<dyn Runner>,
    /// Text recognition, for *Copy text from image*; `None` where there is none.
    pub recognizer: Option<Arc<dyn crate::recall::ocr::Recognizer>>,
    /// The vault, for *Link in today's note*.
    pub vault: Option<Arc<crate::vault::Vault>>,
    /// The Trash's question: an alert of macOS's own in front of the panel
    /// (`platform::macos::alert::MacAlertConfirmer`), which the page can neither answer nor skip.
    pub confirmer: Arc<dyn crate::shell::Confirmer>,
}

/// A confirmer that answers what it is told and remembers what it was asked — for tests.
pub struct Answer(pub bool);

impl crate::shell::Confirmer for Answer {
    fn confirm(&self, _title: &str, _message: &str, _ok: &str) -> bool {
        self.0
    }
}

/// What the Trash asks, for `path`: its name, every character of it shown, and — in a cloud, where
/// the file really is (through a link to one, or in iCloud's Desktop & Documents) — that the
/// provider deletes it online too, on every device it syncs to.
pub fn trash_question(path: &Path, home: &Path) -> (String, String) {
    let title = format!("Move “{}” to the Trash?", visible(&name(path)));
    let mut message = "You can put it back from the Trash.".to_owned();
    if let Some(cloud) = crate::files::cloud::cloud_of_entry(path, home) {
        message = format!("{} {message}", cloud.trash_warning());
    }
    (title, message)
}

/// A name with every character that would not show — a bidi override that turns `fdp.exe` into
/// `exe.pdf`, a zero-width space, a control character, a line break — written as a mark, as the
/// shell's command preview draws them (`shell::classify::is_hidden`, `visibleOneLine`).
fn visible(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '\n' | '\r' => " ↵ ".to_owned(),
            '\t' => "⇥".to_owned(),
            c if crate::shell::classify::is_hidden(c) => format!("⟦U+{:04X}⟧", c as u32),
            c => c.to_string(),
        })
        .collect()
}

/// One verb about a file.
pub struct FileVerb {
    spec: &'static Spec,
    deps: FileDeps,
}

/// Which nouns a verb is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum For {
    Anything,
    /// A regular file: what is read byte by byte.
    Files,
    /// A file or a document package — a document, which an app opens. Not an app, a disk image or
    /// an installer, which are packages that run (`files::is_document_package`).
    Documents,
    /// A folder, and not a package (`files::is_package`).
    Folders,
    /// A file with one of these extensions.
    Extensions(&'static [&'static str]),
    /// A volume in `/Volumes`.
    Volumes,
}

struct Spec {
    id: &'static str,
    title: &'static str,
    keywords: &'static [&'static str],
    icon: &'static str,
    applies: For,
    run: fn(&FileNoun, &FileDeps, &ActionContext) -> Result<ActionResult>,
}

const IMAGES: &[&str] = &["png", "jpg", "jpeg", "heic", "heif", "tif", "tiff", "gif", "bmp", "webp"];
const PDF: &[&str] = &["pdf"];
/// The most of an image read for text recognition.
const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
/// The most of a file *Copy contents* puts in a clip.
const MAX_CLIP_BYTES: usize = 4 * 1024 * 1024;

fn ext(path: &Path) -> Option<String> {
    path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase)
}

fn name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn failed(e: impl std::fmt::Display) -> ActionError {
    ActionError::Failed(e.to_string())
}

fn toast(message: impl Into<String>) -> Result<ActionResult> {
    Ok(ActionResult::Toast { message: message.into(), variant: ToastVariant::Info })
}

fn view(name: &str) -> Result<ActionResult> {
    Ok(ActionResult::Reveal { view: name.to_owned() })
}

/// Whether the user said yes to downloading `path` (the grant `files_op`'s `runDownloading`
/// gives one verb run, for one path).
fn download(ctx: &ActionContext, path: &Path) -> Download {
    if ctx.grants().allows(&Permission::Fs(path.to_string_lossy().into_owned())) {
        Download::Allow
    } else {
        Download::Refuse
    }
}

/// A read's failure as the verb's answer: a placeholder asks; anything else is an error.
fn or_ask(id: &str, e: ReadError) -> Result<ActionResult> {
    match e {
        ReadError::NotHere { .. } => Ok(ActionResult::Reveal { view: format!("files:download:{id}") }),
        other => Err(failed(other)),
    }
}

/// The folder a verb that wants one acts in: the folder itself, or a file's — and a package's,
/// which is a document, so nothing is made inside it.
fn folder_of(file: &FileNoun) -> PathBuf {
    if file.is_dir && !crate::files::is_package(&file.path) {
        file.path.clone()
    } else {
        file.path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/"))
    }
}

fn refuse_dibs_data(file: &FileNoun, deps: &FileDeps) -> Result<()> {
    if file.is_dir && guard::holds_dibs_data(&file.path, deps.files.own_folders()) {
        return Err(failed(guard::Refusal::DibsData));
    }
    Ok(())
}

/// The vault, and a folder holding it, are refused as Dibs's own folders are: never moved,
/// renamed or trashed (`guard::holds_vault`).
fn refuse_the_vault(file: &FileNoun, deps: &FileDeps) -> Result<()> {
    if file.is_dir && guard::entry_holds_vault(&file.path, deps.files.vault_root().as_deref()) {
        return Err(failed(guard::Refusal::HoldsVault));
    }
    Ok(())
}

fn refuse_secret(file: &FileNoun, deps: &FileDeps) -> Result<()> {
    if guard::holds_credentials(&file.path, deps.files.home()) {
        return Err(failed(guard::Refusal::Secret));
    }
    Ok(())
}

/// The terminal to open: the one the user came from, else iTerm2, Ghostty, Terminal.
fn terminal(deps: &FileDeps) -> crate::shell::terminal::ShellTerminal {
    let front = deps.files.frontmost();
    crate::shell::terminal::choose(front.as_deref(), |t| deps.shell.installed(t.bundle()))
}

static VERBS: &[Spec] = &[
    Spec {
        id: "files.ask",
        title: "Ask about this",
        keywords: &["ai", "ask", "question", "explain", "summarise", "summarize", "chat"],
        icon: "✦",
        applies: For::Anything,
        // ⌘↵'s attach, from the list: the panel attaches the file to Ask and sends nothing.
        run: |_, _, _| view("files:ask"),
    },
    Spec {
        id: "files.quickLook",
        title: "Quick Look",
        keywords: &["preview", "look", "space", "peek", "view"],
        icon: "👁",
        applies: For::Anything,
        run: |file, deps, ctx| {
            // Quick Look of a placeholder downloads it, so it is a read like any other — and of a
            // package with one in it, which Quick Look reads inside.
            if !file.is_dir {
                if let Err(e) = read::open(&file.path, deps.files.home(), download(ctx, &file.path)) {
                    return or_ask("files.quickLook", e);
                }
            } else if download(ctx, &file.path) == Download::Refuse
                && crate::files::commands::quick_look_reads_placeholders(&file.path, deps.files.own_folders(), deps.files.home())
            {
                return view("files:download:files.quickLook");
            }
            deps.shell.quick_look(&file.path).map_err(failed)?;
            Ok(ActionResult::None)
        },
    },
    Spec {
        id: "files.pasteAs",
        title: "Paste as…",
        keywords: &["paste", "path", "link", "markdown", "wiki", "quoted", "insert"],
        icon: "⌥",
        applies: For::Anything,
        run: |_, _, _| view("files:pasteAs"),
    },
    Spec {
        id: "files.copyFile",
        title: "Copy the file",
        keywords: &["copy", "file", "attach", "share", "clipboard"],
        icon: "⧉",
        applies: For::Anything,
        run: |file, deps, _| {
            let home = deps.files.home();
            let flavours = crate::files::paste_as::flavours(crate::files::paste_as::PasteForm::File, &file.path, home, None);
            let provenance = crate::self_write::WriteProvenance::default();
            let history = match crate::self_write::record_new_clip(
                &deps.store,
                deps.focused_app.as_ref(),
                &deps.settings,
                &deps.app_data_dir,
                &flavours,
                provenance.clone(),
            ) {
                Ok(history) => history,
                Err(message) => {
                    return Ok(ActionResult::Toast {
                        message: format!("Neither copied nor kept — {message}"),
                        variant: crate::contracts::ToastVariant::Error,
                    });
                }
            };
            let copied = crate::self_write::write(
                &deps.store,
                deps.clipboard.as_ref(),
                &flavours,
                provenance,
            );
            let history = history.verified_after_clipboard_write(&deps.store);
            let history_refusal = match history {
                crate::self_write::NewClipRecord::Kept(recorded) => {
                    (deps.announce_clip)(*recorded);
                    None
                }
                crate::self_write::NewClipRecord::NotKept(reason) => Some(reason),
            };
            let (message, variant) = match (history_refusal, copied) {
                (None, Ok(())) => (
                    "Copied and kept in your history.".into(),
                    crate::contracts::ToastVariant::Info,
                ),
                (Some(reason), Ok(())) => (
                    reason.copied_message().into(),
                    crate::contracts::ToastVariant::Info,
                ),
                (None, Err(error)) if crate::self_write::erase_started(&error) => (
                    format!("Neither copied nor kept — {error}"),
                    crate::contracts::ToastVariant::Error,
                ),
                (None, Err(error)) => (
                    format!("Kept in your history, but not copied — {error}"),
                    crate::contracts::ToastVariant::Error,
                ),
                (Some(reason), Err(error)) => (
                    format!(
                        "Neither copied nor kept — {}; the clipboard write failed: {error}",
                        reason.reason()
                    ),
                    crate::contracts::ToastVariant::Error,
                ),
            };
            Ok(ActionResult::Toast { message, variant })
        },
    },
    Spec {
        id: "files.copyContents",
        title: "Copy contents as a clip",
        keywords: &["contents", "text", "copy", "read", "cat"],
        icon: "📋",
        applies: For::Files,
        run: |file, deps, ctx| {
            refuse_secret(file, deps)?;
            match read::text(&file.path, deps.files.home(), MAX_CLIP_BYTES, download(ctx, &file.path)) {
                Ok(read) if read.truncated => Err(failed("That file is larger than a clip holds (4 MB).")),
                Ok(read) => Ok(ActionResult::NewClip { text: read.text }),
                Err(e) => or_ask("files.copyContents", e),
            }
        },
    },
    Spec {
        id: "files.terminal",
        title: "Open in Terminal",
        keywords: &["terminal", "shell", "iterm", "ghostty", "cd", "command line"],
        icon: "›_",
        applies: For::Anything,
        run: |file, deps, _| {
            let args = ops::terminal_argv(&folder_of(file), terminal(deps));
            deps.runner.run("/usr/bin/open", &args).map_err(failed)?;
            Ok(ActionResult::Close)
        },
    },
    Spec {
        id: "files.editor",
        title: "Open in editor",
        keywords: &["edit", "code", "vscode", "zed", "cursor", "sublime", "bbedit", "editor"],
        icon: "✎",
        applies: For::Anything,
        run: |file, deps, _| {
            let args = match crate::files::system::editor(deps.shell.as_ref()) {
                Some((bundle, _)) => ops::open_with_argv(&file.path, &ops::OpenWith::Bundle(bundle)),
                None if !file.is_dir => ops::open_with_argv(&file.path, &ops::OpenWith::TextEditor),
                None => return Err(failed("No code editor is installed to open a folder in.")),
            };
            deps.runner.run("/usr/bin/open", &args).map_err(failed)?;
            Ok(ActionResult::Close)
        },
    },
    Spec {
        id: "files.openWith",
        title: "Open with…",
        keywords: &["open", "with", "app", "application"],
        icon: "↗",
        applies: For::Documents,
        run: |_, _, _| view("files:openWith"),
    },
    Spec {
        id: "files.obsidianLink",
        title: "Link in today's note",
        keywords: &["obsidian", "daily", "today", "journal", "link", "note", "vault"],
        icon: "🪶",
        applies: For::Anything,
        run: |file, deps, _| {
            let vault = deps.vault.as_ref().filter(|v| v.is_available()).ok_or_else(|| failed("No Obsidian vault is connected to Dibs."))?;
            let root = deps.files.vault_root();
            let link = if root.as_deref().is_some_and(|r| file.path.starts_with(r)) {
                crate::files::paste_as::wiki_link(&file.path, root.as_deref())
            } else {
                crate::files::paste_as::text(crate::files::paste_as::PasteForm::Markdown, &file.path, deps.files.home(), None)
            };
            let scope = vault.scope().map_err(failed)?;
            let wrote = vault.append(&scope, crate::vault::AppendTarget::Today, &format!("- {link}")).map_err(failed)?;
            toast(format!("Linked in {}.", wrote.title))
        },
    },
    Spec {
        id: "files.trash",
        title: "Move to Trash",
        keywords: &["delete", "remove", "trash", "bin", "rm"],
        icon: "🗑",
        applies: For::Anything,
        // Asked first, by macOS's own alert in front of the panel — so the page can neither
        // fake the yes nor skip the question — and in a cloud, saying it deletes it online.
        // Then the Trash (`NSFileManager trashItemAtURL:`), never a delete.
        run: |file, deps, _| {
            refuse_dibs_data(file, deps)?;
            refuse_the_vault(file, deps)?;
            let (title, message) = trash_question(&file.path, deps.files.home());
            if !deps.confirmer.confirm(&title, &message, "Move to Trash") {
                return toast(format!("{} was left where it is.", name(&file.path)));
            }
            deps.files.bundles().trash(&file.path).map_err(failed)?;
            // Not ⌘Z: Finder's Undo does not undo what another app put in the Trash. Put Back does.
            toast(format!("{} is in the Trash. To get it back, open the Trash in Finder and choose Put Back.", name(&file.path)))
        },
    },
    Spec {
        id: "files.moveTo",
        title: "Move to…",
        keywords: &["move", "mv", "file into", "organise", "organize"],
        icon: "➜",
        applies: For::Anything,
        run: |file, deps, _| {
            refuse_dibs_data(file, deps)?;
            refuse_the_vault(file, deps)?;
            // A note moved out of the vault breaks its links, as a renamed one does.
            // Wherever it would go — out of the vault or within it — Obsidian moves it and relinks.
            if guard::entry_in_vault(&file.path, deps.files.vault_root().as_deref()) {
                return Err(failed(guard::Refusal::NoteMove));
            }
            view("files:moveTo")
        },
    },
    Spec {
        id: "files.copyTo",
        title: "Copy to…",
        keywords: &["copy", "cp", "duplicate to", "backup"],
        icon: "⇉",
        applies: For::Anything,
        run: |file, deps, _| {
            refuse_dibs_data(file, deps)?;
            view("files:copyTo")
        },
    },
    Spec {
        id: "files.info",
        title: "Get info",
        keywords: &["info", "size", "how big", "modified", "details", "properties"],
        icon: "ℹ️",
        applies: For::Anything,
        run: |file, deps, _| toast(ops::info(&file.path, deps.files.own_folders(), &deps.files.fence()).map_err(failed)?),
    },
    Spec {
        id: "files.summary",
        title: "Summarise folder",
        keywords: &["summary", "summarise", "summarize", "what is in", "contents", "overview", "count"],
        icon: "∑",
        applies: For::Folders,
        run: |file, deps, _| {
            Ok(ActionResult::NewClip { text: ops::summary(&file.path, deps.files.own_folders(), &deps.files.fence()) })
        },
    },
    Spec {
        id: "files.rename",
        title: "Rename…",
        keywords: &["rename", "name", "retitle", "mv"],
        icon: "✏️",
        applies: For::Anything,
        run: |file, deps, _| {
            // Renaming `~/Library/Application Support` would move Dibs's history out from under it.
            refuse_dibs_data(file, deps)?;
            refuse_the_vault(file, deps)?;
            if guard::entry_in_vault(&file.path, deps.files.vault_root().as_deref()) {
                return Err(failed(guard::Refusal::InVault));
            }
            view("files:rename")
        },
    },
    Spec {
        id: "files.duplicate",
        title: "Duplicate",
        keywords: &["duplicate", "copy", "clone"],
        icon: "⧉",
        applies: For::Anything,
        run: |file, deps, ctx| {
            refuse_dibs_data(file, deps)?;
            // A copy reads every byte: a placeholder, or a folder holding one, is asked about first.
            if download(ctx, &file.path) == Download::Refuse && ops::reads_placeholders(&file.path, deps.files.own_folders(), deps.files.home()) {
                return view("files:download:files.duplicate");
            }
            let made = ops::duplicate(&file.path).map_err(failed)?;
            toast(format!("Made {}.", name(&made)))
        },
    },
    Spec {
        id: "files.newFolder",
        title: "New folder",
        keywords: &["new folder", "mkdir", "create folder", "directory"],
        icon: "📁",
        applies: For::Anything,
        run: |file, _, _| {
            let made = ops::new_folder(&folder_of(file)).map_err(failed)?;
            toast(format!("Made {}.", name(&made)))
        },
    },
    Spec {
        id: "files.zip",
        title: "Compress",
        keywords: &["zip", "compress", "archive"],
        icon: "🗜",
        applies: For::Anything,
        run: |file, deps, ctx| {
            refuse_dibs_data(file, deps)?;
            if download(ctx, &file.path) == Download::Refuse && ops::reads_placeholders(&file.path, deps.files.own_folders(), deps.files.home()) {
                return view("files:download:files.zip");
            }
            let made = ops::zip(&file.path, deps.runner.as_ref()).map_err(failed)?;
            toast(format!("Made {}.", name(&made)))
        },
    },
    Spec {
        id: "files.ocr",
        title: "Copy text from image",
        keywords: &["ocr", "text", "recognise", "recognize", "scan", "image text"],
        icon: "🔍",
        applies: For::Extensions(IMAGES),
        run: |file, deps, ctx| {
            let recognizer = deps.recognizer.as_ref().ok_or_else(|| failed("Text recognition is not available here."))?;
            let bytes = match read::bytes(&file.path, deps.files.home(), MAX_IMAGE_BYTES, download(ctx, &file.path)) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => return Err(failed("That image is too large to read.")),
                Err(e) => return or_ask("files.ocr", e),
            };
            match recognizer.recognize(&bytes).map_err(failed)? {
                Some(text) if !text.trim().is_empty() => Ok(ActionResult::NewClip { text }),
                _ => toast("No text in that image."),
            }
        },
    },
    Spec {
        id: "files.pdfText",
        title: "Copy text from PDF",
        keywords: &["pdf", "text", "extract", "copy text"],
        icon: "📄",
        applies: For::Extensions(PDF),
        run: |file, deps, ctx| {
            refuse_secret(file, deps)?;
            if let Err(e) = read::open(&file.path, deps.files.home(), download(ctx, &file.path)) {
                return or_ask("files.pdfText", e);
            }
            match deps.shell.pdf_text(&file.path, MAX_CLIP_BYTES) {
                Some(text) if !text.trim().is_empty() => Ok(ActionResult::NewClip { text }),
                _ => toast("No text in that PDF — it may be a scan; Quick Look it, or try Image text on a page."),
            }
        },
    },
    Spec {
        id: "files.sha256",
        title: "Copy SHA-256",
        keywords: &["sha", "sha256", "hash", "checksum", "digest", "verify"],
        icon: "#",
        applies: For::Files,
        run: |file, deps, ctx| match read::sha256(&file.path, deps.files.home(), download(ctx, &file.path)) {
            Ok(hex) => Ok(ActionResult::NewClip { text: hex }),
            Err(e) => or_ask("files.sha256", e),
        },
    },
    Spec {
        id: "files.eject",
        title: "Eject",
        keywords: &["eject", "unmount", "disk", "volume", "usb"],
        icon: "⏏",
        applies: For::Volumes,
        run: |file, deps, _| {
            ops::eject(&file.path, deps.files.volumes(), deps.runner.as_ref()).map_err(failed)?;
            toast(format!("Ejected {}.", name(&file.path)))
        },
    },
    Spec {
        id: "files.pin",
        title: "Pin as a place",
        keywords: &["pin", "place", "favourite", "favorite", "bookmark", "remember"],
        icon: "📌",
        applies: For::Folders,
        run: |file, deps, _| {
            let pinned = deps.files.toggle_pin(&file.path).map_err(failed)?;
            if pinned {
                toast(format!("{} is a place now: type ~ to find it.", name(&file.path)))
            } else {
                toast(format!("{} is no longer pinned.", name(&file.path)))
            }
        },
    },
    Spec {
        id: "files.reveal",
        title: "Reveal in Finder",
        keywords: &["finder", "show", "reveal", "locate", "where"],
        icon: "📁",
        applies: For::Anything,
        run: |file, deps, _| {
            deps.files.bundles().reveal(&file.path).map_err(failed)?;
            Ok(ActionResult::Close)
        },
    },
    Spec {
        id: "files.copyPath",
        title: "Copy path",
        keywords: &["path", "location", "copy path", "directory"],
        icon: "⌘",
        applies: For::Anything,
        run: |file, _, _| Ok(ActionResult::NewClip { text: file.path.to_string_lossy().into_owned() }),
    },
];

impl FileVerb {
    /// Whether this verb is for `file` — no I/O, so the palette can ask it of every verb. The
    /// registry consults it through `Action::applies_to_file`; `run` refuses a noun it is not
    /// for whatever the panel offered.
    pub fn applies_to(&self, file: &FileNoun) -> bool {
        Self::applies_by_id(self.spec.id, file, self.deps.files.volumes())
    }

    /// [`Self::applies_to`] by id, for a caller holding only the id: the panel's verdict.
    pub fn applies_by_id(id: &str, file: &FileNoun, volumes: &Path) -> bool {
        let Some(spec) = VERBS.iter().find(|s| s.id == id) else { return false };
        let package = file.is_dir && crate::files::is_package(&file.path);
        match spec.applies {
            For::Anything => true,
            For::Files => !file.is_dir,
            For::Documents => !file.is_dir || (package && crate::files::is_document_package(&file.path)),
            For::Folders => file.is_dir && !package,
            For::Extensions(list) => !file.is_dir && ext(&file.path).is_some_and(|e| list.contains(&e.as_str())),
            For::Volumes => file.is_dir && file.path.parent() == Some(volumes),
        }
    }
}

#[async_trait]
impl Action for FileVerb {
    fn id(&self) -> &str {
        self.spec.id
    }

    fn title(&self) -> &str {
        self.spec.title
    }

    fn keywords(&self) -> Vec<&str> {
        self.spec.keywords.to_vec()
    }

    fn icon(&self) -> Option<&str> {
        Some(self.spec.icon)
    }

    fn kind(&self) -> ActionKind {
        ActionKind::File
    }

    fn applies_to_file(&self, file: &FileNoun) -> bool {
        self.applies_to(file)
    }

    async fn run(&self, ctx: &ActionContext) -> Result<ActionResult> {
        let file = ctx.file().ok_or(ActionError::MissingNoun { id: self.spec.id.to_owned(), needs: "a selected file" })?.clone();
        if !self.applies_to(&file) {
            return Err(ActionError::Input(format!("{} does not apply to that.", self.spec.title)));
        }
        let deps = self.deps.clone();
        let spec = self.spec;
        let ctx = ctx.clone();
        // Every verb here touches the disk or a process, and some wait on one (a zip, Obsidian
        // making today's note): off the async runtime's threads.
        tokio::task::spawn_blocking(move || (spec.run)(&file, &deps, &ctx))
            .await
            .map_err(|e| ActionError::Failed(e.to_string()))?
    }
}

/// Every file verb's id, for the tables that account for the palette.
pub fn ids() -> impl Iterator<Item = &'static str> {
    VERBS.iter().map(|s| s.id)
}

/// Every file verb, sharing one set of handles.
pub fn all(deps: FileDeps) -> Vec<Arc<dyn Action>> {
    VERBS.iter().map(|spec| Arc::new(FileVerb { spec, deps: deps.clone() }) as Arc<dyn Action>).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::system::{FakeRunner, FakeShell};
    use crate::platform::fake::{FakeBundles, FakeClipboard};

    struct World {
        _root: tempfile::TempDir,
        home: PathBuf,
        own: PathBuf,
        runner: Arc<FakeRunner>,
        shell: Arc<FakeShell>,
        clipboard: Arc<FakeClipboard>,
        store: Arc<crate::store::Store>,
        settings: Arc<crate::settings::Settings>,
        verbs: Vec<Arc<dyn Action>>,
    }

    fn world() -> World {
        world_with_vault(None)
    }

    fn world_with_vault(vault: Option<&str>) -> World {
        let root = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(root.path()).unwrap();
        let home = base.join("me");
        let own = home.join("Library/Application Support/com.ataiva.dibs");
        for d in [&own, &home.join("Clients"), &home.join(".ssh"), &base.join("Volumes/Backup")] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(own.join("dibs.db"), "history").unwrap();
        std::fs::write(home.join("Clients/brief.txt"), "Ship in March.").unwrap();
        std::fs::write(home.join("Clients/Q3.pdf"), "%PDF").unwrap();
        std::fs::write(home.join(".ssh/id_ed25519"), "-----BEGIN OPENSSH PRIVATE KEY-----").unwrap();
        let vault = vault.map(|v| home.join(v));
        if let Some(v) = &vault {
            std::fs::create_dir_all(v).unwrap();
        }
        let files = Arc::new(
            Files::new(Arc::new(FakeBundles::new()), home.clone())
                .with_volumes(base.join("Volumes"), false)
                .with_vault(Box::new(move || vault.clone()))
                .with_own_folders(vec![own.clone()])
                .with_data_dir(base.clone()),
        );
        let runner = Arc::new(FakeRunner::default());
        let shell = Arc::new(FakeShell { pdf: Some("Revenue rose.".into()), bundles: vec!["dev.zed.Zed".into()], ..FakeShell::default() });
        let clipboard = Arc::new(FakeClipboard::new());
        let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
        let settings = Arc::new(crate::settings::Settings::load(root.path()));
        let verbs = all(FileDeps {
            files,
            store: store.clone(),
            settings: settings.clone(),
            clipboard: clipboard.clone(),
            focused_app: Arc::new(crate::platform::fake::FakeFocusedApp::new()),
            app_data_dir: base.clone(),
            announce_clip: Arc::new(|_| {}),
            shell: shell.clone(),
            runner: runner.clone(),
            recognizer: None,
            vault: None,
            confirmer: Arc::new(Answer(true)),
        });
        World { _root: root, home, own, runner, shell, clipboard, store, settings, verbs }
    }

    impl World {
        fn noun(&self, rel: &str) -> FileNoun {
            FileNoun::from_wire(self.home.join(rel).to_str().unwrap(), std::slice::from_ref(&self.own)).unwrap()
        }

        fn run(&self, id: &str, rel: &str) -> Result<ActionResult> {
            let verb = self.verbs.iter().find(|v| v.id() == id).unwrap_or_else(|| panic!("no verb {id}"));
            let ctx = ActionContext::for_file(self.noun(rel));
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(super::super::run_checked(verb.as_ref(), &ctx))
        }

        fn applies(&self, id: &str, noun: &FileNoun) -> bool {
            self.verbs.iter().any(|v| v.id() == id && FileVerb::applies_by_id(id, noun, &self.volumes()))
        }

        fn volumes(&self) -> PathBuf {
            self.home.parent().unwrap().join("Volumes")
        }

        fn run_on(&self, id: &str, noun: FileNoun) -> Result<ActionResult> {
            let verb = self.verbs.iter().find(|v| v.id() == id).unwrap_or_else(|| panic!("no verb {id}"));
            let ctx = ActionContext::for_file(noun);
            tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(super::super::run_checked(verb.as_ref(), &ctx))
        }

        fn offered(&self, rel: &str) -> Vec<&'static str> {
            let noun = self.noun(rel);
            ids().filter(|id| FileVerb::applies_by_id(id, &noun, &self.volumes())).collect()
        }
    }

    #[test]
    fn every_verb_is_a_file_verb_with_a_unique_id_and_words_to_find_it_by() {
        let ids: Vec<&str> = ids().collect();
        let unique: std::collections::BTreeSet<&str> = ids.iter().copied().collect();
        assert_eq!(unique.len(), ids.len());
        assert!(ids.len() >= 24, "{}", ids.len());
        assert!(ids.iter().all(|id| id.starts_with("files.")));
        assert!(VERBS.iter().all(|s| !s.keywords.is_empty()));
    }

    #[test]
    fn a_folder_a_file_a_pdf_and_a_volume_are_offered_their_own_verbs() {
        let w = world();
        let folder = w.offered("Clients");
        assert!(folder.contains(&"files.summary") && folder.contains(&"files.pin") && !folder.contains(&"files.sha256"));
        let pdf = w.offered("Clients/Q3.pdf");
        assert!(pdf.contains(&"files.pdfText") && pdf.contains(&"files.sha256") && !pdf.contains(&"files.summary"));
        assert!(!pdf.contains(&"files.ocr") && !pdf.contains(&"files.eject"));
        let volume = FileNoun::from_wire(w.volumes().join("Backup").to_str().unwrap(), &[]).unwrap();
        assert!(w.applies("files.eject", &volume));
        // Refused at run, whatever offered it: a file is not a volume.
        assert!(matches!(w.run("files.eject", "Clients/brief.txt"), Err(ActionError::Input(_))));
    }

    #[test]
    fn the_two_step_verbs_only_name_their_view_and_touch_nothing() {
        let w = world();
        for (id, view) in [
            ("files.pasteAs", "files:pasteAs"),
            ("files.moveTo", "files:moveTo"),
            ("files.copyTo", "files:copyTo"),
            ("files.rename", "files:rename"),
            ("files.openWith", "files:openWith"),
            ("files.ask", "files:ask"),
        ] {
            let rel = if id == "files.openWith" { "Clients/Q3.pdf" } else { "Clients/brief.txt" };
            assert_eq!(w.run(id, rel).unwrap(), ActionResult::Reveal { view: view.into() }, "{id}");
        }
        assert!(w.home.join("Clients/brief.txt").exists());
        assert!(w.runner.ran().is_empty());
    }

    #[test]
    fn the_trash_asks_first_says_a_cloud_deletes_online_and_only_ever_trashes() {
        let w = world();
        let (_, local) = trash_question(&w.home.join("Clients/Q3.pdf"), &w.home);
        assert_eq!(local, "You can put it back from the Trash.");
        let (title, cloud) = trash_question(&w.home.join("Library/CloudStorage/OneDrive-contoso.com/Q3.pdf"), &w.home);
        assert_eq!(title, "Move “Q3.pdf” to the Trash?");
        assert!(cloud.contains("deletes it from OneDrive online too"), "{cloud}");

        // A no leaves it; a yes puts it in the Trash — the Trash, through `Bundles`, never a delete.
        let bundles = Arc::new(FakeBundles::new());
        for (yes, trashed) in [(false, 0), (true, 1)] {
            let files = Arc::new(Files::new(bundles.clone(), w.home.clone()).with_own_folders(vec![w.own.clone()]));
            let verbs = all(FileDeps {
                files,
                store: Arc::new(crate::store::Store::open_in_memory().unwrap()),
                settings: Arc::new(crate::settings::Settings::load(w._root.path())),
                clipboard: w.clipboard.clone(),
                focused_app: Arc::new(crate::platform::fake::FakeFocusedApp::new()),
                app_data_dir: w._root.path().to_path_buf(),
                announce_clip: Arc::new(|_| {}),
                shell: w.shell.clone(),
                runner: w.runner.clone(),
                recognizer: None,
                vault: None,
                confirmer: Arc::new(Answer(yes)),
            });
            let verb = verbs.iter().find(|v| v.id() == "files.trash").unwrap();
            let ctx = ActionContext::for_file(w.noun("Clients/Q3.pdf"));
            let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
            assert!(matches!(rt.block_on(super::super::run_checked(verb.as_ref(), &ctx)), Ok(ActionResult::Toast { .. })));
            assert_eq!(bundles.trashed().len(), trashed, "yes = {yes}");
        }
        assert_eq!(bundles.trashed(), [w.home.join("Clients/Q3.pdf")], "the Trash was given that file and no other");
    }

    #[test]
    fn a_folder_above_dibs_data_is_never_zipped_moved_trashed_or_duplicated() {
        let w = world();
        for id in ["files.zip", "files.moveTo", "files.copyTo", "files.trash", "files.duplicate", "files.rename"] {
            let err = w.run(id, "Library").unwrap_err();
            assert_eq!(err, ActionError::Failed(guard::Refusal::DibsData.to_string()), "{id}");
        }
        assert!(w.runner.ran().is_empty());
    }

    #[test]
    fn a_key_is_never_copied_out_and_a_text_file_is() {
        let w = world();
        assert_eq!(w.run("files.copyContents", ".ssh/id_ed25519").unwrap_err(), ActionError::Failed(guard::Refusal::Secret.to_string()));
        assert_eq!(w.run("files.copyContents", "Clients/brief.txt").unwrap(), ActionResult::NewClip { text: "Ship in March.".into() });
        assert_eq!(w.run("files.pdfText", "Clients/Q3.pdf").unwrap(), ActionResult::NewClip { text: "Revenue rose.".into() });
    }

    #[test]
    fn terminal_and_editor_run_open_with_the_path_as_an_argument() {
        let w = world();
        assert_eq!(w.run("files.terminal", "Clients/brief.txt").unwrap(), ActionResult::Close);
        assert_eq!(w.run("files.editor", "Clients").unwrap(), ActionResult::Close);
        let ran = w.runner.ran();
        assert_eq!(ran[0].0, "/usr/bin/open");
        assert_eq!(ran[0].1.last().unwrap(), w.home.join("Clients").as_os_str(), "a file's folder");
        assert_eq!(ran[1].1[..2], [std::ffi::OsString::from("-b"), std::ffi::OsString::from("dev.zed.Zed")]);
    }

    #[test]
    fn copy_the_file_puts_its_url_first_and_its_path_as_text() {
        let _writes = crate::self_write::serialise_tests();
        use crate::platform::FlavorRead;
        let w = world();
        let ActionResult::Toast { message, variant } = w.run("files.copyFile", "Clients/Q3.pdf").unwrap() else {
            panic!("copy did not return a visible outcome")
        };
        assert_eq!(message, "Copied and kept in your history.");
        assert_eq!(variant, crate::contracts::ToastVariant::Info);
        assert_eq!(
            w.clipboard.types(),
            ["public.file-url", "public.utf8-plain-text", crate::self_write::OWN_WRITE_UTI]
        );
        let FlavorRead::Bytes(text) = w.clipboard.read_at_most("public.utf8-plain-text", u64::MAX) else { panic!() };
        assert_eq!(text, w.home.join("Clients/Q3.pdf").to_string_lossy().as_bytes());
    }

    #[test]
    fn a_history_rule_never_turns_copy_the_file_into_a_no_op() {
        let _writes = crate::self_write::serialise_tests();
        use crate::platform::FlavorRead;
        let w = world();
        w.settings
            .set(crate::capture::filter::KEY_IGNORED_APPS_INVERTED, serde_json::json!(true))
            .unwrap();

        let ActionResult::Toast { message, .. } = w.run("files.copyFile", "Clients/Q3.pdf").unwrap() else {
            panic!("copy did not return a visible outcome")
        };

        assert_eq!(message, crate::self_write::HistoryRefusal::Rule.copied_message());
        assert_eq!(crate::store::clips::count(&w.store).unwrap(), 0);
        let FlavorRead::Bytes(text) = w.clipboard.read_at_most("public.utf8-plain-text", u64::MAX) else { panic!() };
        assert_eq!(text, w.home.join("Clients/Q3.pdf").to_string_lossy().as_bytes());
    }

    /// R17G-5: a source-free file copy inserts before it waits for an active capture. Erase
    /// everything can remove that row during the wait, so success is allowed to say "kept" only
    /// after the clipboard write has finished and the row has been found again.
    #[test]
    fn a_file_copy_erased_while_waiting_for_capture_reports_copied_but_not_kept() {
        use crate::platform::Clipboard as _;
        let _guard = crate::self_write::serialise_tests();
        let w = world();

        let result = std::thread::scope(|scope| {
            let (capture_ready, ready) = std::sync::mpsc::channel();
            let (release_capture, release) = std::sync::mpsc::channel();
            let capture = scope.spawn(move || {
                let held = crate::self_write::begin_capture();
                capture_ready.send(()).unwrap();
                release.recv().unwrap();
                drop(held);
            });
            ready.recv().unwrap();
            let copy = scope.spawn(|| w.run("files.copyFile", "Clients/brief.txt"));
            let mut inserted = false;
            // A deadline, not a count of yields: under the whole suite's load (the container release gate,
            // 2026-12-07) a count ran out in milliseconds, before the thread or task it waits for was scheduled.
            let give_up_at = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while std::time::Instant::now() < give_up_at {
                if crate::store::clips::count(&w.store).unwrap() == 1 {
                    inserted = true;
                    break;
                }
                std::thread::yield_now();
            }
            assert!(inserted, "the direct row was not inserted before the clipboard wait");
            crate::store::trash::forget_everything(&w.store).unwrap();
            release_capture.send(()).unwrap();
            let result = copy.join().unwrap().unwrap();
            capture.join().unwrap();
            result
        });

        let ActionResult::Toast { message, variant } = result else {
            panic!("copy did not return a toast: {result:?}")
        };
        assert_eq!(
            message,
            "Copied, but not kept in your history — the row was erased before the clipboard write finished."
        );
        assert_eq!(variant, crate::contracts::ToastVariant::Info);
        assert_eq!(crate::store::clips::count(&w.store).unwrap(), 0);
        assert!(
            w.clipboard.types().iter().any(|uti| uti == crate::capture::classify::UTI_FILE_URL),
            "the file was not copied"
        );
    }

    #[test]
    fn copy_file_says_the_row_is_kept_but_not_copied_when_the_following_write_fails() {
        let _writes = crate::self_write::serialise_tests();
        let w = world();
        w.clipboard.fail_next_write();

        let ActionResult::Toast { message, variant } = w.run("files.copyFile", "Clients/Q3.pdf").unwrap() else {
            panic!("copy failure did not return a visible outcome")
        };

        assert!(message.starts_with("Kept in your history, but not copied —"), "{message}");
        assert_eq!(variant, crate::contracts::ToastVariant::Error);
        assert_eq!(crate::store::clips::count(&w.store).unwrap(), 1);
    }

    #[test]
    fn quick_look_and_sha256_and_pin_do_what_they_say() {
        let w = world();
        assert_eq!(w.run("files.quickLook", "Clients/Q3.pdf").unwrap(), ActionResult::None);
        assert_eq!(w.shell.looked.lock().unwrap().as_slice(), [w.home.join("Clients/Q3.pdf")]);
        let ActionResult::NewClip { text } = w.run("files.sha256", "Clients/brief.txt").unwrap() else { panic!() };
        assert_eq!(text.len(), 64);
        let ActionResult::Toast { message, .. } = w.run("files.pin", "Clients").unwrap() else { panic!() };
        assert!(message.contains("is a place now"), "{message}");
        // The same verb again unpins it.
        let ActionResult::Toast { message, .. } = w.run("files.pin", "Clients").unwrap() else { panic!() };
        assert!(message.contains("no longer pinned"), "{message}");
    }

    /// The hunt's 1: `~/Dropbox`, a link into `~/Library/CloudStorage`, was not a cloud by its
    /// name, so the Trash said only that it could be put back — when it deletes the file online.
    #[test]
    fn a_file_reached_through_a_link_into_a_cloud_is_trashed_with_the_clouds_warning() {
        let w = world();
        std::fs::create_dir_all(w.home.join("Library/CloudStorage/Dropbox/Customers")).unwrap();
        std::fs::write(w.home.join("Library/CloudStorage/Dropbox/Customers/Q3.pdf"), "%PDF").unwrap();
        std::os::unix::fs::symlink(w.home.join("Library/CloudStorage/Dropbox"), w.home.join("Dropbox")).unwrap();
        let (_, message) = trash_question(&w.home.join("Dropbox/Customers/Q3.pdf"), &w.home);
        assert!(message.contains("deletes it from Dropbox online"), "{message}");
        // The link itself is all the Trash takes when the link is what is trashed.
        let (_, link) = trash_question(&w.home.join("Dropbox"), &w.home);
        assert_eq!(link, "You can put it back from the Trash.");
    }

    /// The hunt's 17: with iCloud's Desktop & Documents on, a file in Documents is iCloud Drive's,
    /// and trashing it deletes it online — said nowhere.
    #[test]
    fn a_file_in_documents_kept_in_icloud_is_trashed_with_icloud_drives_warning() {
        // One home, before and after, as one Mac whose user turns Desktop & Documents on while
        // Dibs runs. The re-check had kept "not in iCloud" for the launch and made this two
        // homes, so the second question said only "put it back" — and the Trash deleted the file
        // from iCloud Drive online. A "no" is never kept; a "yes" is (`cloud::kept_in_icloud`).
        let w = world();
        std::fs::create_dir_all(w.home.join("Documents")).unwrap();
        std::fs::write(w.home.join("Documents/Plan.pages"), "x").unwrap();
        let (_, before) = trash_question(&w.home.join("Documents/Plan.pages"), &w.home);
        assert_eq!(before, "You can put it back from the Trash.", "Documents not in iCloud is this Mac's");
        keep_documents_in_icloud(&w.home);
        let (_, after) = trash_question(&w.home.join("Documents/Plan.pages"), &w.home);
        assert!(after.contains("deletes it from iCloud Drive online"), "{after}");
    }

    /// iCloud Drive keeping Desktop & Documents, as it does: by linking each into itself.
    fn keep_documents_in_icloud(home: &Path) {
        let drive = home.join("Library/Mobile Documents/com~apple~CloudDocs");
        std::fs::create_dir_all(&drive).unwrap();
        std::os::unix::fs::symlink(home.join("Documents"), drive.join("Documents")).unwrap();
    }

    /// The re-check of the hunt's 17: whether iCloud keeps Documents was read inside iCloud Drive
    /// on every Trash question, Get info and move under it. Once it does, that is kept for the
    /// launch; and it is never asked for a path outside Desktop and Documents.
    #[test]
    fn whether_icloud_keeps_documents_is_asked_once_and_only_for_a_path_in_it() {
        let w = world();
        std::fs::create_dir_all(w.home.join("Documents")).unwrap();
        std::fs::write(w.home.join("Documents/Plan.pages"), "x").unwrap();
        keep_documents_in_icloud(&w.home);
        let drive = w.home.join("Library/Mobile Documents");
        let asks_drive = |ask: &dyn Fn()| {
            crate::files::disk::watch();
            ask();
            crate::files::disk::watched().iter().filter(|p| p.starts_with(&drive)).count()
        };
        assert_eq!(asks_drive(&|| drop(trash_question(&w.home.join("Clients/Q3.pdf"), &w.home))), 0, "a path outside Documents");
        let plan = w.home.join("Documents/Plan.pages");
        assert!(asks_drive(&|| assert!(trash_question(&plan, &w.home).1.contains("iCloud Drive"))) > 0, "asked the first time");
        assert_eq!(asks_drive(&|| assert!(trash_question(&plan, &w.home).1.contains("iCloud Drive"))), 0, "asked again");
        let fence = crate::files::fence::Fence::new(&w.home, Path::new(crate::files::fence::VOLUMES));
        assert_eq!(asks_drive(&|| drop(ops::info(&plan, &[], &fence))), 0, "asked again for Get info");
    }

    /// The hunt's 3, for disks: Get info on a folder holding `/Volumes` walked every disk.
    #[test]
    fn get_info_from_above_steps_around_every_disk_and_says_so() {
        let w = world();
        std::fs::write(w.volumes().join("Backup/big.iso"), vec![0u8; 4096]).unwrap();
        let base = w.home.parent().unwrap();
        let noun = FileNoun::from_wire(base.to_str().unwrap(), std::slice::from_ref(&w.own)).unwrap();
        let ActionResult::Toast { message, .. } = w.run_on("files.info", noun).unwrap() else { panic!() };
        assert!(message.contains("skipped 1 folder"), "{message}");
    }

    /// The hunt's 5: the vault root and a folder holding it are refused the Trash, Move and
    /// Rename as Dibs's own folders are; a note may still go to the Trash, asked first.
    #[test]
    fn the_vault_and_a_folder_holding_it_are_never_trashed_moved_or_renamed_and_a_note_can_be_trashed() {
        let w = world_with_vault(Some("src/vault"));
        std::fs::write(w.home.join("src/vault/Plan.md"), "# Plan").unwrap();
        for id in ["files.trash", "files.moveTo", "files.rename"] {
            for rel in ["src", "src/vault"] {
                assert!(w.run(id, rel).is_err(), "{id} on {rel}");
            }
        }
        assert!(w.run("files.moveTo", "src/vault/Plan.md").is_err(), "a note moved out breaks its links");
        assert!(matches!(w.run("files.trash", "src/vault/Plan.md"), Ok(ActionResult::Toast { .. })));
    }

    /// The re-check of the hunt's 5: a link to the vault was judged as the vault, and could not be
    /// put in the Trash or moved — though that takes only the link. Judged as the link itself.
    #[test]
    fn a_link_to_the_vault_can_be_trashed_and_moved_and_a_note_is_moved_in_obsidian() {
        let w = world_with_vault(Some("src/vault"));
        std::fs::write(w.home.join("src/vault/Plan.md"), "# Plan").unwrap();
        std::os::unix::fs::symlink(w.home.join("src/vault"), w.home.join("vault-link")).unwrap();
        assert_eq!(w.run("files.moveTo", "vault-link"), Ok(ActionResult::Reveal { view: "files:moveTo".into() }));
        assert!(matches!(w.run("files.trash", "vault-link"), Ok(ActionResult::Toast { .. })));
        assert_eq!(w.run("files.moveTo", "src/vault/Plan.md"), Err(failed(guard::Refusal::NoteMove)));
    }

    /// The hunt's 8 and its nits: a package is a document, not a folder — no Summarise and no
    /// Pin, Open with… offered, and a new folder made beside it rather than inside it.
    #[test]
    fn a_package_is_offered_a_documents_verbs_and_nothing_is_made_inside_it() {
        let w = world();
        std::fs::create_dir_all(w.home.join("Clients/Deck.key/Data")).unwrap();
        let deck = w.offered("Clients/Deck.key");
        assert!(!deck.contains(&"files.summary") && !deck.contains(&"files.pin"), "{deck:?}");
        assert!(deck.contains(&"files.openWith"), "{deck:?}");
        w.run("files.newFolder", "Clients/Deck.key").unwrap();
        assert!(w.home.join("Clients/untitled folder").is_dir());
        assert!(!w.home.join("Clients/Deck.key/untitled folder").exists());
    }

    /// The re-check of the hunt's 8: *Open with…* became a document's verb, and an app, a disk
    /// image or an installer bundle is a package too — so it was offered on every `.app`, where
    /// `files_op`'s Open with refuses whatever app is chosen ("That would run something"). A verb
    /// that can only refuse is not offered (AGENTS.md §1.1), as before packages were documents.
    #[test]
    fn open_with_is_offered_on_a_document_package_and_never_on_one_that_runs() {
        let w = world();
        for d in ["Clients/Deck.key/Data", "Clients/Tool.app/Contents", "Clients/Backup.sparsebundle/bands"] {
            std::fs::create_dir_all(w.home.join(d)).unwrap();
        }
        assert!(w.offered("Clients/Deck.key").contains(&"files.openWith"));
        for runs in ["Clients/Tool.app", "Clients/Backup.sparsebundle"] {
            let offered = w.offered(runs);
            assert!(!offered.contains(&"files.openWith"), "{runs}: {offered:?}");
        }
    }

    /// The hunt's 14: Quick Look from ⌘K checked a file for a placeholder and not a folder — and
    /// Quick Look of a Keynote deck in OneDrive reads the files inside it.
    #[test]
    fn quick_look_of_a_package_in_the_cloud_asks_before_it_downloads() {
        let w = world();
        let mut deep = w.home.join("Library/CloudStorage/OneDrive-contoso.com/Deck.key");
        for i in 0..70 {
            deep = deep.join(format!("d{i}"));
        }
        std::fs::create_dir_all(deep).unwrap();
        assert_eq!(
            w.run("files.quickLook", "Library/CloudStorage/OneDrive-contoso.com/Deck.key").unwrap(),
            ActionResult::Reveal { view: "files:download:files.quickLook".into() }
        );
        assert!(w.shell.looked.lock().unwrap().is_empty());
    }

    /// The hunt's 16: the toast said ⌘Z in Finder puts it back, and Finder's Undo does not undo
    /// what another app put in the Trash. Put Back does.
    #[test]
    fn the_trash_says_put_back_is_how_to_undo_it() {
        let w = world();
        let ActionResult::Toast { message, .. } = w.run("files.trash", "Clients/Q3.pdf").unwrap() else { panic!() };
        assert!(message.contains("Put Back") && !message.contains("⌘Z"), "{message}");
    }

    /// A nit of the hunt's: the Trash's question named the file as it is, and a right-to-left
    /// override (U+202E) before `fdp.exe` makes `Invoice` + it read as `Invoiceexe.pdf`.
    #[test]
    fn the_trash_question_shows_every_character_of_the_name() {
        let home = Path::new("/Users/me");
        let (title, _) = trash_question(&home.join("Invoice\u{202e}fdp.exe"), home);
        assert!(!title.contains('\u{202e}'), "{title:?}");
        assert!(title.contains("U+202E"), "{title:?}");
        let (title, _) = trash_question(&home.join("two\nlines.txt"), home);
        assert!(!title.contains('\n'), "{title:?}");
    }

    /// I6 of the integration hunt: *Ask about this* is Ask, and is held back with Ask off — the
    /// palette's catalogue is filtered by `ai::withholds_verb` (`ipc::commands::withhold_verbs`).
    #[test]
    fn ask_about_this_is_held_back_while_ask_is_off() {
        let dir = tempfile::tempdir().unwrap();
        let settings = crate::settings::Settings::load(dir.path());
        assert!(crate::ai::withholds_verb(&settings, "files.ask"));
        assert!(!crate::ai::withholds_verb(&settings, "files.info"));
        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        assert!(!crate::ai::withholds_verb(&settings, "files.ask"));
    }
}
