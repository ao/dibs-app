//! *Save image as…* — "when we go into the actions of an image, we should be able to 'save
//! as' the image to somewhere".
//!
//! The first verb in this catalogue that writes a file, which is why it is a family of its
//! own rather than a row in `builtin`'s table: it holds the system's save dialog and a reader
//! for the image's bytes, and a `Transform` can reach neither.
//!
//! ## Consent
//!
//! `builtin::DEFERRED` parks a general `file.save`, because writing a file "wants the
//! permission prompt rather than a blanket grant". For this verb the save dialog **is** that
//! prompt: nothing is written until the user has named a place, and the dialog asks before
//! replacing a file that is already there. So it declares no `Permission` — one it declared
//! would only refuse it, because nothing grants a registry verb anything (`actions::resolve`
//! hands them `Grants::none()`).
//!
//! ## What is written
//!
//! The picture the preview pane shows, byte for byte and never re-encoded, through the same
//! read (`ipc::commands::clip_image_bytes`): a screenshot's PNG rather than its 17 MB TIFF, in
//! the format it was copied in. The dialog holds the name to that format's extension.
//!
//! ## The hidden-clip gate, twice
//!
//! The read runs before the dialog opens, so the user is never asked where to put a picture
//! that is not coming, **and again after it closes**, because the dialog can stay up for as
//! long as the user likes and the clip can be marked hidden in the meantime. Only the second
//! read's bytes are written.

use super::{Action, ActionContext, ActionError, Result};
use crate::contracts::{ActionKind, ActionResult, Clip, ClipKind, ToastVariant};
use crate::platform::SaveDialog;
use async_trait::async_trait;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

/// An image clip's bytes by clip id, as `(uti, bytes)`; `None` for a clip that has no image to
/// give — gone, hidden, or holding none.
///
/// A function rather than a `Store`, so the one gated read stays in `ipc::commands` and this
/// module is testable without a database.
pub type ImageReader =
    Arc<dyn Fn(&str) -> std::result::Result<Option<(String, Vec<u8>)>, String> + Send + Sync>;

/// The family: one verb today.
pub fn all(dialog: Arc<dyn SaveDialog>, read: ImageReader) -> Vec<Arc<dyn Action>> {
    vec![Arc::new(SaveImage { dialog, read })]
}

/// `image.save`.
pub struct SaveImage {
    dialog: Arc<dyn SaveDialog>,
    read: ImageReader,
}

const ID: &str = "image.save";

#[async_trait]
impl Action for SaveImage {
    fn id(&self) -> &str {
        ID
    }

    fn title(&self) -> &str {
        "Save image as…"
    }

    fn keywords(&self) -> Vec<&str> {
        vec!["save", "save as", "export", "download", "file", "write", "disk"]
    }

    fn icon(&self) -> Option<&str> {
        Some("💾")
    }

    fn kind(&self) -> ActionKind {
        ActionKind::Clip
    }

    fn applies_to(&self, clip: &Clip) -> bool {
        // A hidden clip is offered no verbs (AGENTS.md §1.4), and this one would put the
        // picture in a file anywhere on disk, where the mask cannot follow it. The read in
        // `run` is gated as well, so a hand-typed `run_action` gets nothing either.
        //
        // And only an image the read can actually hand out — the same flavour rule — so a
        // clip whose only picture is, say, a GIF is not offered a verb that would then say
        // "no image to save".
        !crate::store::clips::is_secret(clip)
            && clip.kind == ClipKind::Image
            && crate::capture::rebuild::image_to_show(
                &clip.flavors,
                crate::ipc::commands::shown_image_uti,
            )
            .is_some()
    }

    fn preferred_kinds(&self) -> &[ClipKind] {
        &[ClipKind::Image]
    }

