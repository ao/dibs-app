//! The → panel's table verbs.
//!
//! | Id | What it does |
//! |---|---|
//! | `structure.pasteAs` | Opens the "Paste table as…" preview: every format, ↵ pastes. |
//! | `structure.paste{Markdown,Csv,Tsv,Json}` | The same preview, on that format. |
//! | `structure.copy{Markdown,Csv,Tsv,Json,JsonStrings,Aligned}` | The converted table as a new clip. |
//! | `structure.fromImage` | Reads a picture of a table into a Markdown table clip. |
//! | `ai.structure` | Asks the user's model, when no reader could settle the table. |
//!
//! ## Why "Paste as" opens a preview rather than pasting
//!
//! A conversion is a guess about what the user copied — which row is the header, where a
//! column ends, whether `02134` is a number — and a paste is the one action that sends the
//! guess somewhere the user cannot take it back from inside Dibs. So the paste verbs
//! name a view (`ActionResult::Reveal`, `structure` or `structure:<format>`), the panel
//! shows the converted text, and ↵ there pastes through `paste_structure`, which converts
//! again in Rust from the clip itself: the webview never hands Rust text to paste.
//!
//! ## What every verb refuses
//!
//! A hidden clip, always. The provenance gate also refuses its output, but a control that cannot
//! work must not be drawn. A clip whose detection does not call a table is refused too, judged on its preview (4 KiB; the last line is
//! forgiven when the preview is cut). That judgement is cached per clip, because the
//! panel asks all twelve verbs about the same clip at once.

use super::detect::{self, MAYBE};
use super::{ai, convert, image, markdown, table_for, Format, TextRecognizer};
use crate::actions::save::ImageReader;
use crate::actions::{carries_text, Action, ActionContext, ActionError, Result};
use crate::contracts::{ActionKind, ActionResult, Clip, ClipKind, ToastVariant};
use async_trait::async_trait;
use std::sync::{Arc, Mutex};

/// A clip's `public.html` flavour by clip id, as text; `None` when it has none, or is
/// hidden or gone. A function rather than a `Store`, as `save::ImageReader` is, so the
/// gated read stays in `ipc::commands`.
pub type HtmlReader = Arc<dyn Fn(&str) -> std::result::Result<Option<String>, String> + Send + Sync>;

/// What the verbs are built with. Everything but `html` is optional: without an asker
/// there is no `ai.structure`, and without a recogniser and an image reader there is no
/// `structure.fromImage`.
pub struct Deps {
    pub html: HtmlReader,
    pub asker: Option<Arc<dyn ai::TableAsker>>,
    pub recognizer: Option<Arc<dyn TextRecognizer>>,
    pub image: Option<ImageReader>,
}

impl Deps {
    /// The text verbs alone — no HTML flavour, no model, no recogniser.
    pub fn text_only() -> Deps {
        Deps {
            html: Arc::new(|_| Ok(None)),
            asker: None,
            recognizer: None,
            image: None,
        }
    }
}

/// The family.
pub fn all(deps: Deps) -> Vec<Arc<dyn Action>> {
    let verdicts = Arc::new(Verdicts::default());
    let mut verbs: Vec<Arc<dyn Action>> = vec![Arc::new(PasteAs {
        format: None,
        verdicts: verdicts.clone(),
    })];
    for format in [Format::Markdown, Format::Csv, Format::Tsv, Format::Json] {
        verbs.push(Arc::new(PasteAs {
            format: Some(format),
            verdicts: verdicts.clone(),
        }));
    }
    for format in Format::ALL {
        verbs.push(Arc::new(CopyAs {
            format,
            html: deps.html.clone(),
            verdicts: verdicts.clone(),
        }));
    }
    if let (Some(recognizer), Some(read)) = (deps.recognizer, deps.image) {
        verbs.push(Arc::new(FromImage { recognizer, read }));
    }
    if let Some(asker) = deps.asker {
        verbs.push(Arc::new(AskAi { asker, verdicts }));
    }
    verbs
}

/// The view a paste verb names: `structure`, or `structure:<format>` to open on one.
pub fn view_name(format: Option<Format>) -> String {
    match format {
        None => "structure".to_owned(),
        Some(f) => format!("structure:{}", f.as_str()),
    }
}

// ─── The judgement, cached ───────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq)]
struct Verdict {
    /// Detection offers a table.
    table: bool,
    /// How strongly the text suggests a table no reader settled.
    hint: f32,
}

