//! Text in images: the [`Recognizer`] trait, and one background step of recognising image clips.
//!
//! The macOS implementation is Vision's `VNRecognizeTextRequest`, at its accurate level with
//! language correction (`platform/macos/vision.rs`): on the device, no download.
//!
//! ## Where the text goes
//!
//! Into the clip's `meta` as `ocrText`, and from there into the existing search index:
//! `store::search` appends it to an image's body (`recall::with_ocr_text`), so a screenshot is
//! found by its words in every search mode, with no schema change and no second index. Writing
//! it re-indexes the clip and refreshes its cost (`clips::set_derived_meta`), and the
//! `clip_search_secret` trigger that already scrubs a hidden clip's body scrubs this with it.
//!
//! ## What is never recognised
//!
//! A hidden clip — not asked for, and refused again at the write if it was hidden meanwhile. Its
//! picture is read through `ipc::commands::clip_image_bytes`, the one gated read of an image's
//! bytes, which returns nothing for a hidden clip. And an image over [`OCR_MAX_IMAGE_BYTES`],
//! which is marked done with no text rather than decoded on a background thread.

use crate::contracts::ClipKind;
use crate::store::{clips, Store};
use serde_json::Value;

/// The most text kept from one image, in bytes: the preview's own cap
/// (`contracts::PREVIEW_TEXT_MAX_BYTES`). `meta` travels with every list to the webview, beside
/// an image's 16 KiB thumbnail, so a screenshot of a page of text must not double what each image
/// row costs every keystroke; a page's first 4 KiB is what search needs to find it.
pub const OCR_TEXT_MAX_BYTES: usize = crate::contracts::PREVIEW_TEXT_MAX_BYTES;
/// The largest image recognised. A screenshot of a 6K display is about 30 MB as TIFF and a few
/// as PNG — which `clip_image_bytes` prefers — so this skips only what is not a screen. In decimal
/// megabytes, the unit Finder shows a file's size in, so the refusal's "40 MB"
/// (`image_text::too_large`) is exactly this bound.
pub const OCR_MAX_IMAGE_BYTES: usize = 40 * 1000 * 1000;

/// Something that reads the text in an image — Vision on macOS.
pub trait Recognizer: Send + Sync {
    /// Whether this can recognise anything at all; `false` for [`NoRecognizer`].
    fn available(&self) -> bool {
        true
    }

    /// The text in `image` (PNG, JPEG, TIFF, HEIC or GIF bytes), one line per recognised line,
    /// or `Ok(None)` for an image with none — for search, with Vision's language correction.
    fn recognize(&self, image: &[u8]) -> Result<Option<String>, String>;

    /// The same text **as written**, with no language correction — for text the user takes out of
    /// a picture (`image_text`). Correction "fixes" codes, IDs and part numbers towards dictionary
    /// words, which search can live with and a copied order number cannot (`platform/macos/vision.rs`).
    /// [`Recognizer::recognize`] for a reader that has no correction to turn off.
    fn recognize_exact(&self, image: &[u8]) -> Result<Option<String>, String> {
        self.recognize(image)
    }
}

/// What a platform without Vision has.
pub struct NoRecognizer;

impl Recognizer for NoRecognizer {
    fn available(&self) -> bool {
        false
    }
    fn recognize(&self, _image: &[u8]) -> Result<Option<String>, String> {
        Ok(None)
    }
}

/// A recognizer for tests: the text for an image, by its exact bytes.
pub struct FakeRecognizer {
    texts: std::sync::Mutex<Vec<(Vec<u8>, String)>>,
    calls: std::sync::atomic::AtomicUsize,
    exact: std::sync::atomic::AtomicUsize,
}