    async fn run(&self, ctx: &ActionContext) -> Result<ActionResult> {
        let clip = ctx
            .clip()
            .ok_or(ActionError::MissingNoun {
                id: ID.to_owned(),
                needs: "a selected clip",
            })?
            .clone();

        // A database read and up to a screenshot's worth of bytes: on a blocking thread, never
        // the executor's.
        let (uti, _) = self
            .read_blocking(&clip.id)
            .await?
            .ok_or_else(|| ActionError::Failed("that clip has no image to save".to_owned()))?;

        let name = suggested_name(&clip, extension_for(&uti));
        let dialog = self.dialog.clone();
        // The dialog blocks until the user answers, for as long as they take — so on a
        // thread of its own, never on the executor's.
        let chosen = tokio::task::spawn_blocking(move || dialog.ask(&name))
            .await
            .map_err(|_| ActionError::Failed("the save dialog stopped unexpectedly".to_owned()))?
            .map_err(|err| ActionError::Failed(err.to_string()))?;

        let Some(path) = chosen else {
            // Cancel is an answer, not a failure: the palette stays where it was.
            return Ok(ActionResult::None);
        };

        // The second read, after the dialog: see "The hidden-clip gate, twice".
        let (_, bytes) = self.read_blocking(&clip.id).await?.ok_or_else(|| {
            ActionError::Failed(
                "that image can no longer be saved — it was hidden or removed while the \
                 dialog was open"
                    .to_owned(),
            )
        })?;

        let target = path.clone();
        tokio::task::spawn_blocking(move || write_replacing(&target, &bytes))
            .await
            .map_err(|_| ActionError::Failed("the save stopped unexpectedly".to_owned()))?
            .map_err(|err| ActionError::Failed(format!("could not save the image: {err}")))?;

        let saved = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(ActionResult::Toast {
            message: format!("Saved “{saved}”"),
            variant: ToastVariant::Info,
        })
    }
}

impl SaveImage {
    async fn read_blocking(&self, clip_id: &str) -> Result<Option<(String, Vec<u8>)>> {
        let read = self.read.clone();
        let id = clip_id.to_owned();
        tokio::task::spawn_blocking(move || read(&id))
            .await
            .map_err(|_| ActionError::Failed("reading the image stopped unexpectedly".to_owned()))?
            .map_err(ActionError::Failed)
    }
}

/// The file extension for an image flavour's UTI — the ones `ipc::commands::shown_image_uti`
/// admits.
fn extension_for(uti: &str) -> &'static str {
    match uti {
        "public.jpeg" => "jpg",
        "public.tiff" => "tiff",
        "public.heic" => "heic",
        _ => "png",
    }
}

/// What the dialog's name field starts with.
///
/// The clip's own name when the user gave it one, by the rule the row's headline uses
/// (`store::clips::search_label`): the ⌥R name in `meta.label` first, then a `pin_alias`
/// longer than one character — a single character is the ⌥<letter> shortcut, not a name.
/// Otherwise when it was copied, in the shape macOS names screenshots:
/// `Dibs image 2026-10-26 at 14.03.27.png`. Dots, not colons, in the time — Finder shows a
/// `:` in a file name as `/`.
fn suggested_name(clip: &Clip, extension: &str) -> String {
    let label = clip
        .meta
        .get(crate::store::clips::META_LABEL_KEY)
        .and_then(serde_json::Value::as_str)
        .or_else(|| clip.pin_alias.as_deref().filter(|alias| alias.trim().chars().count() > 1));
    if let Some(label) = label {
        let name: String = label
            .chars()
            // Directional formatting can make Finder draw `.jpg` as if it were part of the
            // label. Keep ordinary RTL letters, but make controls visible as separators.
            .map(|c| if matches!(c, '/' | ':') || c.is_control() || is_bidi_control(c) { '-' } else { c })
            .collect();
        let name = name.trim().trim_start_matches('.');
        // A file name is at most 255 bytes; leave room for the extension.
        let name = truncate_at_char_boundary(name, 200);
        if !name.is_empty() {
            return format!("{name}.{extension}");
        }
    }

    match crate::actions::frecency::parse_iso8601(&clip.first_copied_at) {
        Some(copied) => {
            let (y, mo, d, h, mi, s) = local_time(copied);
            format!("Dibs image {y:04}-{mo:02}-{d:02} at {h:02}.{mi:02}.{s:02}.{extension}")
        }
        None => format!("Dibs image.{extension}"),
    }
}

fn is_bidi_control(character: char) -> bool {
    matches!(
        character,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

fn truncate_at_char_boundary(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].trim_end()
}

/// An instant as local wall-clock time: `(year, month, day, hour, minute, second)`.
///
/// The stored timestamps are UTC, and a file name a user reads should not be an hour out.
#[cfg(unix)]
fn local_time(t: SystemTime) -> (i64, u32, u32, u32, u32, u32) {
    // `as _` rather than naming `libc::time_t`, which musl's libc marks deprecated.
    let secs = t
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as _)
        .unwrap_or(0);
    // SAFETY: `localtime_r` writes only into the `tm` it is handed, and both pointers are
    // valid for the call.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&secs, &mut tm) }.is_null() {
        return utc_time(t);
    }
    (
        i64::from(tm.tm_year) + 1900,
        (tm.tm_mon + 1) as u32,
        tm.tm_mday as u32,
        tm.tm_hour as u32,
        tm.tm_min as u32,
        tm.tm_sec as u32,
    )
}

