//! The text in an image clip, when the user asks for it — "Copy text from image", "Make a note from
//! image text" and "Make a sticky from image text", three verbs on an image by → and ⌘K.
//!
//! "a clip of an image with text in, we should be able to have an action that extracts the text.
//! maybe into a note or something." — the owner, for 0.4.1.
//!
//! Shaped like "Make a note" (`stickies::from_clip`): each verb only names a view ([`COPY_VIEW`],
//! [`NOTE_VIEW`], [`STICKY_VIEW`]); the panel says "Reading the text…" and asks Rust by the clip's
//! id (`ipc::commands::copy_image_text`, `stickies::commands::note_from_image`), and Rust reads the
//! text here ([`read`]) and makes what was asked — a new clip ([`copy`]) or a note
//! (`from_clip::make_note_from_image`).
//!
//! ## Where the text comes from
//!
//! **Vision, now, on this one picture, with its language correction off**
//! ([`Recognizer::recognize_exact`]) — the reader the worker uses, on a blocking thread, the bytes
//! from the one gated read of an image (`ipc::commands::clip_image_bytes`), bounded as the worker
//! bounds them ([`ocr::OCR_MAX_IMAGE_BYTES`]): no verb is offered on a picture over the bound
//! ([`readable_picture`]), and the read checks it again — on the flavour's recorded size before a
//! byte is read, and on the bytes after.
//!
//! **Not the image's `ocrText`.** That is the worker's read for search, with correction on, and
//! correction "fixes" codes, IDs and part numbers towards dictionary words (`platform/macos/vision.rs`).
//! What is copied out of a screenshot is often exactly that — an order number, a tracking code, a
//! serial — so the exact text is worth the second of Vision it costs. And nothing read here is kept
//! on the image: `ocrText` stays the worker's, whatever `recall.ocr` says.
//!
//! **With `recall.ocr` off too.** That setting is Dibs reading every image in the background; this
//! is the user asking for one, on the device, nothing sent anywhere. With it off Dibs keeps no
//! image text but what the user asked it to make — the clip, or the note.
//!
//! ## What the text looks like
//!
//! [`shape`]: Vision's lines, each trimmed, one a line; a run of blank lines between two is one
//! paragraph break; none before the first or after the last. Nothing else is made up — no headings,
//! no bullets, no lines joined. Vision's own reader gives no blank lines (`platform/macos/vision.rs`
//! drops them), so a note made with it has its line breaks and no paragraph breaks.
//!
//! ## Hidden clips (bug class 7)
//!
//! None of the three is offered on a hidden image, and [`read`] refuses one by id — and one whose
//! hidden flag cannot be read — before its picture is read, and again after Vision answers, so a
//! picture hidden while it was being read gives nothing to anyone. [`copy`] asks once more before
//! the clipboard. No refusal quotes the text, and nothing here logs it (`tests/privacy.rs`'s census
//! rows for this file).

use std::sync::Arc;

use async_trait::async_trait;
use rusqlite::OptionalExtension;

use super::ocr::{self, Recognizer};
use crate::actions::{Action, ActionContext, ActionError, Result as ActionResultOf};
use crate::contracts::{ActionKind, ActionResult, Clip, ClipKind};
use crate::settings::Settings;
use crate::store::{clips, Store};

/// The view "Copy text from image" names: the panel asks `copy_image_text`.
pub const COPY_VIEW: &str = "image:copyText";
/// The view "Make a note from image text" names: the panel asks `note_from_image` and opens it in Notes.
pub const NOTE_VIEW: &str = "notes:from-image";
/// The view "Make a sticky from image text" names: the panel asks `note_from_image`, and Rust opens its sticky.
pub const STICKY_VIEW: &str = "stickies:from-image";

const COPY_ID: &str = "image.copyText";
const NOTE_ID: &str = "note.fromImage";
const STICKY_ID: &str = "sticky.fromImage";

/// A hidden image, asked for by id: a stale list, or a hand-typed command.
pub const HIDDEN: &str = "A hidden image's text is not read. Show it first.";
/// No Vision: another OS, or a build without the recogniser.
pub const UNAVAILABLE: &str = "Dibs cannot read text in images here: that needs Vision, which comes with macOS.";
const GONE: &str = "That clip is gone.";
const NOT_A_PICTURE: &str = "That clip is not a picture.";
const NO_PICTURE: &str = "That clip has no picture Dibs can read.";

