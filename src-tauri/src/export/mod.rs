//! Export everything Dibs holds to a folder of ordinary files (spec 0.5.0 §6.4): a history that
//! is the user's to take elsewhere, readable without Dibs.
//!
//! ```text
//! Dibs export 2026-11-04 14.02/
//!   README.txt                 what is here
//!   index.json                 {"format":"dibs-export","version":1,"exportedAt":…,"clips":[…],"notes":[…],"snippets":[…]}
//!   clips/2026-11/000123 2026-11-03 14.02 invoice number.txt   (+ .rtf / .html beside it; pictures .png/.jpg/.heic/.tiff/.gif)
//!   notes/<title>.md
//!   snippets/<name>.txt
//! ```
//!
//! - **Only inside a folder it creates**, named by the local time, ` 2`, ` 3`… when taken, readable
//!   by this user alone; every file `create_new`. A failed or stopped export removes that folder and
//!   nothing else, so nothing half-written is left looking like an export — and when it cannot (a
//!   pulled stick, a dropped share), the report says so, and where the folder is.
//! - **Hidden clips and hidden snippets are never written** (§1.4, DIBS-111): they are counted, and
//!   the report says how many; their size and names are not.
//! - The index carries when, how often and from where — never a preview or any text: the content is
//!   in the files. No settings, boards or Ask conversations: the export is what was copied and written.

pub mod commands;
pub mod names;

use crate::contracts::{Clip, ClipKind};
use crate::fs_anchor::Anchor;
use crate::import::TransferProgress;
use crate::store::transfer::{self, ExportClip, ExportCursor};
use crate::store::{clips, notes, snippets, Store, StoreError};
use names::{safe_name, Taken};
use serde::Serialize;
use serde_json::{json, Value};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;
use ts_rs::TS;

/// Clips read from the store at a time.
pub const PAGE: u32 = 500;

/// Where the clips come from, a page at a time: `store::transfer::export_page`, or a test's count of it.
type Pages<'a> = dyn FnMut(Option<&ExportCursor>, u32) -> crate::store::Result<Vec<ExportClip>> + 'a;

/// What an export wrote, and what it left out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ExportReport {
    /// The folder it made; empty when it was stopped, and removed.
    pub folder: String,
    pub clips: u32,
    pub notes: u32,
    pub snippets: u32,
    pub hidden_clips: u32,
    pub hidden_snippets: u32,
    /// Clips with nothing that could be written: a picture whose file is gone, say.
    pub unreadable: u32,
    pub cancelled: bool,
    /// Why it stopped part-way, as an [`ExportError::kind`], when the folder it made could not be
    /// removed after: `folder` is then where that is (finding F3-9). A failure that left nothing
    /// behind is the command's error, as it always was.
    pub failed: Option<String>,
}

/// Why an export stopped. Each has a sentence on screen (`transferCopy.ts`), keyed by [`kind`](Self::kind).
#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("Dibs is already importing or exporting")]
    Busy,
    /// The chosen folder would not take a new folder: read-only, or gone.
    #[error("the export folder could not be made: {0}")]
    Folder(std::io::Error),
    #[error("a file could not be written: {0}")]
    Write(std::io::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl ExportError {
    pub fn kind(&self) -> &'static str {
        match self {
            ExportError::Busy => "busy",
            ExportError::Folder(_) => "noFolder",
            ExportError::Write(_) => "writeFailed",
            ExportError::Store(_) => "store",
        }
    }
}

/// Export into a new folder in `parent`, in the local time zone.
pub fn export(
    store: &Store,
    app_data_dir: &Path,
    parent: &Path,
    now: SystemTime,
    progress: &mut dyn FnMut(TransferProgress),
    cancel: &AtomicBool,
) -> Result<ExportReport, ExportError> {
    let pages = &mut |after: Option<&ExportCursor>, limit| transfer::export_page(store, after, limit);
    export_with(store, app_data_dir, parent, now, &jiff::tz::TimeZone::system(), progress, cancel, pages, None)
}

