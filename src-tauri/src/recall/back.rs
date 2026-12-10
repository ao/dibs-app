//! "Take me back" for one clip: the link that reopens its page at the text, the quote that cites
//! it, and the two ⌘K verbs that offer them.
//!
//! | Verb | Key | Does |
//! |---|---|---|
//! | `recall.openSource` — *Open where I copied this* | ⌘O (`hotkey.openSource`, in the panel only) | opens `page#:~:text=…` in the browser |
//! | `recall.pasteQuote` — *Paste as quote with link* | ⌘K → | pastes `> text` and `— [host](link)` where you were typing |
//!
//! Both refuse a hidden clip ([`super::source::of_clip`] is `None` for one), so neither a page
//! address nor a hidden clip's text can leave through them.

use super::{fragment, source};
use crate::actions::{Action, ActionContext, ActionError, Result as ActionRunResult};
use crate::contracts::{ActionKind, ActionResult, Clip, ClipKind};
use crate::platform::Bundles;
use crate::store::{clips, Store};
use async_trait::async_trait;
use std::sync::Arc;

/// What a clip with no page says, wherever it is asked for one.
pub const NO_PAGE: &str = "This clip has no page to go back to. Dibs keeps the page for copies \
     from Chrome, Edge, Brave, Arc and Safari, and never for a hidden clip.";

/// The clip's page, opened at its text — for ⌘O.
pub fn link_for(store: &Store, clip_id: &str) -> Result<String, String> {
    let clip = clips::get(store, clip_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "That clip is gone.".to_owned())?;
    let url = source::of_clip(&clip).ok_or_else(|| NO_PAGE.to_owned())?;
    let text = text_of(store, &clip);
    Ok(fragment::link(&url, &text))
}

/// The clip as a Markdown quote that links back to where it was copied.
pub fn quote_for(store: &Store, clip_id: &str) -> Result<String, String> {
    let clip = clips::get(store, clip_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "That clip is gone.".to_owned())?;
    let url = source::of_clip(&clip).ok_or_else(|| NO_PAGE.to_owned())?;
    let text = text_of(store, &clip);
    if text.trim().is_empty() {
        return Err("That clip has no text to quote.".to_owned());
    }
    Ok(fragment::quote_markdown(&text, &url))
}

/// The text a link searches for and a quote quotes: the clip's plain text, or none for one that
/// is not text (an image's link is the page itself).
fn text_of(store: &Store, clip: &Clip) -> String {
    if matches!(clip.kind, ClipKind::Image | ClipKind::File) {
        return String::new();
    }
    clips::plain_text_head(store, &clip.id)
        .ok()
        .flatten()
        .unwrap_or_else(|| clip.preview_text.clone())
}

/// Whether a clip has a page to go back to.
fn has_page(clip: &Clip) -> bool {
    source::of_clip(clip).is_some()
}

/// *Open where I copied this* and *Paste as quote with link*, as ⌘K verbs.
pub fn actions(bundles: Arc<dyn Bundles>) -> Vec<Arc<dyn Action>> {
    vec![Arc::new(OpenSource { bundles }), Arc::new(PasteQuote)]
}

struct OpenSource {
    bundles: Arc<dyn Bundles>,
}

#[async_trait]
impl Action for OpenSource {
    fn id(&self) -> &str {
        "recall.openSource"
    }
    fn title(&self) -> &str {
        "Open where I copied this"
    }
    fn keywords(&self) -> Vec<&str> {
        vec!["take me back", "source", "page", "origin", "website", "where", "back", "browser"]
    }
    fn icon(&self) -> Option<&str> {
        Some("↩")
    }
    fn kind(&self) -> ActionKind {
        ActionKind::Clip
    }
    fn applies_to(&self, clip: &Clip) -> bool {
        has_page(clip)
    }
    async fn run(&self, ctx: &ActionContext) -> ActionRunResult<ActionResult> {
        let clip = ctx.clip().ok_or(ActionError::MissingNoun { id: self.id().to_owned(), needs: "a selected clip" })?;
        let url = source::of_clip(clip).ok_or_else(|| ActionError::Input(NO_PAGE.to_owned()))?;
        let text = if matches!(clip.kind, ClipKind::Image | ClipKind::File) { "" } else { ctx.text() };
        self.bundles
            .open_url(&fragment::link(&url, text))
            .map_err(|e| ActionError::Failed(e.to_string()))?;
        Ok(ActionResult::Close)
    }
}