impl FakeRecognizer {
    pub fn new() -> Self {
        Self {
            texts: std::sync::Mutex::new(Vec::new()),
            calls: std::sync::atomic::AtomicUsize::new(0),
            exact: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    pub fn reads(&self, image: &[u8], text: &str) {
        self.texts.lock().unwrap().push((image.to_vec(), text.to_owned()));
    }

    /// Every read, corrected or exact.
    pub fn calls(&self) -> usize {
        self.calls.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The reads asked for as written ([`Recognizer::recognize_exact`]).
    pub fn exact_calls(&self) -> usize {
        self.exact.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Default for FakeRecognizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Recognizer for FakeRecognizer {
    fn recognize(&self, image: &[u8]) -> Result<Option<String>, String> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(self
            .texts
            .lock()
            .unwrap()
            .iter()
            .find(|(bytes, _)| bytes == image)
            .map(|(_, text)| text.clone()))
    }

    fn recognize_exact(&self, image: &[u8]) -> Result<Option<String>, String> {
        self.exact.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.recognize(image)
    }
}

/// What one step did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OcrProgress {
    /// Images looked at (with text found or not).
    pub recognized: usize,
    /// Whether more are waiting.
    pub more: bool,
}

/// The text as kept: lines trimmed, blank ones dropped, cut to [`OCR_TEXT_MAX_BYTES`] on a
/// character boundary.
pub fn tidy(text: &str) -> String {
    let joined = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let mut end = joined.len().min(OCR_TEXT_MAX_BYTES);
    while !joined.is_char_boundary(end) {
        end -= 1;
    }
    joined[..end].to_owned()
}


/// Recognise up to `max` images: those told to it first (shown again, so their text was
/// scrubbed), then the next page of its walk over the image clips with no text yet
/// (`worker::walk`, named `images`), newest first. Hidden rows are filtered in the walk's query,
/// before its limit: filtered after it, a run of hidden unread images at the head filled every
/// page and nothing behind them was ever read. Each written clip is passed to `updated`, so an
/// open preview shows its text, and told to the embedder.
pub fn ocr_step(
    store: &Store,
    recall: &super::Recall,
    max: usize,
    updated: &dyn Fn(&crate::contracts::Clip),
) -> crate::store::Result<OcrProgress> {
    let recognizer = recall.recognizer.as_ref();
    if !recognizer.available() {
        return Ok(OcrProgress::default());
    }
    let mut ids = recall.take_touched_ocr(max);
    let mut more = false;
    if ids.len() < max {
        let filter = format!(
            "kind = '{}' AND deleted_at IS NULL AND {} AND instr(meta_json, '\"{}\"') = 0",
            ClipKind::Image.as_str(),
            super::NOT_HIDDEN_SQL,
            super::META_OCR_TEXT
        );
        let (walked, walk_more) = super::worker::walk(store, recall, "images", &filter, max - ids.len());
        ids.extend(walked);
        more = walk_more;
    }
    let mut done = 0;
    for id in ids {
        // Still an unread, unhidden image: a touched clip may be neither, and the walk's page
        // may be a moment old.
        match clips::get(store, &id)? {
            Some(clip)
                if clip.kind == ClipKind::Image
                    && !clips::is_secret(&clip)
                    && clip.meta.get(super::META_OCR_TEXT).is_none() => {}
            _ => continue,
        }
        // The gated read: `None` for a hidden clip, or one gone since.
        let image = match crate::ipc::commands::clip_image_bytes(store, &id) {
            Ok(Some((_, bytes))) => bytes,
            Ok(None) => {
                // No image to show, or hidden meanwhile. Marked done only when it is still a
                // live, unhidden clip with no picture to read — `set_derived_meta` refuses the rest.
                let _ = clips::set_derived_meta(store, &id, super::META_OCR_TEXT, Value::String(String::new()));
                continue;
            }
            Err(e) => {
                tracing::warn!("recall: could not read an image to recognise its text: {e}");
                let _ = clips::set_derived_meta(store, &id, super::META_OCR_TEXT, Value::String(String::new()));
                continue;
            }
        };
        let text = if image.len() > OCR_MAX_IMAGE_BYTES {
            String::new()
        } else {
            match recognizer.recognize(&image) {
                Ok(Some(text)) => tidy(&text),
                Ok(None) => String::new(),
                Err(e) => {
                    // Marked done with no text all the same: an image Vision refuses once it
                    // refuses every time, and a step that retried it would never move on.
                    tracing::warn!("recall: text recognition failed: {e}");
                    String::new()
                }
            }
        };
        let found = !text.is_empty();
        if let Some(clip) = clips::set_derived_meta(store, &id, super::META_OCR_TEXT, Value::String(text))? {
            updated(&clip);
            if found {
                recall.touch_for_embedding(&id);
            }
        }
        done += 1;
        super::worker::make_way();
    }
    Ok(OcrProgress { recognized: done, more: more || recall.has_touched_ocr() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::ClipSource;
    use crate::store::clips::{insert, new_id, FlavorBytes, NewClip, NewFlavor};
    use std::sync::Arc;

    fn with(fake: &Arc<FakeRecognizer>) -> crate::recall::Recall {
        crate::recall::Recall::new(
            crate::recall::semantic::SemanticIndex::open_in_memory().unwrap(),
            Arc::new(crate::recall::embed::FakeEmbedder::new()),
            fake.clone(),
        )
    }

    fn image_clip(store: &Store, png: &[u8]) -> String {
        let id = new_id();
        insert(
            store,
            &NewClip {
                id: id.clone(),
                kind: ClipKind::Image,
                hash: format!("h-{id}"),
                preview_text: "PNG image 800×600".into(),
                source: ClipSource { bundle_id: None, app_name: Some("Screenshot".into()) },
                meta: serde_json::json!({ "width": 800, "height": 600 }),
                flavors: vec![NewFlavor { uti: "public.png".into(), bytes: FlavorBytes::Inline(png.to_vec()) }],
                copied_at: "2026-10-27T08:00:00Z".into(),
            },
        )
        .unwrap();
        id
    }

    fn exact(store: &Store, q: &str) -> Vec<String> {
        crate::store::search::search(
            store,
            crate::store::search::SearchMode::Exact,
            q,
            crate::store::search::SortBy::LastCopiedAt,
            10,
        )
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect()
    }

    #[test]
    fn a_screenshot_is_found_by_its_words_once_recognised() {
        let store = Store::open_in_memory().unwrap();
        let id = image_clip(&store, b"png-1");
        let fake = Arc::new(FakeRecognizer::new());
        let recall = with(&fake);
        fake.reads(b"png-1", "INVOICE 4471\n  Total due: 120 AED  \n\n");
        assert!(exact(&store, "invoice 4471").is_empty());

        let seen = std::sync::Mutex::new(Vec::new());
        let p = ocr_step(&store, &recall, 4, &|c| seen.lock().unwrap().push(c.id.clone())).unwrap();
        assert_eq!(p, OcrProgress { recognized: 1, more: false });
        assert_eq!(seen.lock().unwrap().as_slice(), std::slice::from_ref(&id));

        let clip = clips::get(&store, &id).unwrap().unwrap();
        assert_eq!(clip.meta["ocrText"], "INVOICE 4471\nTotal due: 120 AED");
        assert_eq!(clip.meta["width"], 800, "the rest of meta is kept");
        assert_eq!(exact(&store, "invoice 4471"), vec![id.clone()]);
        assert_eq!(exact(&store, "120 aed"), vec![id.clone()]);
        // Still found by its description, and not looked at again.
        assert_eq!(exact(&store, "png image"), vec![id]);
        assert_eq!(ocr_step(&store, &recall, 4, &|_| {}).unwrap().recognized, 0);
        assert_eq!(fake.calls(), 1);
    }

    #[test]
    fn an_image_with_no_text_is_marked_done_and_not_read_again() {
        let store = Store::open_in_memory().unwrap();
        let id = image_clip(&store, b"blank");
        let fake = Arc::new(FakeRecognizer::new());
        let recall = with(&fake);
        assert_eq!(ocr_step(&store, &recall, 4, &|_| {}).unwrap().recognized, 1);
        assert_eq!(clips::get(&store, &id).unwrap().unwrap().meta["ocrText"], "");
        assert_eq!(ocr_step(&store, &recall, 4, &|_| {}).unwrap().recognized, 0);
        assert_eq!(fake.calls(), 1);
    }

    #[test]
    fn a_hidden_image_is_never_read_and_hiding_takes_its_text_out_of_meta_and_the_index() {
        let store = Store::open_in_memory().unwrap();
        let hidden = image_clip(&store, b"vault");
        clips::set_secret(&store, &hidden, true).unwrap();
        let fake = Arc::new(FakeRecognizer::new());
        let recall = with(&fake);
        fake.reads(b"vault", "hunter2");
        assert_eq!(ocr_step(&store, &recall, 4, &|_| {}).unwrap().recognized, 0);
        assert_eq!(fake.calls(), 0, "a hidden clip's picture was handed to the recognizer");

        // Recognised first, hidden after: the text leaves meta and the index with the hide.
        let later = image_clip(&store, b"later");
        fake.reads(b"later", "routing 021000021");
        ocr_step(&store, &recall, 4, &|_| {}).unwrap();
        assert_eq!(exact(&store, "021000021"), vec![later.clone()]);
        clips::set_secret(&store, &later, true).unwrap();
        let clip = clips::get(&store, &later).unwrap().unwrap();
        assert!(clip.meta.get("ocrText").is_none(), "{:?}", clip.meta);
        assert!(exact(&store, "021000021").is_empty());
        // And re-deriving the body (a rename re-indexes) does not bring it back.
        clips::set_label(&store, &later, Some("cheque")).unwrap();
        assert!(exact(&store, "021000021").is_empty());
        assert_eq!(exact(&store, "cheque"), vec![later]);
    }

    #[test]
    fn a_write_after_the_clip_was_hidden_is_refused() {
        let store = Store::open_in_memory().unwrap();
        let id = image_clip(&store, b"x");
        clips::set_secret(&store, &id, true).unwrap();
        assert!(clips::set_derived_meta(&store, &id, "ocrText", Value::String("leak".into())).unwrap().is_none());
        assert!(clips::get(&store, &id).unwrap().unwrap().meta.get("ocrText").is_none());
    }

    #[test]
    fn hidden_unread_images_at_the_head_do_not_stall_the_rest() {
        // Eight hidden images, newest, none read: a step that picked its candidates before
        // dropping the hidden ones found nothing to do, every step, and never reached the
        // visible image behind them.
        let store = Store::open_in_memory().unwrap();
        let visible = image_clip(&store, b"visible");
        for i in 0..8 {
            let hidden = image_clip(&store, format!("hidden-{i}").as_bytes());
            clips::set_secret(&store, &hidden, true).unwrap();
        }
        let fake = Arc::new(FakeRecognizer::new());
        let recall = with(&fake);
        fake.reads(b"visible", "the words behind the hidden ones");
        let p = ocr_step(&store, &recall, 1, &|_| {}).unwrap();
        assert_eq!(p.recognized, 1, "{p:?}");
        assert_eq!(clips::get(&store, &visible).unwrap().unwrap().meta["ocrText"], "the words behind the hidden ones");
    }

    #[test]
    fn without_a_recognizer_nothing_is_read() {
        let store = Store::open_in_memory().unwrap();
        image_clip(&store, b"x");
        let recall = crate::recall::Recall::new(
            crate::recall::semantic::SemanticIndex::open_in_memory().unwrap(),
            Arc::new(crate::recall::embed::FakeEmbedder::new()),
            Arc::new(NoRecognizer),
        );
        assert_eq!(ocr_step(&store, &recall, 4, &|_| {}).unwrap(), OcrProgress::default());
    }

    #[test]
    fn tidy_caps_on_a_character_boundary() {
        let long = "é".repeat(OCR_TEXT_MAX_BYTES);
        let t = tidy(&long);
        assert!(t.len() <= OCR_TEXT_MAX_BYTES && t.chars().all(|c| c == 'é'));
    }
}
