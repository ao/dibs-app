//! The panel's snippet commands. Each is accepted from the clipboard panel's page alone
//! (`require_panel`).
//!
//! **The text that is pasted never comes from the webview.** `snippet_paste` and `snippet_copy`
//! take a snippet's id and the answers to its questions, read the body here and expand it here — so
//! a page cannot type arbitrary text into the app in front through this door, as `paste_text`
//! holds for Ask's answers. And a hidden snippet's body is read only by those two and by nothing
//! that returns to a surface (`store::snippets`).
//!
//! The ones the panel sends in turn (`snippetsIpc.ts`) answer even when they panic
//! (`ipc::answered`): a command that never answered held every later snippet command.

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};
use ts_rs::TS;

use super::expand::{self, Answers, Env, Formats};
use super::{names, template};
use crate::ipc::answered::answered;
use crate::ipc::commands::{paste_flavours_from, require_panel, AppState};
use crate::store::snippets::{self, DeletedSnippet, Snippet, SnippetSummary};
use crate::store::{clips, Store};

/// The setting `{date}` is drawn in.
pub const DATE_FORMAT_KEY: &str = "snippets.dateFormat";
/// The setting `{time}` is drawn in; empty follows the Mac's clock.
pub const TIME_FORMAT_KEY: &str = "snippets.timeFormat";

/// The marker password managers set — on a hidden snippet's paste, so no other manager keeps it.
pub const CONCEALED_UTI: &str = "org.nspasteboard.ConcealedType";

/// One answer, as the input sheet sends it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct SnippetAnswer {
    pub label: String,
    pub value: String,
}

impl std::fmt::Debug for SnippetAnswer {
    /// An answer is whatever the user typed: its length, never its text.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SnippetAnswer({:?}, <{} bytes>)", self.label, self.value.len())
    }
}

/// Where in the body, in UTF-16 code units — what the editor's `String.slice` takes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct SnippetSpan {
    pub start: u32,
    pub end: u32,
}

/// A problem in the body, for the editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct SnippetProblem {
    pub span: SnippetSpan,
    /// It cannot be pasted until this is fixed; otherwise a note.
    pub blocks: bool,
    pub message: String,
}

/// A body, read: what the editor marks and lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct SnippetCheck {
    pub placeholders: Vec<SnippetSpan>,
    pub problems: Vec<SnippetProblem>,
    /// The name's own problem, when a name was given to check.
    pub name_problem: Option<String>,
}

/// What a snippet would paste now, or why it would not. A hidden snippet's `text` is always `None`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct SnippetPreview {
    pub text: Option<String>,
    pub error: Option<String>,
}

fn said<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// A byte offset into `body`, as UTF-16 code units.
fn utf16(body: &str, byte: usize) -> u32 {
    let byte = byte.min(body.len());
    let mut at = byte;
    while !body.is_char_boundary(at) {
        at -= 1;
    }
    body[..at].encode_utf16().count() as u32
}

fn span(body: &str, range: &std::ops::Range<usize>) -> SnippetSpan {
    SnippetSpan { start: utf16(body, range.start), end: utf16(body, range.end) }
}

/// `template::parse`, as the editor reads it.
pub fn check(body: &str, name: Option<&str>) -> SnippetCheck {
    let t = template::parse(body);
    SnippetCheck {
        placeholders: t.spans.iter().map(|r| span(body, r)).collect(),
        problems: t
            .problems
            .iter()
            .map(|p| SnippetProblem {
                span: span(body, &p.span),
                blocks: p.severity == template::Severity::Blocks,
                message: p.message.clone(),
            })
            .collect(),
        name_problem: name.and_then(|n| names::validate(n).err()).map(|e| e.to_string()),
    }
}

fn formats(state: &AppState) -> Formats {
    let date = state
        .settings
        .get_str(DATE_FORMAT_KEY)
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| expand::DEFAULT_DATE_PATTERN.to_owned());
    let time = state.settings.get_str(TIME_FORMAT_KEY).unwrap_or_default();
    Formats { date, time }
}

/// Expand snippet `id` now, with `answers`: the body read here, `{clipboard}` read from the store.
/// Returns the text and whether the snippet is hidden.
fn expanded(
    store: &Store,
    formats: Formats,
    id: &str,
    answers: Vec<SnippetAnswer>,
    locale: Option<&str>,
    hour12: Option<bool>,
) -> Result<(String, bool), String> {
    expanded_for_write(store, formats, id, answers, locale, hour12)
        .map(|(text, secret, _)| (text, secret))
}

fn expanded_for_write(
    store: &Store,
    formats: Formats,
    id: &str,
    answers: Vec<SnippetAnswer>,
    locale: Option<&str>,
    hour12: Option<bool>,
) -> Result<(String, bool, Vec<String>), String> {
    let now = crate::answers::Env::current(locale, hour12);
    let hour12 = now.hour12();
    expanded_at_for_write(store, formats, id, answers, now.now, hour12)
}