/// The image is larger than the worker reads. Decimal megabytes, as the bound is
/// (`ocr::OCR_MAX_IMAGE_BYTES`) and as Finder shows a file's size.
pub fn too_large() -> String {
    format!(
        "That picture is too large to read text in: Dibs reads pictures of up to {} MB.",
        ocr::OCR_MAX_IMAGE_BYTES / 1_000_000
    )
}

/// The three verbs, for the registry (`lib.rs`), with the recogniser the worker uses — only for
/// whether there is one: none is offered where nothing can read a picture. The two that make a
/// note read `sync.excludeApps` from `settings` when the list asks.
pub fn all(recognizer: Arc<dyn Recognizer>, settings: Arc<Settings>) -> Vec<Arc<dyn Action>> {
    [Which::Copy, Which::Note, Which::Sticky]
        .into_iter()
        .map(|which| Arc::new(ImageText { which, recognizer: recognizer.clone(), settings: settings.clone() }) as Arc<dyn Action>)
        .collect()
}

pub fn ids() -> impl Iterator<Item = &'static str> {
    [COPY_ID, NOTE_ID, STICKY_ID].into_iter()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Which {
    Copy,
    Note,
    Sticky,
}

struct ImageText {
    which: Which,
    recognizer: Arc<dyn Recognizer>,
    settings: Arc<Settings>,
}

/// The picture a text read reads: the one the gated read hands out — the preview pane's
/// (`clip_image_bytes`) — when it is within the worker's bound. `None` for a clip that is not a
/// picture, and for one too large to read, so no verb is offered that would only refuse. Also
/// "Copy table from image"'s (`actions::structure::verbs`). No I/O.
pub fn readable_picture(clip: &Clip) -> Option<&crate::contracts::ClipFlavor> {
    if clip.kind != ClipKind::Image {
        return None;
    }
    crate::capture::rebuild::image_to_show(&clip.flavors, crate::ipc::commands::shown_image_uti)
        .filter(|flavour| flavour.byte_size <= ocr::OCR_MAX_IMAGE_BYTES as u64)
}

fn shows_a_picture(clip: &Clip) -> bool {
    readable_picture(clip).is_some()
}

/// Whether the verbs are offered on `clip` at all: not hidden, a picture within the bound, and
/// something to read it with. No I/O — the palette asks it of every clip it ranks.
pub fn offered(clip: &Clip, recognizer: &dyn Recognizer) -> bool {
    !clips::is_secret(clip) && shows_a_picture(clip) && recognizer.available()
}

#[async_trait]
impl Action for ImageText {
    fn id(&self) -> &str {
        match self.which {
            Which::Copy => COPY_ID,
            Which::Note => NOTE_ID,
            Which::Sticky => STICKY_ID,
        }
    }

    fn title(&self) -> &str {
        match self.which {
            Which::Copy => "Copy text from image",
            Which::Note => "Make a note from image text",
            Which::Sticky => "Make a sticky from image text",
        }
    }

    fn keywords(&self) -> Vec<&str> {
        let read = ["ocr", "text", "scan", "extract", "read", "recognise", "recognize", "image text", "screenshot", "words"];
        let mut words: Vec<&str> = read.to_vec();
        words.extend_from_slice(match self.which {
            Which::Copy => &["copy text", "copy"],
            Which::Note => &["note", "notes", "make a note", "new note", "write down", "keep"],
            Which::Sticky => &["sticky", "stickies", "sticky note", "make a sticky", "keep on screen", "on top"],
        });
        words
    }

    fn icon(&self) -> Option<&str> {
        match self.which {
            Which::Copy => Some("🔍"),
            Which::Note => Some("📝"),
            Which::Sticky => Some("🗒️"),
        }
    }

    fn kind(&self) -> ActionKind {
        ActionKind::Clip
    }