/// The last clip judged. One entry is enough: the panel asks about one clip at a time,
/// and asks every verb about it in one pass.
#[derive(Default)]
struct Verdicts {
    last: Mutex<Option<(String, String, Verdict)>>,
}

impl Verdicts {
    fn of(&self, clip: &Clip) -> Verdict {
        if let Some((id, hash, verdict)) = self.last.lock().unwrap().as_ref() {
            if *id == clip.id && *hash == clip.hash {
                return *verdict;
            }
        }
        let partial = preview_is_partial(clip);
        let best = detect::best(&clip.preview_text, partial).map_or(0.0, |d| d.confidence);
        let verdict = Verdict {
            table: detect::offered(best),
            hint: if detect::offered(best) {
                best
            } else {
                detect::hint(&clip.preview_text, partial)
            },
        };
        *self.last.lock().unwrap() = Some((clip.id.clone(), clip.hash.clone(), verdict));
        verdict
    }
}

/// Whether the clip's preview is the start of a longer text. The preview is an exact
/// prefix of the plain text (`capture::pipeline::preview_text`), so it is partial exactly
/// when the plain flavour is longer — the rule `format.ts`'s `previewIsPartial` uses.
fn preview_is_partial(clip: &Clip) -> bool {
    clip.flavors
        .iter()
        .find(|f| f.uti == crate::capture::classify::UTI_TEXT)
        .is_some_and(|f| f.byte_size > clip.preview_text.len() as u64)
}

/// The rule every table verb shares: text, not hidden, and a table.
fn offers_table(clip: &Clip, verdicts: &Verdicts) -> bool {
    carries_text(clip.kind) && !crate::store::clips::is_secret(clip) && verdicts.of(clip).table
}

/// The kinds a table arrives as, for ranking's type affinity.
const TABLE_KINDS: &[ClipKind] = &[ClipKind::Text, ClipKind::Code, ClipKind::Html, ClipKind::Rtf, ClipKind::Json];

fn missing_clip(id: &str) -> ActionError {
    ActionError::MissingNoun {
        id: id.to_owned(),
        needs: "a selected clip",
    }
}

// ─── Paste as ────────────────────────────────────────────────────────────────

/// `structure.pasteAs` and `structure.paste<Format>`.
struct PasteAs {
    format: Option<Format>,
    verdicts: Arc<Verdicts>,
}

#[async_trait]
impl Action for PasteAs {
    fn id(&self) -> &str {
        match self.format {
            None => "structure.pasteAs",
            Some(Format::Markdown) => "structure.pasteMarkdown",
            Some(Format::Csv) => "structure.pasteCsv",
            Some(Format::Tsv) => "structure.pasteTsv",
            Some(Format::Json) => "structure.pasteJson",
            Some(Format::JsonStrings) => "structure.pasteJsonStrings",
            Some(Format::Aligned) => "structure.pasteAligned",
        }
    }

    fn title(&self) -> &str {
        match self.format {
            None => "Paste table as…",
            Some(Format::Markdown) => "Paste as Markdown table",
            Some(Format::Csv) => "Paste as CSV",
            Some(Format::Tsv) => "Paste as TSV",
            Some(Format::Json) => "Paste as JSON",
            Some(Format::JsonStrings) => "Paste as JSON, all values as text",
            Some(Format::Aligned) => "Paste as aligned columns",
        }
    }

    fn keywords(&self) -> Vec<&str> {
        let mut words = vec!["paste as", "table", "convert", "structure"];
        words.extend(format_keywords(self.format));
        words
    }

    fn kind(&self) -> ActionKind {
        ActionKind::Clip
    }

    fn applies_to(&self, clip: &Clip) -> bool {
        offers_table(clip, &self.verdicts)
    }

    fn preferred_kinds(&self) -> &[ClipKind] {
        TABLE_KINDS
    }

    async fn run(&self, ctx: &ActionContext) -> Result<ActionResult> {
        ctx.clip().ok_or_else(|| missing_clip(self.id()))?;
        Ok(ActionResult::Reveal {
            view: view_name(self.format),
        })
    }
}