#[cfg(not(unix))]
fn local_time(t: SystemTime) -> (i64, u32, u32, u32, u32, u32) {
    utc_time(t)
}

/// The fallback when the local zone cannot be read: the stored UTC, re-split.
fn utc_time(t: SystemTime) -> (i64, u32, u32, u32, u32, u32) {
    let iso = crate::store::clips::iso8601(t); // YYYY-MM-DDTHH:MM:SSZ
    let num = |range: std::ops::Range<usize>| iso[range].parse::<u32>().unwrap_or(0);
    (
        i64::from(num(0..4)),
        num(5..7),
        num(8..10),
        num(11..13),
        num(14..16),
        num(17..19),
    )
}

/// Write `bytes` to `path`.
///
/// **A new file is written in place**, which is the common case and touches nothing but the file
/// the user named — no sibling, so a protected folder (Desktop, Documents, Downloads) sees only
/// the write the save dialog was for.
///
/// **A file being replaced is replaced only once the new one is whole**, because the dialog has
/// just asked the user to *replace* it: a write that failed half-way (a full disk, an unplugged
/// drive) must leave the old one as it was. So the bytes go to a hidden sibling, are synced to
/// disk, take the old file's permissions, and are renamed over it. A symlink is followed, so the
/// file it points at is the one replaced, not the link. If the folder will not take a sibling
/// (a file you may write in a folder you may not), the file is overwritten in place instead.
fn write_replacing(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let existing = match std::fs::symlink_metadata(path) {
        Ok(_) => Some(std::fs::canonicalize(path)?),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err),
    };

    let Some(target) = existing else {
        return write_synced(&mut std::fs::File::create_new(path)?, bytes);
    };
    if target.is_dir() {
        // `Error::other`, not `ErrorKind::IsADirectory`, which is newer than the crate's MSRV.
        return Err(std::io::Error::other("that location is a folder"));
    }

    let dir = target
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let temp = dir.join(temp_name());
    let mut file = match std::fs::File::create_new(&temp) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            let mut file = std::fs::OpenOptions::new().write(true).truncate(true).open(&target)?;
            return write_synced(&mut file, bytes);
        }
        Err(err) => return Err(err),
    };

    let replaced = write_synced(&mut file, bytes)
        .and_then(|()| {
            let permissions = std::fs::metadata(&target)?.permissions();
            std::fs::set_permissions(&temp, permissions)
        })
        .and_then(|()| std::fs::rename(&temp, &target));
    if replaced.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    replaced
}

fn write_synced(file: &mut std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
    file.write_all(bytes)?;
    file.sync_all()
}