/// [`export`] with its pieces apart, for a test: the zone, the pages, and a write that fails.
#[allow(clippy::too_many_arguments)]
fn export_with(
    store: &Store,
    app_data_dir: &Path,
    parent: &Path,
    now: SystemTime,
    zone: &jiff::tz::TimeZone,
    progress: &mut dyn FnMut(TransferProgress),
    cancel: &AtomicBool,
    pages: &mut Pages<'_>,
    fail_after: Option<u32>,
) -> Result<ExportReport, ExportError> {
    let (root, root_anchor, parent_anchor, root_name) = make_folder(
        parent,
        &format!("Dibs export {}", local(now, zone, "%Y-%m-%d %H.%M")),
    )
    .map_err(ExportError::Folder)?;
    let mut out = Out {
        root_anchor,
        parent_anchor,
        root_name,
        files: 0,
        fail_after,
    };
    let mut report = ExportReport {
        folder: root.to_string_lossy().into_owned(),
        clips: 0,
        notes: 0,
        snippets: 0,
        hidden_clips: 0,
        hidden_snippets: 0,
        unreadable: 0,
        cancelled: false,
        failed: None,
    };
    let result = (|| -> Result<(), ExportError> {
        let index = write_all(store, app_data_dir, now, zone, progress, cancel, pages, &mut out, &mut report)?;
        if !report.cancelled {
            out.write("", "README.txt", README.as_bytes())?;
            out.write("", "index.json", &serde_json::to_vec_pretty(&index).unwrap_or_default())?;
        }
        Ok(())
    })();
    // Stopped or failed, the folder goes. When it will not, `folder` stays, so the row says where
    // it is rather than "Nothing was left behind" (finding F3-9).
    match result {
        Ok(()) if !report.cancelled => Ok(report),
        Ok(()) => {
            if out.remove() {
                report.folder.clear();
            }
            Ok(report)
        }
        Err(e) => {
            // The kind, and what the disk or the store said: neither names a clip or a file.
            tracing::error!("the export stopped ({}): {e}", e.kind());
            if out.remove() {
                return Err(e);
            }
            report.failed = Some(e.kind().to_owned());
            Ok(report)
        }
    }
}

const README: &str = "This folder is an export of Dibs's history: what you copied, your notes and your snippets.

clips/     one file per clip, by month. Text is .txt; a picture is the file it was copied as
           (.png, .jpg, .heic, .tiff, .gif); styled text has .rtf and .html beside its .txt.
notes/     one Markdown file per note.
snippets/  one text file per snippet, as you wrote it.
index.json when each clip was first and last copied, how often, from which app, and its name,
           with the file it is in. \"format\": \"dibs-export\", \"version\": 1.

Clips and snippets you hid in Dibs are not here.
";