fn format_keywords(format: Option<Format>) -> &'static [&'static str] {
    match format {
        None => &["format", "as"],
        Some(Format::Markdown) => &["markdown", "md", "gfm", "obsidian"],
        Some(Format::Csv) => &["csv", "comma", "spreadsheet", "export"],
        Some(Format::Tsv) => &["tsv", "tab", "excel", "sheets", "numbers", "spreadsheet"],
        Some(Format::Json) => &["json", "array", "objects", "export"],
        Some(Format::JsonStrings) => &["json", "strings", "text"],
        Some(Format::Aligned) => &["aligned", "columns", "fixed width", "monospace", "plain"],
    }
}

// ─── Copy as ─────────────────────────────────────────────────────────────────

/// `structure.copy<Format>`: the converted table as a new clip.
struct CopyAs {
    format: Format,
    html: HtmlReader,
    verdicts: Arc<Verdicts>,
}

#[async_trait]
impl Action for CopyAs {
    fn id(&self) -> &str {
        match self.format {
            Format::Markdown => "structure.copyMarkdown",
            Format::Csv => "structure.copyCsv",
            Format::Tsv => "structure.copyTsv",
            Format::Json => "structure.copyJson",
            Format::JsonStrings => "structure.copyJsonStrings",
            Format::Aligned => "structure.copyAligned",
        }
    }

    fn title(&self) -> &str {
        match self.format {
            Format::Markdown => "Copy as Markdown table",
            Format::Csv => "Copy as CSV",
            Format::Tsv => "Copy as TSV",
            Format::Json => "Copy as JSON",
            Format::JsonStrings => "Copy as JSON, all values as text",
            Format::Aligned => "Copy as aligned columns",
        }
    }

    fn keywords(&self) -> Vec<&str> {
        let mut words = vec!["copy as", "table", "convert"];
        words.extend(format_keywords(Some(self.format)));
        words
    }

    fn kind(&self) -> ActionKind {
        ActionKind::Clip
    }

    fn applies_to(&self, clip: &Clip) -> bool {
        offers_table(clip, &self.verdicts)
    }

    fn preferred_kinds(&self) -> &[ClipKind] {
        TABLE_KINDS
    }

    async fn run(&self, ctx: &ActionContext) -> Result<ActionResult> {
        let clip = ctx.clip().ok_or_else(|| missing_clip(self.id()))?;
        let html = read_html(&self.html, &clip.id).await?;
        let text = ctx.text().to_owned();
        let format = self.format;
        // Up to 8 MB of parsing and writing: on a blocking thread, never the executor's.
        tokio::task::spawn_blocking(move || {
            let found = table_for(&text, html.as_deref())?;
            Ok(ActionResult::NewClip {
                text: convert(&found.table, format),
            })
        })
        .await
        .map_err(|_| ActionError::Failed("the conversion stopped unexpectedly".to_owned()))?
    }
}

/// The clip's HTML flavour, read off the executor.
async fn read_html(read: &HtmlReader, clip_id: &str) -> Result<Option<String>> {
    let read = read.clone();
    let id = clip_id.to_owned();
    tokio::task::spawn_blocking(move || read(&id))
        .await
        .map_err(|_| ActionError::Failed("reading the clip stopped unexpectedly".to_owned()))?
        .map_err(ActionError::Failed)
}

// ─── From an image ───────────────────────────────────────────────────────────

/// `structure.fromImage`: a picture of a table, read into a Markdown table clip — which
/// the text verbs then convert to anything else.
struct FromImage {
    recognizer: Arc<dyn TextRecognizer>,
    read: ImageReader,
}

const FROM_IMAGE: &str = "structure.fromImage";

#[async_trait]
impl Action for FromImage {
    fn id(&self) -> &str {
        FROM_IMAGE
    }

    fn title(&self) -> &str {
        "Copy table from image"
    }

    fn keywords(&self) -> Vec<&str> {
        vec!["table", "ocr", "screenshot", "extract", "read", "text", "markdown", "convert"]
    }

    fn kind(&self) -> ActionKind {
        ActionKind::Clip
    }

    fn applies_to(&self, clip: &Clip) -> bool {
        // As `image.save`: not hidden, and an image the gated read can hand out — within the bound
        // the text verbs read to (`recall::image_text::readable_picture`), so a picture too large to
        // read is not offered a verb that would only refuse.
        !crate::store::clips::is_secret(clip) && crate::recall::image_text::readable_picture(clip).is_some()
    }

    fn preferred_kinds(&self) -> &[ClipKind] {
        &[ClipKind::Image]
    }