    /// Not hidden, a picture, Vision there — and, for a note, nothing sync keeps on this Mac
    /// (`from_clip::kept_here`): a note syncs, and the text of a picture copied from an app kept out
    /// of sync must not carry it off. Copying makes a clip, which inherits the image's exclusion.
    fn applies_to(&self, clip: &Clip) -> bool {
        offered(clip, self.recognizer.as_ref())
            && (self.which == Which::Copy
                || crate::stickies::from_clip::kept_here(clip, &crate::stickies::from_clip::excluded_apps(&self.settings)).is_none())
            // "Make a sticky from image text" only while Stickies are on (`stickies.enabled`).
            && (self.which != Which::Sticky || crate::stickies::commands::stickies_on(&self.settings))
    }

    fn preferred_kinds(&self) -> &[ClipKind] {
        &[ClipKind::Image]
    }

    async fn run(&self, ctx: &ActionContext) -> ActionResultOf<ActionResult> {
        ctx.clip().ok_or(ActionError::MissingNoun { id: self.id().to_owned(), needs: "a selected image" })?;
        let view = match self.which {
            Which::Copy => COPY_VIEW,
            Which::Note => NOTE_VIEW,
            Which::Sticky => STICKY_VIEW,
        };
        Ok(ActionResult::Reveal { view: view.to_owned() })
    }
}

/// The text in image `clip_id`, [`shape`]d — Vision's, as written, now (the module header) — or
/// `None` for a picture with none. Refused, with a sentence, for a clip that is gone, hidden — or
/// whose hidden flag cannot be read — not a picture, too large, or one Vision cannot read.
/// Blocking: Vision can take a second on a large screenshot, so the commands call it on a blocking
/// thread. Writes nothing.
pub fn read(store: &Store, recognizer: &dyn Recognizer, clip_id: &str) -> Result<Option<String>, String> {
    let clip = shown_image(store, clip_id)?;
    if !recognizer.available() {
        return Err(UNAVAILABLE.into());
    }
    let flavour = crate::capture::rebuild::image_to_show(&clip.flavors, crate::ipc::commands::shown_image_uti).ok_or(NO_PICTURE)?;
    // Before a byte is read: a picture this large is not a screen.
    if flavour.byte_size > ocr::OCR_MAX_IMAGE_BYTES as u64 {
        return Err(too_large());
    }
    let bytes = match crate::ipc::commands::clip_image_bytes(store, clip_id) {
        Ok(Some((_, bytes))) => bytes,
        // Hidden or gone since — which it says — or no picture after all.
        Ok(None) => {
            shown_image(store, clip_id)?;
            return Err(NO_PICTURE.into());
        }
        Err(e) => return Err(format!("Dibs could not read the picture: {e}")),
    };
    if bytes.len() > ocr::OCR_MAX_IMAGE_BYTES {
        return Err(too_large());
    }
    let found = recognizer.recognize_exact(&bytes)?;
    drop(bytes);
    // Hidden while Vision read it: nothing of it goes anywhere.
    shown_image(store, clip_id)?;
    let text = shape(&found.unwrap_or_default());
    Ok((!text.is_empty()).then_some(text))
}

/// [`read`] as the commands make it, with the worker's recogniser — none in a build without recall,
/// which is said ([`UNAVAILABLE`]). Blocking: the commands call it on a blocking thread.
pub fn read_for(app: &tauri::AppHandle, store: &Store, clip_id: &str) -> Result<Option<String>, String> {
    use tauri::Manager as _;
    let recall = app.try_state::<Arc<super::Recall>>().ok_or(UNAVAILABLE)?;
    read(store, recall.recognizer.as_ref(), clip_id)
}