#[allow(clippy::too_many_arguments)]
fn write_all(
    store: &Store,
    app_data_dir: &Path,
    now: SystemTime,
    zone: &jiff::tz::TimeZone,
    progress: &mut dyn FnMut(TransferProgress),
    cancel: &AtomicBool,
    pages: &mut Pages<'_>,
    out: &mut Out,
    report: &mut ExportReport,
) -> Result<Value, ExportError> {
    let total = u32::try_from(clips::count(store)?).ok();
    let blobs = clips::blob_root(app_data_dir);
    let (mut clip_index, mut done, mut after) = (Vec::new(), 0u32, None::<ExportCursor>);
    let mut taken: std::collections::HashMap<String, Taken> = std::collections::HashMap::new();
    'pages: loop {
        let page = pages(after.as_ref(), PAGE)?;
        let Some(last) = page.last() else { break };
        after = Some(ExportCursor::after(&last.clip));
        for ExportClip { clip, meta_json } in page {
            if cancel.load(Ordering::SeqCst) {
                report.cancelled = true;
                break 'pages;
            }
            done += 1;
            if done % crate::import::run::PROGRESS_EVERY == 0 {
                progress(TransferProgress { done, total });
            }
            // Hidden, or with metadata that cannot be read — which `clip.meta` reads as `{}`, so
            // "not hidden": "I cannot tell" must not resolve to "write it to a file" (review I1).
            let left_out_as_hidden = !clips::may_index_contents(&meta_json);
            if left_out_as_hidden {
                report.hidden_clips += 1;
                continue;
            }
            let month = format!("clips/{}", local(stamp_of(&clip.last_copied_at), zone, "%Y-%m"));
            let names = taken.entry(month.clone()).or_default();
            match write_clip(store, &blobs, &clip, done, zone, &month, names, out)? {
                Wrote::Entry(entry) => {
                    report.clips += 1;
                    clip_index.push(entry);
                }
                Wrote::Nothing => report.unreadable += 1,
                Wrote::HiddenSince => report.hidden_clips += 1,
            }
        }
    }
    progress(TransferProgress { done, total });
    if report.cancelled {
        return Ok(Value::Null);
    }

    let mut note_index = Vec::new();
    let mut note_names = Taken::new();
    for summary in notes::list(store, "", u32::MAX)? {
        if cancel.load(Ordering::SeqCst) {
            report.cancelled = true;
            return Ok(Value::Null);
        }
        let Some(note) = notes::get(store, &summary.id)? else { continue };
        let name = note_names.claim(&safe_name(&note.title), "md");
        out.write("notes", &name, note.body.as_bytes())?;
        report.notes += 1;
        note_index.push(json!({
            "file": format!("notes/{name}"), "title": note.title, "created": note.created_at,
            "updated": note.updated_at, "pinned": note.pinned,
        }));
    }

    let mut snippet_index = Vec::new();
    let mut snippet_names = Taken::new();
    for snippet in snippets::list(store)? {
        if snippet.secret {
            report.hidden_snippets += 1;
            continue;
        }
        let Some(body) = snippets::get(store, &snippet.id)?.and_then(|s| s.body) else { continue };
        let name = snippet_names.claim(&safe_name(&snippet.name), "txt");
        out.write("snippets", &name, body.as_bytes())?;
        report.snippets += 1;
        snippet_index.push(json!({"file": format!("snippets/{name}"), "name": snippet.name}));
    }

    Ok(json!({
        "format": "dibs-export",
        "version": 1,
        "exportedAt": clips::iso8601(now),
        "clips": clip_index,
        "notes": note_index,
        "snippets": snippet_index,
    }))
}

/// What [`write_clip`] did with one clip.
enum Wrote {
    /// Its files, and this index entry for them.
    Entry(Value),
    /// Nothing of it could be written: a picture whose file is gone, say, or a clip deleted since.
    Nothing,
    /// Hidden after its page was read, and so left out, as the page's own check leaves one out.
    HiddenSince,
}

/// One clip's files, and its index entry.
#[allow(clippy::too_many_arguments)]
fn write_clip(
    store: &Store,
    blobs: &Path,
    clip: &Clip,
    seq: u32,
    zone: &jiff::tz::TimeZone,
    month: &str,
    names: &mut Taken,
    out: &mut Out,
) -> Result<Wrote, ExportError> {
    let label = clip_name(clip);
    let title = label.clone().unwrap_or_else(|| first_line(&clip.preview_text));
    let stem = safe_name(&format!(
        "{seq:06} {} {}",
        local(stamp_of(&clip.last_copied_at), zone, "%Y-%m-%d %H.%M"),
        safe_name(&title)
    ));
    let Some(sources) = clips::paste_sources(store, &clip.id)? else {
        return Ok(Wrote::Nothing);
    };
    let mut files: Vec<String> = Vec::new();

    // The text first, when the clip has any: what it is, for every kind but a picture.
    let text = match clip.kind {
        ClipKind::File => clip.meta.get("filePaths").and_then(Value::as_array).map(|paths| {
            paths.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n")
        }),
        _ => clips::plain_text(store, &clip.id)?,
    };
    let text = text.filter(|t| !t.is_empty());
    // Asked again now that its contents are read, and before any is written: the page was read up
    // to 500 clips ago, and ⌥S on one of them since then wrote its text to a file all the same
    // (finding F3-6). This narrows the window to the writes below; a clip hidden after its own
    // files are written is in the export, as of the moment it was written.
    match transfer::live_meta_json(store, &clip.id)? {
        None => return Ok(Wrote::Nothing),
        Some(meta) if !clips::may_index_contents(&meta) => return Ok(Wrote::HiddenSince),
        Some(_) => {}
    }
    let write_text = |out: &mut Out, names: &mut Taken, files: &mut Vec<String>| -> Result<(), ExportError> {
        if let Some(text) = &text {
            let name = names.claim(&stem, "txt");
            out.write(month, &name, text.as_bytes())?;
            files.push(format!("{month}/{name}"));
        }
        Ok(())
    };
    if clip.kind != ClipKind::Image {
        write_text(out, names, &mut files)?;
    }
    for (uti, inline, path) in &sources {
        let Some(ext) = extension(uti) else { continue };
        // A picture clip's TIFF beside its PNG is the same picture twice.
        if clip.kind == ClipKind::Image && files.iter().any(|f| is_picture(f)) && is_picture(&format!("x.{ext}")) {
            continue;
        }
        let name = names.claim(&stem, ext);
        let wrote = match (inline, path) {
            (Some(bytes), _) => {
                out.write(month, &name, bytes)?;
                true
            }
            (None, Some(path)) => out.copy(month, &name, Path::new(path), blobs)?,
            (None, None) => false,
        };
        if wrote {
            files.push(format!("{month}/{name}"));
        }
    }
    if clip.kind == ClipKind::Image {
        write_text(out, names, &mut files)?;
    }
    let Some((file, also)) = files.split_first() else {
        return Ok(Wrote::Nothing);
    };
    Ok(Wrote::Entry(json!({
        "file": file,
        "also": also,
        "kind": clip.kind.as_str(),
        "firstCopied": clip.first_copied_at,
        "lastCopied": clip.last_copied_at,
        "copies": clip.copy_count,
        "pinned": clip.pinned,
        "name": label,
        "app": clip.source.app_name,
        "appBundleId": clip.source.bundle_id,
    })))
}