/// A short, unique hidden name for the sibling: two saves at once never share one, and a long
/// file name never pushes it past the 255-byte limit.
fn temp_name() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!(
        ".dibs-saving-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::ClipFlavor;
    use crate::platform::fake::FakeSaveDialog;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really";

    fn image_clip(utis: &[&str]) -> Clip {
        let mut clip = crate::actions::test_support::clip(ClipKind::Image, "");
        clip.flavors = utis
            .iter()
            .map(|uti| ClipFlavor {
                uti: (*uti).to_owned(),
                byte_size: 10,
                inline: true,
            })
            .collect();
        clip.first_copied_at = "2026-10-26T14:03:27Z".to_owned();
        clip
    }

    fn clip(kind: ClipKind) -> Clip {
        let mut clip = image_clip(&["public.png"]);
        clip.kind = kind;
        clip
    }

    fn reader(answer: Option<(&'static str, &'static [u8])>) -> ImageReader {
        Arc::new(move |_| Ok(answer.map(|(uti, bytes)| (uti.to_owned(), bytes.to_vec()))))
    }

    fn verb(dialog: Arc<FakeSaveDialog>, read: ImageReader) -> SaveImage {
        SaveImage { dialog, read }
    }

    #[tokio::test]
    async fn the_chosen_location_gets_the_image_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("shot.png");
        let dialog = Arc::new(FakeSaveDialog::choosing(&target));
        let save = verb(dialog.clone(), reader(Some(("public.png", PNG))));

        let result = save
            .run(&ActionContext::for_clip(clip(ClipKind::Image), ""))
            .await
            .unwrap();

        assert_eq!(std::fs::read(&target).unwrap(), PNG);
        assert_eq!(
            result,
            ActionResult::Toast {
                message: "Saved “shot.png”".to_owned(),
                variant: ToastVariant::Info,
            }
        );
        assert_eq!(dialog.asked().len(), 1);
        assert!(dialog.asked()[0].ends_with(".png"), "{:?}", dialog.asked());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "something else was written");
    }

    #[tokio::test]
    async fn an_existing_file_is_replaced_whole_and_keeps_its_permissions() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("shot.png");
        std::fs::write(&target, b"an older, longer picture than the new one").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
        let save = verb(
            Arc::new(FakeSaveDialog::choosing(&target)),
            reader(Some(("public.png", PNG))),
        );

        save.run(&ActionContext::for_clip(clip(ClipKind::Image), ""))
            .await
            .unwrap();

        assert_eq!(std::fs::read(&target).unwrap(), PNG);
        assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "the temporary sibling was left behind"
        );
    }

    #[tokio::test]
    async fn replacing_through_a_symlink_replaces_the_file_it_points_at() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.png");
        let link = dir.path().join("link.png");
        std::fs::write(&real, b"old").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let save = verb(
            Arc::new(FakeSaveDialog::choosing(&link)),
            reader(Some(("public.png", PNG))),
        );

        save.run(&ActionContext::for_clip(clip(ClipKind::Image), ""))
            .await
            .unwrap();

        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(&real).unwrap(), PNG);
    }

    #[tokio::test]
    async fn a_folder_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("shot.png");
        std::fs::create_dir(&folder).unwrap();
        let save = verb(
            Arc::new(FakeSaveDialog::choosing(&folder)),
            reader(Some(("public.png", PNG))),
        );

        let err = save
            .run(&ActionContext::for_clip(clip(ClipKind::Image), ""))
            .await
            .unwrap_err();

        assert!(err.to_string().contains("folder"), "{err}");
        assert!(folder.is_dir());
    }

    #[tokio::test]
    async fn cancelling_writes_nothing_and_is_not_an_error() {
        let dialog = Arc::new(FakeSaveDialog::cancelled());
        let reads = Arc::new(AtomicUsize::new(0));
        let counted = reads.clone();
        let read: ImageReader = Arc::new(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(Some(("public.png".to_owned(), PNG.to_vec())))
        });
        let save = verb(dialog.clone(), read);

        let result = save
            .run(&ActionContext::for_clip(clip(ClipKind::Image), ""))
            .await
            .unwrap();

        assert_eq!(result, ActionResult::None);
        assert_eq!(dialog.asked().len(), 1, "the dialog was asked");
        // Nothing to write, so nothing re-read for writing.
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_clip_with_no_image_to_give_never_opens_the_dialog() {
        // What the reader answers for a hidden clip, a gone one, or one with no image: the
        // property is that the user is not asked where to put a picture that is not coming.
        let dialog = Arc::new(FakeSaveDialog::choosing("/nowhere/shot.png"));
        let save = verb(dialog.clone(), reader(None));

        let err = save
            .run(&ActionContext::for_clip(clip(ClipKind::Image), ""))
            .await
            .unwrap_err();

        assert!(err.to_string().contains("no image"), "{err}");
        assert!(dialog.asked().is_empty(), "the dialog opened: {:?}", dialog.asked());
    }

    /// The clip is hidden (or deleted) while the dialog is up: the second read refuses, and
    /// nothing reaches the disk.
    #[tokio::test]
    async fn an_image_hidden_while_the_dialog_is_open_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("shot.png");
        let reads = Arc::new(AtomicUsize::new(0));
        let counted = reads.clone();
        let read: ImageReader = Arc::new(move |_| {
            // The first read is before the dialog; from the second on, the clip is hidden.
            Ok((counted.fetch_add(1, Ordering::SeqCst) == 0)
                .then(|| ("public.png".to_owned(), PNG.to_vec())))
        });
        let save = verb(Arc::new(FakeSaveDialog::choosing(&target)), read);

        let err = save
            .run(&ActionContext::for_clip(clip(ClipKind::Image), ""))
            .await
            .unwrap_err();

        assert!(err.to_string().contains("no longer"), "{err}");
        assert!(!target.exists(), "the hidden image was written");
        assert_eq!(reads.load(Ordering::SeqCst), 2, "the gate was not read again");
    }

    #[test]
    fn it_is_offered_on_an_image_and_nothing_else() {
        let save = verb(Arc::new(FakeSaveDialog::cancelled()), reader(None));

        assert!(save.applies_to(&clip(ClipKind::Image)));
        for kind in [ClipKind::Text, ClipKind::Url, ClipKind::File] {
            assert!(!save.applies_to(&clip(kind)), "offered on {kind:?}");
        }
    }

    #[test]
    fn it_is_offered_only_on_an_image_the_read_can_hand_out() {
        let save = verb(Arc::new(FakeSaveDialog::cancelled()), reader(None));

        assert!(save.applies_to(&image_clip(&["public.tiff", "public.png"])));
        // The control's opposite: an image clip whose only picture is a flavour
        // `clip_image_bytes` does not serve.
        assert!(!save.applies_to(&image_clip(&["com.compuserve.gif"])));
        assert!(!save.applies_to(&image_clip(&["public.utf8-plain-text"])));
    }

    #[test]
    fn it_is_not_offered_on_a_hidden_image() {
        let save = verb(Arc::new(FakeSaveDialog::cancelled()), reader(None));
        let mut hidden = clip(ClipKind::Image);
        hidden.meta = serde_json::json!({ crate::store::clips::META_SECRET_KEY: true });

        assert!(!save.applies_to(&hidden));
        // The control: the same clip unhidden is offered it.
        assert!(save.applies_to(&clip(ClipKind::Image)));
    }

    #[test]
    fn the_suggested_name_is_the_name_the_user_gave_it() {
        let mut named = clip(ClipKind::Image);
        named.meta = serde_json::json!({ crate::store::clips::META_LABEL_KEY: "Q3 chart: final/v2" });
        // A one-letter ⌥ shortcut is not a name, and the label wins over it anyway.
        named.pin_alias = Some("q".to_owned());

        assert_eq!(suggested_name(&named, "png"), "Q3 chart- final-v2.png");
    }

    #[test]
    fn bidirectional_controls_cannot_disguise_a_suggested_file_extension() {
        let mut named = clip(ClipKind::Image);
        named.meta = serde_json::json!({
            crate::store::clips::META_LABEL_KEY: "receipt\u{202e}gnp",
        });

        let name = suggested_name(&named, "jpg");

        assert_eq!(name, "receipt-gnp.jpg");
        assert!(name.chars().all(|character| {
            !matches!(character, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        }));

        named.meta = serde_json::json!({ crate::store::clips::META_LABEL_KEY: "إيصال" });
        assert_eq!(suggested_name(&named, "jpg"), "إيصال.jpg", "ordinary RTL letters remain usable");
    }

    #[test]
    fn a_one_letter_shortcut_is_not_used_as_a_name() {
        let mut shortcut = clip(ClipKind::Image);
        shortcut.pin_alias = Some("f".to_owned());

        assert!(suggested_name(&shortcut, "png").starts_with("Dibs image "));
    }

    #[test]
    fn a_very_long_name_is_cut_to_fit_a_file_name() {
        let mut long = clip(ClipKind::Image);
        long.meta = serde_json::json!({ crate::store::clips::META_LABEL_KEY: "é".repeat(300) });

        let name = suggested_name(&long, "png");
        assert!(name.len() <= 255, "{} bytes", name.len());
        assert!(name.ends_with(".png"));
    }

    #[test]
    fn the_suggested_name_otherwise_says_when_it_was_copied() {
        let name = suggested_name(&clip(ClipKind::Image), "jpg");

        assert!(name.starts_with("Dibs image 2026-10-2"), "{name}");
        assert!(name.ends_with(".jpg"), "{name}");
        assert!(!name.contains(':'), "Finder shows a colon as a slash: {name}");
    }

    #[test]
    fn each_image_format_keeps_its_own_extension() {
        assert_eq!(extension_for("public.png"), "png");
        assert_eq!(extension_for("public.jpeg"), "jpg");
        assert_eq!(extension_for("public.tiff"), "tiff");
        assert_eq!(extension_for("public.heic"), "heic");
    }
}