/// The image `clip_id`, if it may be read: there, shown, and a picture. Shown by its hidden flag as
/// stored, read after the row, where "cannot tell" is hidden: `get` reads damaged `meta_json` as
/// `{}`, which says "shown", so its `Clip` is not asked.
fn shown_image(store: &Store, clip_id: &str) -> Result<Clip, String> {
    let clip = clips::get(store, clip_id).map_err(|e| e.to_string())?.ok_or(GONE)?;
    let stored: Option<String> = store
        .conn()
        .query_row("SELECT meta_json FROM clips WHERE id = ?1 AND deleted_at IS NULL", [clip_id], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    if !stored.is_some_and(|meta| clips::may_index_contents(&meta)) {
        return Err(HIDDEN.into());
    }
    if clip.kind != ClipKind::Image {
        return Err(NOT_A_PICTURE.into());
    }
    Ok(clip)
}

/// The text as it is copied or made a note: Vision's lines, each trimmed, one a line; a run of blank
/// lines between two lines is one paragraph break; nothing before the first or after the last.
pub fn shape(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::new();
    let mut gap = false;
    for line in text.split('\n').map(str::trim) {
        if line.is_empty() {
            gap = true;
            continue;
        }
        if !out.is_empty() {
            out.push_str(if gap { "\n\n" } else { "\n" });
        }
        out.push_str(line);
        gap = false;
    }
    out
}

/// How many lines of words `text` holds — `0` is the command's no-text outcome, where no copy or
/// history operation was attempted.
pub fn line_count(text: &str) -> usize {
    text.lines().filter(|line| !line.trim().is_empty()).count()
}

/// The result of direct image-text recording plus its separate pasteboard copy.
#[derive(Debug)]
pub struct CopyResult {
    pub lines: usize,
    pub recorded: Option<crate::capture::CaptureOutcome>,
    pub history_refusal: Option<crate::self_write::HistoryRefusal>,
    pub copy_error: Option<String>,
}

/// "Copy text from image" first inserts `text` as a clip derived from `clip_id`, then makes a
/// suppress-only pasteboard write. The row therefore exists, with durable ancestry, before the
/// platform can report a concurrent copy or another pasteboard failure.
pub fn copy(
    store: &Store,
    clipboard: &dyn crate::platform::Clipboard,
    focused: &dyn crate::platform::FocusedApp,
    settings: &Settings,
    app_data_dir: &std::path::Path,
    clip_id: &str,
    text: &str,
) -> Result<CopyResult, String> {
    shown_image(store, clip_id)?;
    let provenance = crate::self_write::WriteProvenance::from_clips(&[clip_id.to_owned()]);
    let flavors = [(crate::capture::classify::UTI_TEXT.to_owned(), text.as_bytes().to_vec())];
    let history = crate::self_write::record_new_clip(
        store,
        focused,
        settings,
        app_data_dir,
        &flavors,
        provenance.clone(),
    )?;
    let copy_error = crate::self_write::write(
        store,
        clipboard,
        &flavors,
        provenance,
    )
    .err();
    let history = history.verified_after_clipboard_write(store);
    let (recorded, history_refusal) = match history {
        crate::self_write::NewClipRecord::Kept(recorded) => (Some(*recorded), None),
        crate::self_write::NewClipRecord::NotKept(reason) => (None, Some(reason)),
    };
    Ok(CopyResult { lines: line_count(text), recorded, history_refusal, copy_error })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::ClipSource;
    use crate::platform::Clipboard as _;
    use crate::recall::ocr::{FakeRecognizer, NoRecognizer};
    use crate::store::clips::{insert, new_id, FlavorBytes, NewClip, NewFlavor};
    use serde_json::Value;

    fn image(store: &Store, png: &[u8], meta: Value, app: Option<(&str, &str)>) -> String {
        let id = new_id();
        insert(
            store,
            &NewClip {
                id: id.clone(),
                kind: ClipKind::Image,
                hash: format!("h-{id}"),
                preview_text: "PNG image 800×600".into(),
                source: ClipSource {
                    bundle_id: app.map(|(bundle, _)| bundle.to_owned()),
                    app_name: app.map(|(_, name)| name.to_owned()),
                },
                meta,
                flavors: vec![NewFlavor { uti: "public.png".into(), bytes: FlavorBytes::Inline(png.to_vec()) }],
                copied_at: "2026-11-01T08:00:00Z".into(),
            },
        )
        .unwrap();
        id
    }

    /// The settings as shipped, read from nowhere, never written.
    fn shipped() -> Settings {
        Settings::load(std::path::Path::new("/nonexistent/dibs-image-text-tests"))
    }

    fn meta(store: &Store, id: &str) -> Value {
        clips::get(store, id).unwrap().unwrap().meta
    }

    /// A recogniser that fails, as Vision does on bytes it cannot decode.
    struct Refusing;
    impl Recognizer for Refusing {
        fn recognize(&self, _image: &[u8]) -> Result<Option<String>, String> {
            Err("Vision could not read the image: The operation couldn't be completed.".into())
        }
    }

    /// A recogniser that hides the clip while it reads it — the hub's ⌥S landing mid-read.
    struct HidesWhileReading<'a> {
        store: &'a Store,
        id: String,
    }
    impl Recognizer for HidesWhileReading<'_> {
        fn recognize(&self, _image: &[u8]) -> Result<Option<String>, String> {
            clips::set_secret(self.store, &self.id, true).unwrap();
            Ok(Some("routing 021000021".into()))
        }
    }

    /// The re-check of img-text (#4): the worker's `ocrText` is read with language correction, which
    /// "fixes" codes towards words — so the verbs never take it, and Vision reads the picture now,
    /// **as written**. An order number comes out as the order number.
    #[test]
    fn the_picture_is_read_now_as_written_never_from_the_workers_corrected_text() {
        let store = Store::open_in_memory().unwrap();
        let id = image(&store, b"png-order", serde_json::json!({ "ocrText": "Order ABI2CD34" }), None);
        let fake = FakeRecognizer::new();
        fake.reads(b"png-order", "Order AB12CD34\n  Total due: 120 AED  \n");
        assert_eq!(read(&store, &fake, &id).unwrap().as_deref(), Some("Order AB12CD34\nTotal due: 120 AED"));
        assert_eq!((fake.calls(), fake.exact_calls()), (1, 1), "read with correction, or not read at all");
    }

    /// Nothing the verbs read is kept on the image, whatever "Search the text in images" says:
    /// `ocrText` is the worker's — off, Dibs keeps no image text but the clip or note the user made.
    #[test]
    fn nothing_read_is_kept_on_the_image() {
        let store = Store::open_in_memory().unwrap();
        let id = image(&store, b"png-new", serde_json::json!({ "width": 800 }), None);
        let fake = FakeRecognizer::new();
        fake.reads(b"png-new", "Boarding pass DXB to LHR");
        let before = meta(&store, &id);
        assert_eq!(read(&store, &fake, &id).unwrap().as_deref(), Some("Boarding pass DXB to LHR"));
        assert_eq!(meta(&store, &id), before, "the image's meta was written");
        assert!(meta(&store, &id).get("ocrText").is_none());
    }

    /// No text: `None`, which the panel says as "No text was found in this image." Text of blank
    /// lines only is none too.
    #[test]
    fn a_picture_with_no_text_gives_none() {
        let store = Store::open_in_memory().unwrap();
        let id = image(&store, b"blank", serde_json::json!({}), None);
        let fake = FakeRecognizer::new();
        assert_eq!(read(&store, &fake, &id).unwrap(), None);
        fake.reads(b"blank", "  \n\n \n");
        assert_eq!(read(&store, &fake, &id).unwrap(), None);
    }

    /// Bug class 7, and the census rows: a hidden picture is never handed to Vision, by id, whatever
    /// asked — and neither is one whose hidden flag cannot be read. The refusals quote nothing.
    #[test]
    fn a_hidden_picture_is_never_read() {
        let store = Store::open_in_memory().unwrap();
        let hidden = image(&store, b"vault", serde_json::json!({}), None);
        clips::set_secret(&store, &hidden, true).unwrap();
        let fake = FakeRecognizer::new();
        fake.reads(b"vault", "hunter2");
        assert_eq!(read(&store, &fake, &hidden).unwrap_err(), HIDDEN);
        let damaged = image(&store, b"vault", serde_json::json!({}), None);
        store.conn().execute("UPDATE clips SET meta_json = '{\"secret\": tru' WHERE id = ?1", [&damaged]).unwrap();
        assert_eq!(read(&store, &fake, &damaged).unwrap_err(), HIDDEN);
        assert_eq!(fake.calls(), 0, "a hidden clip's picture was handed to the recogniser");
        // The control: shown again, it is read.
        clips::set_secret(&store, &hidden, false).unwrap();
        assert_eq!(read(&store, &fake, &hidden).unwrap().as_deref(), Some("hunter2"));
    }

    /// Hidden while Vision read it: what Vision read goes nowhere.
    #[test]
    fn a_picture_hidden_while_vision_reads_it_gives_nothing() {
        let store = Store::open_in_memory().unwrap();
        let id = image(&store, b"cheque", serde_json::json!({}), None);
        let hides = HidesWhileReading { store: &store, id: id.clone() };
        assert_eq!(read(&store, &hides, &id).unwrap_err(), HIDDEN);
    }

    /// Bounded as the worker bounds it, on the recorded size — before a byte is read — and never
    /// offered over it (the re-check of img-text, #3): a verb that can only refuse is a dead control.
    /// The bound is the "40 MB" the refusal says, in the decimal megabytes Finder shows.
    #[test]
    fn a_picture_over_the_workers_bound_is_neither_offered_nor_read() {
        let store = Store::open_in_memory().unwrap();
        let id = image(&store, b"huge", serde_json::json!({}), None);
        let fake = FakeRecognizer::new();
        fake.reads(b"huge", "words");
        let at_bound = ocr::OCR_MAX_IMAGE_BYTES as i64;
        store.conn().execute("UPDATE clip_flavors SET byte_size = ?2 WHERE clip_id = ?1", rusqlite::params![id, at_bound]).unwrap();
        let clip = clips::get(&store, &id).unwrap().unwrap();
        assert!(verbs(shipped()).iter().all(|verb| verb.applies_to(&clip)), "the control: at the bound, offered");
        store.conn().execute("UPDATE clip_flavors SET byte_size = ?2 WHERE clip_id = ?1", rusqlite::params![id, at_bound + 1]).unwrap();
        let clip = clips::get(&store, &id).unwrap().unwrap();
        assert!(verbs(shipped()).iter().all(|verb| !verb.applies_to(&clip)), "offered on a picture it would refuse");
        let refused = read(&store, &fake, &id).unwrap_err();
        assert_eq!(refused, "That picture is too large to read text in: Dibs reads pictures of up to 40 MB.");
        assert_eq!(fake.calls(), 0);
        assert_eq!(ocr::OCR_MAX_IMAGE_BYTES, 40_000_000, "the 40 MB the sentence says is the bound, not a rounding of it");
    }

    /// Never silent: no Vision says why, and so does Vision refusing.
    #[test]
    fn without_vision_or_when_vision_fails_it_says_why() {
        let store = Store::open_in_memory().unwrap();
        let id = image(&store, b"png", serde_json::json!({}), None);
        assert_eq!(read(&store, &NoRecognizer, &id).unwrap_err(), UNAVAILABLE);
        let refused = read(&store, &Refusing, &id).unwrap_err();
        assert!(refused.starts_with("Vision could not read the image"), "{refused}");
        let text = image(&store, b"x", serde_json::json!({}), None);
        store.conn().execute("UPDATE clips SET kind = 'text' WHERE id = ?1", [&text]).unwrap();
        assert_eq!(read(&store, &FakeRecognizer::new(), &text).unwrap_err(), NOT_A_PICTURE);
        assert_eq!(read(&store, &FakeRecognizer::new(), "no-such-clip").unwrap_err(), GONE);
    }

    /// "Keep line breaks, and turn blank-line gaps into paragraph breaks. Don't invent structure."
    #[test]
    fn shape_keeps_line_breaks_and_makes_a_blank_gap_one_paragraph_break() {
        assert_eq!(shape("  Dear Sam,  \r\n\r\n\r\nThe parcel came.\nIt was wet.\n\n\nAnn\n\n"), "Dear Sam,\n\nThe parcel came.\nIt was wet.\n\nAnn");
        assert_eq!(shape("\n\n one \n"), "one");
        assert_eq!(shape("a\rb"), "a\nb");
        assert_eq!(shape("- not a bullet\n# not a heading"), "- not a bullet\n# not a heading", "nothing is made of it");
        assert_eq!(shape(" \n\t\n"), "");
        assert_eq!(line_count("Dear Sam,\n\nThe parcel came.\nIt was wet."), 3);
    }

    /// "That clip is derived from the image, so it inherits the image's sync exclusion": the text
    /// is inserted directly with its ancestry and then copied as a suppress-only write.
    #[test]
    fn copy_puts_the_text_on_the_clipboard_as_a_clip_made_from_the_image() {
        let _writes = crate::self_write::serialise_tests();
        let store = Store::open_in_memory().unwrap();
        let id = image(&store, b"png", serde_json::json!({}), Some(("com.work.vault", "Vault")));
        let clipboard = crate::platform::fake::FakeClipboard::new();
        let dir = tempfile::tempdir().unwrap();
        let focused = crate::platform::fake::FakeFocusedApp::new();
        let copied = copy(
            &store,
            &clipboard,
            &focused,
            &shipped(),
            dir.path(),
            &id,
            "Account 4471\n\nSort code 20-00-00",
        )
        .unwrap();
        assert_eq!(copied.lines, 2);
        assert!(copied.copy_error.is_none(), "{:?}", copied.copy_error);
        let Some(crate::capture::CaptureOutcome::Inserted { clip: made, .. }) = copied.recorded else {
            panic!("the copied text did not create a clip")
        };
        assert_eq!(clips::plain_text(&store, &made.id).unwrap().as_deref(), Some("Account 4471\n\nSort code 20-00-00"));
        assert_eq!(made.meta[crate::sync::derived::META_DERIVED_FROM], serde_json::json!([id]));
        assert_eq!(made.meta[crate::sync::derived::META_DERIVED_APPS], serde_json::json!(["com.work.vault"]));
        let excluded = vec!["com.work.vault".to_owned()];
        assert!(crate::stickies::from_clip::kept_here(&made, &excluded).is_some());
    }

    #[test]
    fn pause_keeps_image_text_out_of_history_without_blocking_its_copy() {
        let _writes = crate::self_write::serialise_tests();
        use crate::platform::Clipboard as _;
        let store = Store::open_in_memory().unwrap();
        let id = image(&store, b"png", serde_json::json!({}), None);
        let clipboard = crate::platform::fake::FakeClipboard::new();
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        settings.set(crate::tray::KEY_CAPTURE_PAUSED, serde_json::json!(true)).unwrap();

        let copied = copy(
            &store,
            &clipboard,
            &crate::platform::fake::FakeFocusedApp::new(),
            &settings,
            dir.path(),
            &id,
            "routing 021000021",
        )
        .unwrap();

        assert!(copied.recorded.is_none());
        assert_eq!(copied.history_refusal, Some(crate::self_write::HistoryRefusal::Paused));
        let crate::platform::FlavorRead::Bytes(bytes) = clipboard.read_at_most(crate::capture::classify::UTI_TEXT, u64::MAX) else {
            panic!("image text was not copied")
        };
        assert_eq!(bytes, b"routing 021000021");
    }

    /// Asked once more before the clipboard: an image hidden since its text was read gives none.
    #[test]
    fn copy_refuses_a_picture_hidden_since_it_was_read() {
        let store = Store::open_in_memory().unwrap();
        let id = image(&store, b"png", serde_json::json!({}), None);
        clips::set_secret(&store, &id, true).unwrap();
        let clipboard = crate::platform::fake::FakeClipboard::new();
        let before = clipboard.change_count();
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            copy(
                &store,
                &clipboard,
                &crate::platform::fake::FakeFocusedApp::new(),
                &shipped(),
                dir.path(),
                &id,
                "hunter2",
            )
            .unwrap_err(),
            HIDDEN
        );
        assert_eq!(clipboard.change_count(), before, "the clipboard was written");
    }

    fn clip(kind: ClipKind, meta: Value, uti: &str) -> Clip {
        Clip {
            id: "c".into(),
            kind,
            hash: "h".into(),
            preview_text: String::new(),
            flavors: vec![crate::contracts::ClipFlavor { uti: uti.into(), byte_size: 10, inline: true }],
            source: ClipSource { bundle_id: None, app_name: None },
            first_copied_at: String::new(),
            last_copied_at: String::new(),
            copy_count: 1,
            pinned: false,
            pin_alias: None,
            meta,
        }
    }

    fn verbs(settings: Settings) -> Vec<Arc<dyn Action>> {
        all(Arc::new(FakeRecognizer::new()), Arc::new(settings))
    }

    /// Bug class 7, and the census row: none of the three is offered on a hidden image; the shown
    /// one is the control.
    #[test]
    fn none_of_the_three_is_offered_on_a_hidden_picture() {
        let shown = clip(ClipKind::Image, serde_json::json!({}), "public.png");
        let hidden = clip(ClipKind::Image, serde_json::json!({ "secret": true }), "public.png");
        for verb in verbs(shipped()) {
            assert!(verb.applies_to(&shown), "{}: the control", verb.id());
            assert!(!verb.applies_to(&hidden), "{}", verb.id());
        }
    }

    /// On a picture the gated read can hand out, with something to read it — and nowhere else.
    #[test]
    fn offered_on_a_picture_with_vision_and_nowhere_else() {
        let png = clip(ClipKind::Image, serde_json::json!({}), "public.png");
        let text = clip(ClipKind::Text, serde_json::json!({}), crate::capture::classify::UTI_TEXT);
        let unshowable = clip(ClipKind::Image, serde_json::json!({}), "com.adobe.pdf");
        for verb in verbs(shipped()) {
            assert!(verb.applies_to(&png), "{}", verb.id());
            assert!(!verb.applies_to(&text), "{} on text", verb.id());
            assert!(!verb.applies_to(&unshowable), "{} on a picture the read cannot hand out", verb.id());
        }
        for verb in all(Arc::new(NoRecognizer), Arc::new(shipped())) {
            assert!(!verb.applies_to(&png), "{} offered with nothing to read the picture", verb.id());
        }
    }

    /// A note syncs: the two note verbs are not offered on a picture copied from an app kept out of
    /// sync. Copying is — the clip it makes inherits the exclusion.
    #[test]
    fn the_note_verbs_are_not_offered_on_a_picture_sync_keeps_here_and_copy_is() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        settings.set(crate::sync::service::EXCLUDE_APPS_KEY, serde_json::json!(["com.work.vault"])).unwrap();
        let mut kept = clip(ClipKind::Image, serde_json::json!({}), "public.png");
        kept.source = ClipSource { bundle_id: Some("com.work.vault".into()), app_name: Some("Vault".into()) };
        let offered: Vec<String> = verbs(settings).into_iter().filter(|v| v.applies_to(&kept)).map(|v| v.id().to_owned()).collect();
        assert_eq!(offered, vec![COPY_ID.to_owned()]);
    }

    /// With Stickies off, "Make a sticky from image text" is not offered; copying the text and
    /// making a note of it are, either way.
    #[test]
    fn make_a_sticky_is_not_offered_while_stickies_are_off() {
        let png = clip(ClipKind::Image, serde_json::json!({}), "public.png");
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        settings.set(crate::stickies::commands::ENABLED_KEY, serde_json::json!(false)).unwrap();
        let offered: Vec<String> = verbs(settings).into_iter().filter(|v| v.applies_to(&png)).map(|v| v.id().to_owned()).collect();
        assert_eq!(offered, vec![COPY_ID.to_owned(), NOTE_ID.to_owned()]);
        let on: Vec<String> = verbs(shipped()).into_iter().filter(|v| v.applies_to(&png)).map(|v| v.id().to_owned()).collect();
        assert_eq!(on, vec![COPY_ID.to_owned(), NOTE_ID.to_owned(), STICKY_ID.to_owned()], "the control");
    }

    /// "found by typing (ocr, text, scan, extract, read…)": each word is in each verb's keywords or title.
    #[test]
    fn each_verb_is_found_by_the_words_people_type_for_it() {
        for verb in verbs(shipped()) {
            for word in ["ocr", "text", "scan", "extract", "read"] {
                let found = verb.title().to_lowercase().contains(word) || verb.keywords().contains(&word);
                assert!(found, "{} is not found by {word:?}", verb.id());
            }
            assert_eq!(verb.preferred_kinds(), &[ClipKind::Image]);
        }
    }

    /// Each verb names its view, and nothing else: the reading and the making are the commands'.
    #[test]
    fn each_verb_names_its_view() {
        let png = clip(ClipKind::Image, serde_json::json!({}), "public.png");
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let views: Vec<ActionResult> = verbs(shipped())
            .iter()
            .map(|verb| runtime.block_on(verb.run(&ActionContext::for_clip(png.clone(), ""))).unwrap())
            .collect();
        let named: Vec<ActionResult> =
            [COPY_VIEW, NOTE_VIEW, STICKY_VIEW].iter().map(|view| ActionResult::Reveal { view: (*view).to_owned() }).collect();
        assert_eq!(views, named);
    }
}