/// The clip's own name — `meta.label`, or a `pin_alias` longer than the one ⌥ letter.
fn clip_name(clip: &Clip) -> Option<String> {
    clip.meta
        .get(clips::META_LABEL_KEY)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| clip.pin_alias.clone().filter(|a| a.chars().count() > 1))
        .filter(|n| !n.trim().is_empty())
}

fn first_line(text: &str) -> String {
    text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default().chars().take(60).collect()
}

/// The file extension a flavour is written with; `None` for one that is not a file of its own (plain
/// text is the `.txt`; a file URL is listed there).
fn extension(uti: &str) -> Option<&'static str> {
    Some(match uti {
        "public.rtf" => "rtf",
        "public.html" => "html",
        "public.png" => "png",
        "public.jpeg" => "jpg",
        "public.heic" => "heic",
        "public.heif" => "heif",
        "public.tiff" => "tiff",
        "com.compuserve.gif" => "gif",
        "com.adobe.pdf" => "pdf",
        _ => return None,
    })
}

fn is_picture(file: &str) -> bool {
    [".png", ".jpg", ".heic", ".heif", ".tiff", ".gif"].iter().any(|ext| file.ends_with(ext))
}

fn stamp_of(iso: &str) -> SystemTime {
    iso.parse::<jiff::Timestamp>().map(SystemTime::from).unwrap_or(SystemTime::UNIX_EPOCH)
}

/// `t` in `zone`, by `format` (`strftime`).
fn local(t: SystemTime, zone: &jiff::tz::TimeZone, format: &str) -> String {
    jiff::Timestamp::try_from(t)
        .map(|ts| ts.to_zoned(zone.clone()).strftime(format).to_string())
        .unwrap_or_else(|_| "1970-01-01".to_owned())
}

/// A new folder `base`, or `base 2`, `base 3`… in `parent` — never one already there — readable by
/// this user alone, since it holds their history. A Drop Box may grant write and search without
/// granting the read permission an [`Anchor`] needs on the parent. That path creates only the new
/// private child, then anchors the child before any content is written.
fn make_folder(parent: &Path, base: &str) -> std::io::Result<(PathBuf, Anchor, Option<Anchor>, String)> {
    match Anchor::open(parent) {
        Ok(parent_anchor) => {
            let (root, root_anchor, name) = make_folder_beneath(&parent_anchor, base)?;
            Ok((root, root_anchor, Some(parent_anchor), name))
        }
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            make_folder_in_search_only_parent(parent, base)
        }
        Err(error) => Err(error),
    }
}

fn make_folder_beneath(parent: &Anchor, base: &str) -> std::io::Result<(PathBuf, Anchor, String)> {
    make_folder_beneath_with(parent, base, &mut |_| {})
}