struct PasteQuote;

/// The view the panel turns into a paste of the quote (`ClipboardSurface`'s `reveal`): a verb
/// cannot press ⌘V itself — that is `paste_clip`'s machinery, on the main thread — so it names
/// what it wants done, as `"image"` and `"ask"` do.
pub const PASTE_QUOTE_VIEW: &str = "pasteQuote";

#[async_trait]
impl Action for PasteQuote {
    fn id(&self) -> &str {
        "recall.pasteQuote"
    }
    fn title(&self) -> &str {
        "Paste as quote with link"
    }
    fn keywords(&self) -> Vec<&str> {
        vec!["quote", "cite", "citation", "markdown", "blockquote", "link", "source"]
    }
    fn icon(&self) -> Option<&str> {
        Some("❝")
    }
    fn kind(&self) -> ActionKind {
        ActionKind::Clip
    }
    fn applies_to(&self, clip: &Clip) -> bool {
        has_page(clip) && !matches!(clip.kind, ClipKind::Image | ClipKind::File)
    }
    async fn run(&self, ctx: &ActionContext) -> ActionRunResult<ActionResult> {
        let clip = ctx.clip().ok_or(ActionError::MissingNoun { id: self.id().to_owned(), needs: "a selected clip" })?;
        if source::of_clip(clip).is_none() {
            return Err(ActionError::Input(NO_PAGE.to_owned()));
        }
        Ok(ActionResult::Reveal { view: PASTE_QUOTE_VIEW.to_owned() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::ClipSource;
    use crate::platform::fake::FakeBundles;
    use crate::store::clips::{insert, new_id, FlavorBytes, NewClip, NewFlavor};

    fn clip_with_page(store: &Store, text: &str, page: Option<&str>) -> String {
        let id = new_id();
        let meta = match page {
            Some(url) => serde_json::json!({ "sourceUrl": url }),
            None => serde_json::json!({}),
        };
        insert(
            store,
            &NewClip {
                id: id.clone(),
                kind: ClipKind::Text,
                hash: format!("h-{id}"),
                preview_text: text.into(),
                source: ClipSource { bundle_id: Some("com.google.Chrome".into()), app_name: Some("Google Chrome".into()) },
                meta,
                flavors: vec![NewFlavor {
                    uti: crate::capture::classify::UTI_TEXT.into(),
                    bytes: FlavorBytes::Inline(text.as_bytes().to_vec()),
                }],
                copied_at: "2026-10-27T08:00:00Z".into(),
            },
        )
        .unwrap();
        id
    }

    #[test]
    fn the_link_opens_the_page_at_the_copied_text() {
        let store = Store::open_in_memory().unwrap();
        let id = clip_with_page(&store, "jackdaws are corvids", Some("https://en.wikipedia.org/wiki/Corvidae"));
        assert_eq!(
            link_for(&store, &id).unwrap(),
            "https://en.wikipedia.org/wiki/Corvidae#:~:text=jackdaws%20are%20corvids"
        );
        assert_eq!(
            quote_for(&store, &id).unwrap(),
            "> jackdaws are corvids\n\n— [en.wikipedia.org](https://en.wikipedia.org/wiki/Corvidae#:~:text=jackdaws%20are%20corvids)"
        );
    }

    #[test]
    fn a_clip_without_a_page_and_a_hidden_clip_say_so() {
        let store = Store::open_in_memory().unwrap();
        let none = clip_with_page(&store, "no page", None);
        assert_eq!(link_for(&store, &none).unwrap_err(), NO_PAGE);
        let hidden = clip_with_page(&store, "token", Some("https://example.com/"));
        clips::set_secret(&store, &hidden, true).unwrap();
        assert_eq!(link_for(&store, &hidden).unwrap_err(), NO_PAGE);
        assert_eq!(quote_for(&store, &hidden).unwrap_err(), NO_PAGE);
        assert!(clips::get(&store, &hidden).unwrap().unwrap().meta.get("sourceUrl").is_none(), "hiding scrubs the page");
    }

    #[test]
    fn a_hidden_clip_whose_meta_still_names_a_page_is_refused() {
        // Not through `set_secret`, which scrubs the page: a row written hidden with its page
        // still in `meta` (by an older build, or a merge) is refused by `of_clip`'s own gate.
        let store = Store::open_in_memory().unwrap();
        let id = new_id();
        insert(
            &store,
            &NewClip {
                id: id.clone(),
                kind: ClipKind::Text,
                hash: "h-hidden-page".into(),
                preview_text: "bank reset".into(),
                source: ClipSource { bundle_id: None, app_name: None },
                meta: serde_json::json!({ "secret": true, "label": "bank reset", "sourceUrl": "https://bank.example.com/reset" }),
                flavors: vec![NewFlavor {
                    uti: crate::capture::classify::UTI_TEXT.into(),
                    bytes: FlavorBytes::Inline(b"reset code 4471".to_vec()),
                }],
                copied_at: "2026-10-27T08:00:00Z".into(),
            },
        )
        .unwrap();
        let clip = clips::get(&store, &id).unwrap().unwrap();
        assert_eq!(clip.meta["sourceUrl"], "https://bank.example.com/reset", "the premise: the page is still in meta");
        assert_eq!(source::of_clip(&clip), None);
        assert_eq!(link_for(&store, &id).unwrap_err(), NO_PAGE);
        assert_eq!(quote_for(&store, &id).unwrap_err(), NO_PAGE);
        assert!(actions(Arc::new(FakeBundles::new())).iter().all(|verb| !verb.applies_to(&clip)));
    }

    #[test]
    fn a_stored_page_is_held_to_the_capture_rules_again_on_the_way_out() {
        // Written by something other than capture (a merge, a hand-edited row).
        let store = Store::open_in_memory().unwrap();
        let id = clip_with_page(&store, "x", Some("javascript:alert(1)"));
        assert_eq!(link_for(&store, &id).unwrap_err(), NO_PAGE);
        let id = clip_with_page(&store, "x", Some("https://u:p@example.com/a?token=t#f"));
        assert_eq!(link_for(&store, &id).unwrap(), "https://example.com/a#:~:text=x");
    }

    #[tokio::test]
    async fn the_verbs_apply_only_to_a_clip_with_a_page_and_open_the_link() {
        let store = Store::open_in_memory().unwrap();
        let id = clip_with_page(&store, "the copied words", Some("https://example.com/post"));
        let clip = clips::get(&store, &id).unwrap().unwrap();
        let bundles = Arc::new(FakeBundles::new());
        let verbs = actions(bundles.clone());
        assert!(verbs.iter().all(|v| v.applies_to(&clip)));
        let without = clips::get(&store, &clip_with_page(&store, "plain", None)).unwrap().unwrap();
        assert!(verbs.iter().all(|v| !v.applies_to(&without)));

        let ctx = ActionContext::for_clip(clip.clone(), "the copied words");
        assert_eq!(verbs[0].run(&ctx).await.unwrap(), ActionResult::Close);
        assert_eq!(bundles.opened_urls(), vec!["https://example.com/post#:~:text=the%20copied%20words".to_owned()]);
        assert_eq!(verbs[1].run(&ctx).await.unwrap(), ActionResult::Reveal { view: PASTE_QUOTE_VIEW.into() });
    }
}