    async fn run(&self, ctx: &ActionContext) -> Result<ActionResult> {
        let clip = ctx.clip().ok_or_else(|| missing_clip(FROM_IMAGE))?;
        // Before a byte is read, as the text verbs bound it: the read below hands over the whole
        // picture, and a picture this large is not a screen.
        let shown = crate::capture::rebuild::image_to_show(&clip.flavors, crate::ipc::commands::shown_image_uti);
        if shown.is_some_and(|flavour| flavour.byte_size > crate::recall::ocr::OCR_MAX_IMAGE_BYTES as u64) {
            return Err(ActionError::Failed(crate::recall::image_text::too_large()));
        }
        let (read, recognizer, id) = (self.read.clone(), self.recognizer.clone(), clip.id.clone());
        // A database read and a recognition pass — hundreds of milliseconds on a big
        // screenshot — on a blocking thread.
        let lines = tokio::task::spawn_blocking(move || {
            let Some((_, bytes)) = read(&id).map_err(ActionError::Failed)? else {
                return Err(ActionError::Failed("that clip has no image to read".to_owned()));
            };
            recognizer
                .recognize(&bytes)
                .map_err(|e| ActionError::Failed(format!("could not read the image: {e}")))
        })
        .await
        .map_err(|_| ActionError::Failed("reading the image stopped unexpectedly".to_owned()))??;

        match image::reconstruct(&lines).filter(|found| detect::offered(found.confidence)) {
            Some(found) => Ok(ActionResult::NewClip {
                text: markdown::write(&found.table),
            }),
            None => Ok(ActionResult::Toast {
                message: "No table found in this image.".to_owned(),
                variant: ToastVariant::Info,
            }),
        }
    }
}

// ─── Ask AI ──────────────────────────────────────────────────────────────────

/// `ai.structure`: the model, for what no reader could settle.
struct AskAi {
    asker: Arc<dyn ai::TableAsker>,
    verdicts: Arc<Verdicts>,
}

const ASK_AI: &str = "ai.structure";

#[async_trait]
impl Action for AskAi {
    fn id(&self) -> &str {
        ASK_AI
    }

    fn title(&self) -> &str {
        "Ask AI to structure this as a table"
    }

    fn keywords(&self) -> Vec<&str> {
        vec!["ai", "table", "structure", "convert", "markdown", "columns", "parse"]
    }

    fn kind(&self) -> ActionKind {
        ActionKind::Clip
    }

    /// Only where parsing left a doubt: some structure ([`MAYBE`]), but no table it could
    /// offer. On a clip that already reads as a table the deterministic verbs are the
    /// answer, and on prose there is nothing to structure.
    fn applies_to(&self, clip: &Clip) -> bool {
        if !carries_text(clip.kind) || crate::store::clips::is_secret(clip) {
            return false;
        }
        // Nor a clip whose secrecy is uncertain: this verb sends it to a model (review I4).
        if crate::capture::secrecy::clip_is_uncertain(clip) {
            return false;
        }
        let verdict = self.verdicts.of(clip);
        !verdict.table && verdict.hint >= MAYBE
    }

    fn preferred_kinds(&self) -> &[ClipKind] {
        &[ClipKind::Text]
    }