/// [`make_folder_beneath`] with the descriptor-to-use boundary exposed to a deterministic race
/// test. The creation identity has already been taken from the opened descriptor before this hook.
fn make_folder_beneath_with(
    parent: &Anchor,
    base: &str,
    after_mkdir: &mut dyn FnMut(&Path),
) -> std::io::Result<(PathBuf, Anchor, String)> {
    for n in 1..=1_000u32 {
        let name = if n == 1 { base.to_owned() } else { format!("{base} {n}") };
        let leaf = parent.leaf(Path::new(&name), false, 0)?;
        match leaf.mkdir_tracked(0o700) {
            Ok(created_facts) => {
                after_mkdir(&parent.root().join(&name));
                match parent.created_child(Path::new(&name), &leaf, created_facts) {
                    Ok(anchor) => return Ok((parent.root().join(&name), anchor, name)),
                    Err(error) => {
                        let error = match leaf.remove_directory() {
                            Ok(()) => error,
                            Err(cleanup) if cleanup.kind() == std::io::ErrorKind::NotFound => error,
                            Err(cleanup) => std::io::Error::new(
                                error.kind(),
                                format!("{error}; the empty export folder could not be removed: {cleanup}"),
                            ),
                        };
                        return Err(error);
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "a thousand exports already there"))
}

fn make_folder_in_search_only_parent(
    parent: &Path,
    base: &str,
) -> std::io::Result<(PathBuf, Anchor, Option<Anchor>, String)> {
    for n in 1..=1_000u32 {
        let name = if n == 1 { base.to_owned() } else { format!("{base} {n}") };
        let root = parent.join(&name);
        match Anchor::create_child_at(parent, Path::new(&name), 0o700) {
            Ok(anchor) => return Ok((root, anchor, None, name)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "a thousand exports already there"))
}

/// The export's folder and, when it can be listed, its parent identity. Neither keeps a descriptor
/// between writes.
struct Out {
    root_anchor: Anchor,
    parent_anchor: Option<Anchor>,
    root_name: String,
    files: u32,
    /// A test's injected failure: the write after this many files fails.
    fail_after: Option<u32>,
}

impl Out {
    fn create(&mut self, dir: &str, name: &str) -> Result<File, ExportError> {
        if self.fail_after.is_some_and(|n| self.files >= n) {
            return Err(ExportError::Write(std::io::Error::other("injected")));
        }
        let directory = self
            .root_anchor
            .directory(Path::new(dir), true, 0o700)
            .map_err(ExportError::Write)?;
        let file = directory
            .leaf(name)
            .and_then(|leaf| leaf.create_new(0o600))
            .map_err(ExportError::Write)?;
        self.files += 1;
        Ok(file)
    }

    fn write(&mut self, dir: &str, name: &str, bytes: &[u8]) -> Result<(), ExportError> {
        self.create(dir, name)?.write_all(bytes).map_err(ExportError::Write)
    }

    /// Copy a blob in, only from under the history's blob folder and never through a link. `false`
    /// when the blob is not there to copy.
    fn copy(&mut self, dir: &str, name: &str, from: &Path, blobs: &Path) -> Result<bool, ExportError> {
        let Ok(relative) = from.strip_prefix(blobs) else {
            tracing::warn!("a clip's file is outside the history's folder; it was not exported");
            return Ok(false);
        };
        let Ok(source_anchor) = Anchor::open(blobs) else { return Ok(false) };
        let Ok(checked) = source_anchor.inspect(relative) else { return Ok(false) };
        let Ok((mut source, _)) = source_anchor.open_regular(relative, Some(checked)) else {
            return Ok(false);
        };
        let mut file = self.create(dir, name)?;
        std::io::copy(&mut source, &mut file).map_err(ExportError::Write)?;
        Ok(true)
    }

    /// Remove only the folder this export created. A replacement is refused and left alone.
    fn remove(&self) -> bool {
        let removed = self.root_anchor.clear().and_then(|()| {
            let parent = self.parent_anchor.as_ref().ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "the chosen parent cannot be anchored for safe removal",
                )
            })?;
            parent
                .leaf(Path::new(&self.root_name), false, 0)?
                .remove_directory()
        });
        match removed {
            Ok(()) => true,
            Err(error) => {
                tracing::error!("the stopped export's folder could not be removed: {}", error.kind());
                false
            }
        }
    }
}

#[cfg(test)]
mod tests;