/// [`expanded`] at the moment given. **Every paste and every copy expands again**, at the moment it
/// is made: the webview sends a snippet's id and the answers, never the text a preview showed — so
/// a sheet left open across midnight pastes the new day's `{date}`, and `{clipboard}` is what is
/// newest when the paste lands.
pub fn expanded_at(
    store: &Store,
    formats: Formats,
    id: &str,
    answers: Vec<SnippetAnswer>,
    now: jiff::Zoned,
    hour12: bool,
) -> Result<(String, bool), String> {
    expanded_at_for_write(store, formats, id, answers, now, hour12)
        .map(|(text, secret, _)| (text, secret))
}

fn expanded_at_for_write(
    store: &Store,
    formats: Formats,
    id: &str,
    answers: Vec<SnippetAnswer>,
    now: jiff::Zoned,
    hour12: bool,
) -> Result<(String, bool, Vec<String>), String> {
    let (body, secret) = snippets::body_for_paste(store, id).map_err(said)?.ok_or("That snippet is gone")?;
    let template = template::parse(&body);
    // A body's problem quotes the body — a pattern's letters, a placeholder's name — and this
    // error reaches the webview through the preview and the paste's toast. A hidden snippet's body
    // is never sent there (census row S3), so its problem is said without it; ⌥S shows the body
    // in the editor, which marks the problem where it is.
    if secret && template.blocked() {
        return Err("Fix the snippet first — it is hidden, so show it (⌥S) to see what is wrong".into());
    }
    let mut answers = Answers::from_labels(answers.into_iter().map(|a| (a.label, a.value)));
    if secret {
        // The sheet never had a hidden snippet's defaults (`store::snippets::list` sends labels
        // alone), so a question it left empty is one whose default the field would have held.
        for question in template.inputs().into_iter().filter(|q| q.default.is_some()) {
            if answers.0.get(&question.key).is_some_and(String::is_empty) {
                answers.0.remove(&question.key);
            }
        }
    }
    let (text, source_clips) = fill_in_with_sources(store, &template, formats, &answers, now, hour12)?;
    Ok((text, secret, source_clips))
}

/// `template` filled in at `now`. The `{clipboard:N}`s are looked up once, in one bounded read of
/// the history (`store::snippets::ClipboardClips`), and their text is read as it is pasted.
pub fn fill_in(
    store: &Store,
    template: &template::Template,
    formats: Formats,
    answers: &Answers,
    now: jiff::Zoned,
    hour12: bool,
) -> Result<String, String> {
    fill_in_with_sources(store, template, formats, answers, now, hour12).map(|(text, _)| text)
}