    async fn run(&self, ctx: &ActionContext) -> Result<ActionResult> {
        let clip = ctx.clip().ok_or_else(|| missing_clip(ASK_AI))?;
        let text = ctx.text();
        if text.len() > ai::MAX_PROMPT_BYTES {
            return Err(ActionError::Input(format!(
                "This clip is too long to send to the model — over {} KB. Copy just the part \
                 that is a table.",
                ai::MAX_PROMPT_BYTES / 1024
            )));
        }
        let answer = self
            .asker
            .ask(ai::SYSTEM, &ai::prompt(text), &clip.id)
            .await
            .map_err(ActionError::Failed)?;
        let table = ai::validate(&answer, text).map_err(ActionError::Input)?;
        Ok(ActionResult::NewClip {
            text: markdown::write(&table),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::structure::image::fixtures;
    use crate::actions::test_support::block_on;
    use crate::actions::{run_checked, Grants};
    use crate::contracts::ClipFlavor;
    use serde_json::json;

    /// A clip whose preview is the whole text — unlike `actions::testing::clip`, which
    /// keeps 64 characters.
    fn clip(kind: ClipKind, text: &str) -> Clip {
        let mut clip = crate::actions::test_support::clip(kind, text);
        clip.preview_text = text.to_owned();
        clip.id = format!("clip-{:x}", text.len() * 31 + text.bytes().map(usize::from).sum::<usize>());
        clip.hash = clip.id.clone();
        clip
    }

    fn ctx(clip: Clip, text: &str) -> ActionContext {
        ActionContext::for_clip(clip, text).with_grants(Grants::none())
    }

    fn verb(verbs: &[Arc<dyn Action>], id: &str) -> Arc<dyn Action> {
        verbs.iter().find(|v| v.id() == id).cloned().unwrap_or_else(|| panic!("no {id}"))
    }

    const SHEET: &str = "Name\tAge\nAnn\t30\nBob\t41";

    #[test]
    fn the_text_family_is_eleven_verbs_with_namespaced_unique_ids() {
        let verbs = all(Deps::text_only());
        let mut ids: Vec<&str> = verbs.iter().map(|v| v.id()).collect();
        assert_eq!(ids.len(), 11);
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 11);
        assert!(ids.iter().all(|id| id.starts_with("structure.")));
        // None needs a permission: a conversion reads a string and returns one.
        assert!(verbs.iter().all(|v| v.needs().is_empty()));
    }

    #[test]
    fn the_verbs_apply_to_a_table_and_never_to_prose_an_image_or_a_hidden_clip() {
        let verbs = all(Deps::text_only());
        let table = clip(ClipKind::Text, SHEET);
        let prose = clip(ClipKind::Text, "Hello, world.\nHow are you, today?");
        let picture = clip(ClipKind::Image, "PNG image 800×600");
        let mut hidden = clip(ClipKind::Text, SHEET);
        hidden.meta = json!({ "secret": true });
        hidden.hash = "other".into();
        for v in &verbs {
            assert!(v.applies_to(&table), "{} on a table", v.id());
            assert!(!v.applies_to(&prose), "{} on prose", v.id());
            assert!(!v.applies_to(&picture), "{} on an image", v.id());
            assert!(!v.applies_to(&hidden), "{} on a hidden clip", v.id());
        }
    }

    #[test]
    fn a_preview_cut_mid_row_still_offers_the_verbs() {
        let mut text = String::from("id,name\n");
        for i in 0..600 {
            text.push_str(&format!("{i},name {i}\n"));
        }
        let mut c = clip(ClipKind::Text, &text);
        c.preview_text = text[..4096].to_owned();
        c.flavors = vec![ClipFlavor {
            uti: "public.utf8-plain-text".into(),
            byte_size: text.len() as u64,
            inline: true,
        }];
        assert!(all(Deps::text_only())[0].applies_to(&c));
    }

    #[test]
    fn copy_as_converts_the_full_text_into_a_new_clip() {
        let verbs = all(Deps::text_only());
        let c = clip(ClipKind::Text, SHEET);
        let result = block_on(run_checked(verb(&verbs, "structure.copyCsv").as_ref(), &ctx(c.clone(), SHEET))).unwrap();
        assert_eq!(result, ActionResult::NewClip { text: "Name,Age\nAnn,30\nBob,41".into() });
        let result = block_on(run_checked(verb(&verbs, "structure.copyJson").as_ref(), &ctx(c, SHEET))).unwrap();
        let ActionResult::NewClip { text } = result else { panic!() };
        assert!(text.contains("\"Age\": 41"), "{text}");
    }

    #[test]
    fn copy_as_prefers_the_html_flavour_when_it_holds_the_table_better() {
        let html: HtmlReader = Arc::new(|_| {
            Ok(Some(
                "<table><tr><td>Name</td><td>Age</td></tr><tr><td>Ann</td><td>30<br>(approx.)</td></tr><tr><td>Bob</td><td>41</td></tr></table>".to_owned(),
            ))
        });
        let verbs = all(Deps { html, ..Deps::text_only() });
        let c = clip(ClipKind::Html, SHEET);
        let result = block_on(run_checked(verb(&verbs, "structure.copyMarkdown").as_ref(), &ctx(c, SHEET))).unwrap();
        let ActionResult::NewClip { text } = result else { panic!() };
        assert!(text.contains("30<br>(approx.)"), "{text}");
    }

    #[test]
    fn paste_verbs_name_the_preview_view_for_their_format() {
        let verbs = all(Deps::text_only());
        let c = clip(ClipKind::Text, SHEET);
        for (id, view) in [
            ("structure.pasteAs", "structure"),
            ("structure.pasteMarkdown", "structure:markdown"),
            ("structure.pasteCsv", "structure:csv"),
            ("structure.pasteTsv", "structure:tsv"),
            ("structure.pasteJson", "structure:json"),
        ] {
            let result = block_on(run_checked(verb(&verbs, id).as_ref(), &ctx(c.clone(), SHEET))).unwrap();
            assert_eq!(result, ActionResult::Reveal { view: view.into() }, "{id}");
        }
    }

    #[test]
    fn no_verb_replaces_the_clip_it_was_run_on() {
        let verbs = all(Deps::text_only());
        let c = clip(ClipKind::Text, SHEET);
        for v in &verbs {
            let result = block_on(run_checked(v.as_ref(), &ctx(c.clone(), SHEET))).unwrap();
            assert!(!matches!(result, ActionResult::ReplaceClip { .. }), "{}", v.id());
        }
    }

    #[test]
    fn a_hidden_clip_is_refused_even_by_id() {
        let verbs = all(Deps::text_only());
        let mut hidden = clip(ClipKind::Text, SHEET);
        hidden.meta = json!({ "secret": true });
        let err = block_on(run_checked(verb(&verbs, "structure.copyCsv").as_ref(), &ctx(hidden, SHEET))).unwrap_err();
        assert!(matches!(err, ActionError::NotApplicable { .. }), "{err:?}");
    }

    fn image_clip() -> Clip {
        let mut c = clip(ClipKind::Image, "PNG image 600×200");
        c.flavors = vec![ClipFlavor {
            uti: "public.png".into(),
            byte_size: 4,
            inline: true,
        }];
        c
    }

    fn image_deps(lines: Vec<crate::actions::structure::RecognizedLine>) -> Deps {
        Deps {
            recognizer: Some(Arc::new(crate::actions::structure::FakeRecognizer { lines })),
            image: Some(Arc::new(|_| Ok(Some(("public.png".to_owned(), b"\x89PNG".to_vec()))))),
            ..Deps::text_only()
        }
    }

    #[test]
    fn a_picture_of_a_table_becomes_a_markdown_table_clip() {
        let verbs = all(image_deps(fixtures::spreadsheet()));
        let from_image = verb(&verbs, "structure.fromImage");
        let c = image_clip();
        assert!(from_image.applies_to(&c));
        assert!(!from_image.applies_to(&clip(ClipKind::Text, SHEET)));
        let result = block_on(run_checked(from_image.as_ref(), &ctx(c, ""))).unwrap();
        let ActionResult::NewClip { text } = result else { panic!("{result:?}") };
        assert!(text.starts_with("| Name"), "{text}");
        assert!(text.contains("| 山田 太郎"), "{text}");
        // And that clip is a table the text verbs read.
        assert_eq!(table_for(&text, None).unwrap().table.width(), 4);
    }

    #[test]
    fn a_picture_without_a_table_says_so() {
        let verbs = all(image_deps(fixtures::paragraph()));
        let result = block_on(run_checked(verb(&verbs, "structure.fromImage").as_ref(), &ctx(image_clip(), ""))).unwrap();
        assert!(matches!(result, ActionResult::Toast { .. }), "{result:?}");
    }

    /// The re-check of img-text (#7): the text verbs' bound, here too — not offered on a picture
    /// over it, and, run anyway, refused before a byte is read, saying why.
    #[test]
    fn a_picture_over_the_bound_is_neither_offered_nor_read_for_a_table() {
        let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = reads.clone();
        let deps = Deps {
            recognizer: Some(Arc::new(crate::actions::structure::FakeRecognizer { lines: fixtures::spreadsheet() })),
            image: Some(Arc::new(move |_: &str| {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(Some(("public.png".to_owned(), b"\x89PNG".to_vec())))
            })),
            ..Deps::text_only()
        };
        let verbs = all(deps);
        let from_image = verb(&verbs, "structure.fromImage");
        let mut big = image_clip();
        big.flavors[0].byte_size = crate::recall::ocr::OCR_MAX_IMAGE_BYTES as u64;
        assert!(from_image.applies_to(&big), "the control: at the bound, offered");
        big.flavors[0].byte_size += 1;
        assert!(!from_image.applies_to(&big));
        let refused = block_on(from_image.run(&ctx(big, ""))).unwrap_err().to_string();
        assert!(refused.contains("too large to read text in"), "{refused}");
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 0, "the picture was read");
    }

    #[test]
    fn no_recogniser_means_no_image_verb() {
        assert!(all(Deps::text_only()).iter().all(|v| v.id() != "structure.fromImage"));
    }

    const LOOSE: &str = "Ann - 30 - Oslo\nBob - 41 - Rome\nChloé - 25 - Lima";

    #[test]
    fn ask_ai_is_offered_only_where_parsing_left_a_doubt() {
        let asker = Arc::new(ai::ScriptedAsker::answering(""));
        let verbs = all(Deps { asker: Some(asker), ..Deps::text_only() });
        let ask = verb(&verbs, "ai.structure");
        assert!(ask.applies_to(&clip(ClipKind::Text, LOOSE)), "structure no reader settles");
        assert!(!ask.applies_to(&clip(ClipKind::Text, SHEET)), "a table the readers settle");
        assert!(!ask.applies_to(&clip(ClipKind::Text, "Just a sentence, really.\nAnd another.")), "prose");
        let mut hidden = clip(ClipKind::Text, LOOSE);
        hidden.meta = json!({ "secret": true });
        hidden.hash = "h".into();
        assert!(!ask.applies_to(&hidden), "a hidden clip is never sent");
    }

    /// Review I4: nor is a clip copied from a password manager, or one its app marked concealed.
    #[test]
    fn ask_ai_is_never_offered_on_a_clip_whose_secrecy_is_uncertain() {
        let asker = Arc::new(ai::ScriptedAsker::answering(""));
        let verbs = all(Deps { asker: Some(asker), ..Deps::text_only() });
        let ask = verb(&verbs, "ai.structure");
        let mut marked = clip(ClipKind::Text, LOOSE);
        marked.meta = json!({ "markedConcealed": true });
        assert!(!ask.applies_to(&marked), "a marked clip is never sent");
        let mut manager = clip(ClipKind::Text, LOOSE);
        manager.source.bundle_id = Some("com.bitwarden.desktop".into());
        assert!(!ask.applies_to(&manager), "a password manager's clip is never sent");
    }

    #[test]
    fn ask_ai_sends_the_clip_once_and_keeps_only_a_grounded_table() {
        let answer = "| Name | Age | City |\n|---|---|---|\n| Ann | 30 | Oslo |\n| Bob | 41 | Rome |\n| Chloé | 25 | Lima |";
        let asker = Arc::new(ai::ScriptedAsker::answering(answer));
        let verbs = all(Deps { asker: Some(asker.clone()), ..Deps::text_only() });
        let result = block_on(run_checked(verb(&verbs, "ai.structure").as_ref(), &ctx(clip(ClipKind::Text, LOOSE), LOOSE))).unwrap();
        let ActionResult::NewClip { text } = result else { panic!() };
        assert!(text.contains("| Chloé |  25 | Lima |"), "{text}");
        let asked = asker.asked.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].0, ai::SYSTEM);
        assert!(asked[0].1.contains(LOOSE));
    }

    #[test]
    fn ask_ai_refuses_an_invented_table_and_a_clip_too_long_to_send() {
        let answer = "| Name | Age |\n|---|---|\n| Zed | 99 |\n| Yan | 88 |";
        let verbs = all(Deps {
            asker: Some(Arc::new(ai::ScriptedAsker::answering(answer))),
            ..Deps::text_only()
        });
        let ask = verb(&verbs, "ai.structure");
        let err = block_on(run_checked(ask.as_ref(), &ctx(clip(ClipKind::Text, LOOSE), LOOSE))).unwrap_err();
        assert!(err.to_string().contains("not in the clip"), "{err}");

        let long = format!("{LOOSE}\n{}", "x - y - z\n".repeat(4_000));
        let c = clip(ClipKind::Text, &long[..LOOSE.len()]);
        let err = block_on(run_checked(ask.as_ref(), &ctx(c, &long))).unwrap_err();
        assert!(matches!(err, ActionError::Input(_)), "{err:?}");
    }

    #[test]
    fn the_judgement_is_cached_per_clip_and_refreshed_when_the_clip_changes() {
        let verdicts = Verdicts::default();
        let mut c = clip(ClipKind::Text, SHEET);
        assert!(verdicts.of(&c).table);
        c.preview_text = "not a table".into();
        assert!(verdicts.of(&c).table, "same id and hash: cached");
        c.hash = "changed".into();
        assert!(!verdicts.of(&c).table, "a new hash is judged again");
    }
}