fn fill_in_with_sources(
    store: &Store,
    template: &template::Template,
    formats: Formats,
    answers: &Answers,
    now: jiff::Zoned,
    hour12: bool,
) -> Result<(String, Vec<String>), String> {
    let want = template
        .pieces
        .iter()
        .filter_map(|piece| match piece {
            template::Piece::Placeholder(template::Placeholder::Clipboard { back }) => Some(usize::from(*back) + 1),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let found = snippets::ClipboardClips::newest(store, want).map_err(said)?;
    let mut source_clips = Vec::new();
    for back in template.pieces.iter().filter_map(|piece| match piece {
        template::Piece::Placeholder(template::Placeholder::Clipboard { back }) => Some(*back),
        _ => None,
    }) {
        if let Some(id) = found.id(back).filter(|id| !source_clips.iter().any(|known| known == id)) {
            source_clips.push(id.to_owned());
        }
    }
    let clipboard = |back: u8| found.text(store, back);
    let env = Env { hour12, now, formats, clipboard: &clipboard };
    let text = expand::expand(template, &env, answers).map_err(said)?;
    Ok((text, source_clips))
}

/// What goes on the pasteboard for a snippet: its text, marked as Dibs's own writing — and as
/// concealed when the snippet is hidden. Nothing to paste is refused before the clipboard is
/// touched, as `paste_text` refuses a blank answer.
pub fn flavours(text: String, secret: bool) -> Result<Vec<(String, Vec<u8>)>, String> {
    if text.is_empty() {
        return Err("That snippet came to nothing to paste".into());
    }
    let mut out = vec![
        (crate::capture::classify::UTI_TEXT.to_owned(), text.into_bytes()),
        (crate::self_write::AUTO_GENERATED_UTI.to_owned(), Vec::new()),
    ];
    if secret {
        out.push((CONCEALED_UTI.to_owned(), Vec::new()));
    }
    Ok(out)
}

/// Every live snippet, for `;`.
#[tauri::command(async)]
pub fn snippets_list(webview: tauri::Webview, state: State<'_, AppState>) -> Result<Vec<SnippetSummary>, String> {
    answered("snippets_list", || {
        require_panel(webview.label())?;
        snippets::list(&state.store).map_err(said)
    })
}

/// One snippet for the editor; a hidden one without its body.
#[tauri::command(async)]
pub fn snippet_get(webview: tauri::Webview, state: State<'_, AppState>, id: String) -> Result<Option<Snippet>, String> {
    answered("snippet_get", || {
        require_panel(webview.label())?;
        snippets::get(&state.store, &id).map_err(said)
    })
}

/// Tell sync this snippet changed: it is read as it is now and published as what changed
/// (`sync::service::snippet_changed`, `sync::local::narrow`).
fn tell_sync(webview: &tauri::Webview, state: &AppState, id: &str) {
    use tauri::Manager;
    crate::sync::service::tell(webview.app_handle(), || crate::sync::service::snippet_changed(&state.store, id));
}

#[tauri::command(async)]
pub fn snippet_create(webview: tauri::Webview, state: State<'_, AppState>, name: String, body: String) -> Result<Snippet, String> {
    answered("snippet_create", || {
        require_panel(webview.label())?;
        let made = snippets::create(&state.store, &name, &body).map_err(said)?;
        tell_sync(&webview, &state, &made.id);
        Ok(made)
    })
}

/// "New snippet from clip…": the clip's whole text, read here by id. Refused for a hidden clip
/// (census row C1), for one sync keeps on this Mac, and for one with no text.
#[tauri::command(async)]
pub fn snippet_from_clip(webview: tauri::Webview, state: State<'_, AppState>, clip_id: String) -> Result<Snippet, String> {
    answered("snippet_from_clip", || {
        require_panel(webview.label())?;
        let made = from_clip(&state.store, &state.settings, &clip_id)?;
        tell_sync(&webview, &state, &made.id);
        Ok(made)
    })
}

/// [`snippet_from_clip`]'s body, without the webview.
///
/// **The snippet pastes the clip's text as it was** (bug hunt 040 #21): the text is written
/// through [`template::escape`], so a placeholder that happens to be in it — `const {date} =
/// props;`, a log line's `{time}` — is kept as text rather than filled in. The user adds
/// placeholders in the editor that opens on it.
///
/// **Not a clip sync keeps on this Mac** (`stickies::from_clip::kept_here`): a snippet syncs, so
/// one made of an excluded app's text would carry it to every other Mac — refused, saying why, as
/// "Make a note" refuses it.
pub fn from_clip(store: &Store, settings: &crate::settings::Settings, clip_id: &str) -> Result<Snippet, String> {
    let clip = clips::get(store, clip_id).map_err(said)?.ok_or("That clip is gone")?;
    if clips::is_secret(&clip) {
        return Err("A hidden clip cannot become a snippet — show it first (⌥S)".into());
    }
    // A clip whose metadata cannot be read may be a hidden one: `clips::get` reads it as `{}`, so
    // the flag above says "shown". "I cannot tell" is read as hidden here, as `{clipboard}`'s
    // read (`store::snippets`, census row C2) and the search index read it.
    if !snippets::metadata_says_shown(store, clip_id).map_err(said)? {
        return Err("A hidden clip cannot become a snippet — show it first (⌥S)".into());
    }
    if let Some(why) = crate::stickies::from_clip::kept_here(&clip, &crate::stickies::from_clip::excluded_apps(settings)) {
        return Err(why.snippet_refusal());
    }
    if !crate::actions::carries_text(clip.kind) {
        return Err("That clip has no text to keep".into());
    }
    let text = clips::plain_text(store, clip_id).map_err(said)?.ok_or("That clip has no text to keep")?;
    // The cap is the clip's own length, said in its numbers — never the escape's backslashes,
    // which `store::snippets::body_chars` does not count (re-check of #21).
    let length = text.chars().count();
    if length > snippets::MAX_BODY_CHARS {
        return Err(format!(
            "That clip is too long to be a snippet: it has {} characters, and a snippet holds at most {}",
            grouped(length),
            grouped(snippets::MAX_BODY_CHARS)
        ));
    }
    let label = clip.meta.get(clips::META_LABEL_KEY).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    let suggested = names::suggest(if label.is_empty() { &text } else { &label });
    snippets::create_from_suggestion(store, &suggested, &template::escape(&text)).map_err(said)
}

/// `65536` as `65,536`: a count in a sentence the user reads.
fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The editor saving a name, a body, or both.
#[tauri::command(async)]
pub fn snippet_update(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    id: String,
    name: Option<String>,
    body: Option<String>,
) -> Result<Snippet, String> {
    answered("snippet_update", || {
        require_panel(webview.label())?;
        let saved = snippets::update(&state.store, &id, name.as_deref(), body.as_deref()).map_err(said)?;
        tell_sync(&webview, &state, &id);
        Ok(saved)
    })
}

/// ⌥S on a snippet.
#[tauri::command(async)]
pub fn snippet_set_secret(webview: tauri::Webview, state: State<'_, AppState>, id: String, secret: bool) -> Result<Snippet, String> {
    answered("snippet_set_secret", || {
        require_panel(webview.label())?;
        let saved = snippets::set_secret(&state.store, &id, secret).map_err(said)?;
        tell_sync(&webview, &state, &id);
        Ok(saved)
    })
}

/// ⌥⌫ on a snippet.
#[tauri::command(async)]
pub fn snippet_delete(webview: tauri::Webview, state: State<'_, AppState>, id: String) -> Result<DeletedSnippet, String> {
    answered("snippet_delete", || {
        require_panel(webview.label())?;
        let deleted = snippets::delete(&state.store, &id, std::time::SystemTime::now()).map_err(said)?;
        tell_sync(&webview, &state, &id);
        Ok(deleted)
    })
}

/// ⌘Z in `;`.
#[tauri::command(async)]
pub fn snippet_undo_delete(webview: tauri::Webview, state: State<'_, AppState>) -> Result<Snippet, String> {
    answered("snippet_undo_delete", || {
        require_panel(webview.label())?;
        let back = snippets::undo_delete(&state.store).map_err(said)?;
        tell_sync(&webview, &state, &back.id);
        Ok(back)
    })
}

/// The editor's marks and problems, and the name's, as the user types.
#[tauri::command(async)]
pub fn snippet_check(webview: tauri::Webview, body: String, name: Option<String>) -> Result<SnippetCheck, String> {
    require_panel(webview.label())?;
    Ok(check(&body, name.as_deref()))
}

/// What ↵ would paste, for the row and the input sheet. Never a hidden snippet's text.
#[tauri::command(async)]
pub fn snippet_preview(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    id: String,
    answers: Vec<SnippetAnswer>,
    locale: Option<String>,
    hour12: Option<bool>,
) -> Result<SnippetPreview, String> {
    answered("snippet_preview", || {
        require_panel(webview.label())?;
        Ok(preview_of(expanded(&state.store, formats(&state), &id, answers, locale.as_deref(), hour12)))
    })
}

/// What the preview shows of an expansion: the text — **never a hidden snippet's** (census row
/// S3) — or why there is none.
fn preview_of(expanded: Result<(String, bool), String>) -> SnippetPreview {
    match expanded {
        Ok((text, secret)) => SnippetPreview { text: (!secret).then_some(text), error: None },
        Err(error) => SnippetPreview { text: None, error: Some(error) },
    }
}

/// ↵ on a snippet: expanded here, pasted where the user was typing, and recorded as used. It never
/// becomes a clip (`self_write`, and the AutoGenerated marker).
#[tauri::command]
pub async fn snippet_paste(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    id: String,
    answers: Vec<SnippetAnswer>,
    locale: Option<String>,
    hour12: Option<bool>,
) -> Result<(), String> {
    require_panel(webview.label())?;
    let (text, secret, source_clips) =
        expanded_for_write(&state.store, formats(&state), &id, answers, locale.as_deref(), hour12)?;
    let provenance = crate::self_write::WriteProvenance::from_clips(&source_clips);
    let delivered = paste_flavours_from(&app, &state, flavours(text, secret)?, provenance).await;
    after_paste(&state.store, &id, delivered)
}

/// What a paste's outcome means for the snippet's frecency. Pasted: used. **Copied but not pressed**
/// — Accessibility not granted, a layout with no `v`, Dibs still holding the keyboard, or the
/// intended application no longer in front — is used
/// too: the expansion is on the clipboard, which is what `used_at` waits for (design §4.5), and the
/// user's ⌘V is all that is left. The refusal still goes back to the panel, which says "Copied —
/// press ⌘V" (`refusedPasteBack`) rather than a red failure (bug hunt 040 #10). Anything else
/// failed before the clipboard was written, and moves nothing.
fn after_paste(store: &Store, id: &str, delivered: Result<(), String>) -> Result<(), String> {
    match delivered {
        Ok(()) => snippets::mark_used(store, id).map_err(said),
        Err(refused) if crate::ipc::commands::copied_but_not_pressed(&refused) => {
            if let Err(e) = snippets::mark_used(store, id) {
                tracing::warn!("a snippet was copied, and could not be marked used: {e}");
            }
            Err(refused)
        }
        Err(failed) => Err(failed),
    }
}

/// ⌘C on a snippet: the expansion on the clipboard, as Dibs's own write.
#[tauri::command(async)]
pub fn snippet_copy(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    id: String,
    answers: Vec<SnippetAnswer>,
    locale: Option<String>,
    hour12: Option<bool>,
) -> Result<(), String> {
    answered("snippet_copy", || {
        require_panel(webview.label())?;
        let now = crate::answers::Env::current(locale.as_deref(), hour12);
        let hour12 = now.hour12();
        copy_into(&state.store, state.clipboard.as_ref(), formats(&state), &id, answers, now.now, hour12)
    })
}

/// Snippet `id`, filled in at `now`, written to `clipboard` as Dibs's own writing — and only once
/// the write has succeeded, recorded as used. A write that fails, whole or half-way, says so and
/// moves no frecency; what it left on the pasteboard is marked as Dibs's (`self_write::write`
/// marks a partial write's counts), so no capture records it as a copy.
pub fn copy_into(
    store: &Store,
    clipboard: &dyn crate::platform::Clipboard,
    formats: Formats,
    id: &str,
    answers: Vec<SnippetAnswer>,
    now: jiff::Zoned,
    hour12: bool,
) -> Result<(), String> {
    let (text, secret, source_clips) = expanded_at_for_write(store, formats, id, answers, now, hour12)?;
    crate::self_write::write(
        store,
        clipboard,
        &flavours(text, secret)?,
        crate::self_write::WriteProvenance::from_clips(&source_clips),
    )
        .map_err(|e| format!("The snippet could not be put on the clipboard: {e}"))?;
    snippets::mark_used(store, id).map_err(said)
}

/// What the preview shows at `now` — the preview's door for a test that fixes the clock.
pub fn preview_at(store: &Store, formats: Formats, id: &str, answers: Vec<SnippetAnswer>, now: jiff::Zoned, hour12: bool) -> SnippetPreview {
    preview_of(expanded_at(store, formats, id, answers, now, hour12))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clipboard_fill_stays_concealed_when_its_source_hides_after_expansion() {
        let _writes = crate::self_write::serialise_tests();
        use crate::platform::Clipboard as _;
        let store = Store::open_in_memory().unwrap();
        let source = text_clip(&store, "PIN 4242");
        let snippet = snippets::create(&store, "card", "Card: {clipboard}").unwrap();
        let now: jiff::Zoned = "2026-10-29T10:00:00[UTC]".parse().unwrap();
        let (text, secret, source_clips) = expanded_at_for_write(
            &store,
            Formats::default(),
            &snippet.id,
            vec![],
            now,
            false,
        )
        .unwrap();
        assert_eq!(text, "Card: PIN 4242");
        assert!(!secret);
        assert_eq!(source_clips.as_slice(), std::slice::from_ref(&source.id));
        crate::store::clips::set_secret(&store, &source.id, true).unwrap();

        let clipboard = crate::platform::fake::FakeClipboard::new();
        crate::self_write::write(
            &store,
            &clipboard,
            &flavours(text, secret).unwrap(),
            crate::self_write::WriteProvenance::from_clips(&source_clips),
            )
        .unwrap();
        assert!(
            clipboard
                .types()
                .iter()
                .any(|uti| uti == crate::platform::CONCEALED_UTIS[0]),
            "the filled hidden clip was published as ordinary clipboard text"
        );
    }

    #[test]
    fn a_pasted_snippet_is_marked_as_dibs_writing_and_concealed_when_hidden() {
        let open = flavours("Best, Sam".into(), false).unwrap();
        assert_eq!(open[0], (crate::capture::classify::UTI_TEXT.to_owned(), b"Best, Sam".to_vec()));
        assert!(open.iter().any(|(uti, _)| uti == crate::self_write::AUTO_GENERATED_UTI));
        assert!(!open.iter().any(|(uti, _)| uti == CONCEALED_UTI));
        let hidden = flavours("hunter2".into(), true).unwrap();
        assert!(hidden.iter().any(|(uti, _)| uti == CONCEALED_UTI), "census row S4");
        assert!(flavours(String::new(), false).is_err(), "nothing is refused before the clipboard is touched");
    }

    /// Dibs's own capture gate drops what these markers mark: a second line behind `self_write`.
    #[test]
    fn dibs_own_capture_never_records_a_pasted_snippet() {
        for uti in [crate::self_write::AUTO_GENERATED_UTI, CONCEALED_UTI] {
            assert!(crate::platform::CONCEALED_UTIS.contains(&uti), "{uti}");
        }
    }

    /// Census row S3.
    #[test]
    fn a_hidden_snippets_preview_never_carries_its_text() {
        assert_eq!(preview_of(Ok(("hunter2".into(), true))).text, None);
        assert_eq!(preview_of(Ok(("Best, Sam".into(), false))).text.as_deref(), Some("Best, Sam"), "the control");
    }

    /// Census row S3, through the error: a hidden snippet that cannot be filled in says so, and the
    /// reason the preview and the paste's toast carry to the webview quotes nothing of its body. A
    /// pattern's problem names its letters ("'Q' is not a date or time letter here"), and in a
    /// hidden snippet those letters are the body's text, which the editor is never sent.
    #[test]
    fn a_hidden_snippets_problem_is_said_without_quoting_its_body() {
        let store = Store::open_in_memory().unwrap();
        let pw = snippets::create(&store, "pw", "hunter2 {date:Qhunter}").unwrap();
        let now: jiff::Zoned = "2026-10-29T10:00:00[UTC]".parse().unwrap();
        let shown = preview_at(&store, Formats::default(), &pw.id, vec![], now.clone(), false);
        assert!(shown.error.as_deref().is_some_and(|e| e.contains("'Q'")), "the control: shown, it names the letter: {shown:?}");

        snippets::set_secret(&store, &pw.id, true).unwrap();
        let hidden = preview_at(&store, Formats::default(), &pw.id, vec![], now, false);
        let said = hidden.error.expect("a hidden snippet that cannot be filled in still says so");
        assert!(!said.contains('Q') && !said.contains("hunter"), "a hidden snippet's problem quoted its body: {said}");
        assert_eq!(hidden.text, None);
    }

    /// A hidden snippet's questions reach the sheet without their defaults (census row S1), so a
    /// question left empty there pastes its default — and one with no default stays an answer.
    #[test]
    fn a_hidden_snippets_question_left_empty_pastes_its_default() {
        let store = Store::open_in_memory().unwrap();
        let pin = snippets::create(&store, "pin", "PIN {input:Card=4821} {input:Note}.").unwrap();
        snippets::set_secret(&store, &pin.id, true).unwrap();
        let fill = |card: &str, note: &str| {
            let answers = vec![
                SnippetAnswer { label: "Card".into(), value: card.into() },
                SnippetAnswer { label: "Note".into(), value: note.into() },
            ];
            expanded(&store, Formats::default(), &pin.id, answers, None, Some(false))
        };
        assert_eq!(fill("", "").unwrap(), ("PIN 4821 .".to_owned(), true));
        assert_eq!(fill("1234", "x").unwrap().0, "PIN 1234 x.");
        snippets::set_secret(&store, &pin.id, false).unwrap();
        assert_eq!(fill("", "").unwrap().0, "PIN  .", "shown, the sheet held the default, so an empty answer is the user's");
    }

    /// Bug hunt 040 #21: a clip's text with a placeholder in it pastes as it was copied — the
    /// snippet made from it does not fill in `{date}` with today.
    #[test]
    fn a_snippet_from_a_clip_pastes_the_clips_text_as_it_was() {
        let store = Store::open_in_memory().unwrap();
        let text = "const {date} = props; \\{time} {input:Who} {clipboard:1} {json: 1}";
        let clip = text_clip(&store, text);
        let made = from_clip(&store, &shipped(), &clip.id).unwrap();
        let now: jiff::Zoned = "2026-10-29T10:00:00[UTC]".parse().unwrap();
        let pasted = preview_at(&store, Formats::default(), &made.id, vec![], now, false);
        assert_eq!(pasted, SnippetPreview { text: Some(text.to_owned()), error: None }, "the body: {:?}", made.body);
        let summary = snippets::list(&store).unwrap().into_iter().find(|s| s.id == made.id).unwrap();
        assert!(summary.inputs.is_empty() && !summary.blocked, "nothing in the clip's text became a question");
    }

    /// Bug hunt 040 (nit): a clip whose metadata cannot be read is read as hidden here, as the
    /// `{clipboard}` read and the search index read it — not as shown, which `clips::get`'s `{}`
    /// fallback would say.
    #[test]
    fn from_clip_refuses_a_clip_whose_hidden_flag_cannot_be_read() {
        let store = Store::open_in_memory().unwrap();
        let clip = text_clip(&store, "hunter2 is the password");
        store.conn().execute("UPDATE clips SET meta_json = '{\"secret\": tru' WHERE id = ?1", [&clip.id]).unwrap();
        assert!(from_clip(&store, &shipped(), &clip.id).is_err(), "a clip that may be hidden became a snippet");
        assert!(snippets::list(&store).unwrap().is_empty());
    }

    /// Bug hunt 040 #10: a paste refused after the copy — the expansion is on the clipboard — is a
    /// use, and the refusal still reaches the panel; a failure before the copy is neither.
    #[test]
    fn a_paste_refused_after_the_copy_still_counts_as_a_use() {
        let store = Store::open_in_memory().unwrap();
        let sig = snippets::create(&store, "sig", "Best, Sam").unwrap();
        let uses = |store: &Store| snippets::list(store).unwrap()[0].use_count;
        let denied = crate::platform::PlatformError::AccessibilityDenied.to_string();
        assert_eq!(after_paste(&store, &sig.id, Err(denied.clone())), Err(denied), "the refusal goes back to say so");
        assert_eq!(uses(&store), 1, "copied, so used");
        let no_v = crate::platform::PlatformError::PasteKeyUnavailable("Turkmen".into()).to_string();
        assert!(after_paste(&store, &sig.id, Err(no_v)).is_err());
        assert_eq!(uses(&store), 2);
        let changed_target = "Copied, not pasted — the application in front changed. Return to the application you meant to paste into, then press ⌘V.".to_owned();
        assert_eq!(
            after_paste(&store, &sig.id, Err(changed_target.clone())),
            Err(changed_target),
            "the changed-target refusal still reaches the panel",
        );
        assert_eq!(uses(&store), 3, "the expansion stayed on the clipboard, so it was used");
        assert!(after_paste(&store, &sig.id, Err("Dibs will not paste into itself".into())).is_err());
        assert_eq!(uses(&store), 3, "nothing was copied, so nothing was used");
        after_paste(&store, &sig.id, Ok(())).unwrap();
        assert_eq!(uses(&store), 4);
    }

    /// `snippets_list` parses every body, `snippet_preview` runs on each pause in the typing: on
    /// the main thread (a synchronous command's thread, tauri-macros 2.6) they held the panel up.
    #[test]
    fn the_snippet_commands_run_off_the_main_thread() {
        let source = include_str!("commands.rs");
        let body = &source[..source.find("#[cfg(test)]").unwrap()];
        let mut seen = 0;
        for (at, _) in body.match_indices("\npub fn ").chain(body.match_indices("\npub async fn ")) {
            let name = body[at..].trim_start().split('(').next().unwrap();
            // The line just above the function: its attribute, when it is a command.
            let attribute = &body[body[..at].rfind('\n').map_or(0, |i| i + 1)..at];
            if !attribute.starts_with("#[tauri::command") {
                continue;
            }
            assert!(
                attribute.starts_with("#[tauri::command(async)]") || name.starts_with("pub async fn"),
                "`{name}` runs on the main thread"
            );
            seen += 1;
        }
        assert_eq!(seen, 12, "the probe found {seen} commands, not the twelve there are");
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(96))]

        /// Re-check of #21, through the whole road — the clip, `from_clip`, the store, the paste's
        /// own expansion — over every placeholder shape the parser knows (offsets, patterns,
        /// defaults, `datetime`, the reserved names, the wrong case, unclosed ones) behind runs of
        /// backslashes: the snippet pastes the clip's text exactly as it was copied.
        #[test]
        fn any_clip_text_pastes_back_exactly_from_its_snippet(
            text in "(\\\\{0,3}(\\{(date|time|datetime|clipboard|clipboard:2|input:Who|input:A=b c|date\\+1|date-3|date:yyyy|time:HH|cursor|DATE|date:|input)\\}?|[{}\\\\:a é😀\\n=+-])\\PC{0,2}){1,12}"
        ) {
            let store = Store::open_in_memory().unwrap();
            let clip = text_clip(&store, &text);
            let made = from_clip(&store, &shipped(), &clip.id).unwrap();
            let now: jiff::Zoned = "2026-10-29T10:00:00[UTC]".parse().unwrap();
            let pasted = preview_at(&store, Formats::default(), &made.id, vec![], now, false);
            proptest::prop_assert_eq!(pasted, SnippetPreview { text: Some(text.clone()), error: None }, "body {:?}", made.body);
        }
    }

    /// Re-check of #21: escaping a clip's text never makes it too long to become a snippet — a
    /// clip of exactly the cap with a `{date}` in it is one, and pastes as it was — and a clip that
    /// is longer than a snippet can be is refused with a sentence that says so, in its own numbers.
    #[test]
    fn a_clip_at_the_cap_becomes_a_snippet_and_a_longer_one_is_refused_in_so_many_words() {
        let store = Store::open_in_memory().unwrap();
        let mut text = "x".repeat(snippets::MAX_BODY_CHARS - 6);
        text.push_str("{date}");
        let clip = text_clip(&store, &text);
        let made = from_clip(&store, &shipped(), &clip.id).expect("a clip at the cap became no snippet");
        let now: jiff::Zoned = "2026-10-29T10:00:00[UTC]".parse().unwrap();
        let pasted = preview_at(&store, Formats::default(), &made.id, vec![], now, false);
        assert_eq!(pasted.text.as_deref(), Some(text.as_str()));

        let over = text_clip(&store, &"y".repeat(snippets::MAX_BODY_CHARS + 1));
        let refused = from_clip(&store, &shipped(), &over.id).unwrap_err();
        assert!(refused.contains("65,537") && refused.contains("65,536"), "{refused}");
    }

    /// The settings as shipped — no app kept out of sync — read from nowhere, never written.
    fn shipped() -> crate::settings::Settings {
        crate::settings::Settings::load(std::path::Path::new("/nonexistent/dibs-snippet-commands"))
    }

    /// The re-check of img-text (#1): "New snippet from clip…" on a clip sync keeps on this Mac makes
    /// no snippet, whatever asked — a snippet syncs, and would carry the text of an app the user keeps
    /// out of sync, or of a clip made from one, to every other Mac. Refused saying why, quoting
    /// nothing of the clip; another app's clip is the control.
    #[test]
    fn from_clip_refuses_a_clip_sync_keeps_on_this_mac() {
        let dir = tempfile::tempdir().unwrap();
        let settings = crate::settings::Settings::load(dir.path());
        settings.set(crate::sync::service::EXCLUDE_APPS_KEY, serde_json::json!(["com.work.vault"])).unwrap();
        let store = Store::open_in_memory().unwrap();
        let from_work = text_clip(&store, "the work password");
        store.conn().execute("UPDATE clips SET source_bundle_id = 'com.work.vault', source_name = 'Vault' WHERE id = ?1", [&from_work.id]).unwrap();
        let refused = from_clip(&store, &settings, &from_work.id).unwrap_err();
        assert_eq!(
            refused,
            "This clip came from Vault, which you keep out of sync, and snippets go to your other Macs when sync is on — so it cannot become a snippet"
        );
        let made_from_work = text_clip(&store, "Sort code 20-00-00");
        store.conn().execute("UPDATE clips SET meta_json = '{\"derivedFromApps\":[\"com.work.vault\"]}' WHERE id = ?1", [&made_from_work.id]).unwrap();
        assert!(from_clip(&store, &settings, &made_from_work.id).unwrap_err().contains("keep out of sync"));
        let kept = text_clip(&store, "a clip made of something kept here");
        store.conn().execute("UPDATE clips SET meta_json = '{\"syncKeptHere\":true}' WHERE id = ?1", [&kept.id]).unwrap();
        assert!(from_clip(&store, &settings, &kept.id).unwrap_err().contains("sync keeps on this Mac"));
        assert!(snippets::list(&store).unwrap().is_empty(), "nothing was made");
        let elsewhere = text_clip(&store, "a recipe");
        assert!(from_clip(&store, &settings, &elsewhere.id).is_ok(), "the control");
    }

    fn text_clip(store: &Store, text: &str) -> crate::contracts::Clip {
        clips::insert(
            store,
            &clips::NewClip {
                id: clips::new_id(),
                kind: crate::contracts::ClipKind::Text,
                hash: format!("h-{}", text.len()),
                preview_text: text.into(),
                source: crate::contracts::ClipSource { bundle_id: None, app_name: None },
                meta: serde_json::json!({}),
                flavors: vec![clips::NewFlavor {
                    uti: crate::capture::classify::UTI_TEXT.into(),
                    bytes: clips::FlavorBytes::Inline(text.as_bytes().to_vec()),
                }],
                copied_at: "2026-10-29T10:00:00Z".into(),
            },
        )
        .unwrap()
    }

    /// What the user typed into a question is never printed by `Debug` — a log line of the
    /// answers carries their lengths (design §4.5; the census's S5, held here).
    #[test]
    fn an_answer_is_printed_by_its_length_never_its_text() {
        let printed = format!("{:?}", vec![SnippetAnswer { label: "PIN".into(), value: "4821-secret".into() }]);
        assert!(printed.contains("PIN") && printed.contains("11 bytes"), "{printed}");
        assert!(!printed.contains("4821"), "an answer's text reached Debug: {printed}");
    }

    #[test]
    fn spans_are_utf16_so_the_editor_can_slice_them() {
        let body = "😀 {date}";
        let c = check(body, Some("bad name"));
        assert_eq!(c.placeholders, vec![SnippetSpan { start: 3, end: 9 }], "the emoji is two code units");
        assert!(c.name_problem.is_some());
        assert_eq!(check("ok", Some("sig")).name_problem, None);
    }

    /// Census row C1, by id: the verb is not offered on a hidden clip, and the command refuses one
    /// whatever asked for it.
    #[test]
    fn from_clip_refuses_a_hidden_clip_by_id() {
        let store = Store::open_in_memory().unwrap();
        let clip = clips::insert(
            &store,
            &clips::NewClip {
                id: clips::new_id(),
                kind: crate::contracts::ClipKind::Text,
                hash: "h".into(),
                preview_text: "hunter2".into(),
                source: crate::contracts::ClipSource { bundle_id: None, app_name: None },
                meta: serde_json::json!({}),
                flavors: vec![clips::NewFlavor {
                    uti: crate::capture::classify::UTI_TEXT.into(),
                    bytes: clips::FlavorBytes::Inline(b"hunter2 is the password".to_vec()),
                }],
                copied_at: "2026-10-29T10:00:00Z".into(),
            },
        )
        .unwrap();
        clips::set_label(&store, &clip.id, Some("Prod token")).unwrap();
        clips::set_secret(&store, &clip.id, true).unwrap();
        assert!(from_clip(&store, &shipped(), &clip.id).is_err());
        assert!(snippets::list(&store).unwrap().is_empty(), "nothing was made");
        clips::set_secret(&store, &clip.id, false).unwrap();
        let made = from_clip(&store, &shipped(), &clip.id).unwrap();
        assert_eq!((made.name.as_str(), made.body.as_deref()), ("prod", Some("hunter2 is the password")), "the whole text, named from the clip's name");
    }
}
