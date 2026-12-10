//! "Make a note" and "Make a sticky" — two verbs on a clip, by → and ⌘K.
//!
//! "take a clip and have an action on it that makes it into a note or a sticky note immediately so
//! it can stay open and things can be actioned on it" — the owner, 2026-10-30.
//!
//! Shaped like "New snippet from clip…" (`snippets/verbs.rs`): the verb only names a view
//! ([`NOTE_VIEW`], [`STICKY_VIEW`]), and the panel then asks `note_from_clip`
//! (`stickies::commands`), which reads the clip **in Rust, by id**, checks its hidden flag again,
//! and makes the note in one write ([`make_note`]). The panel opens it in Notes, or Rust opens its
//! sticky, and the panel's toast offers Undo ([`undo`]).
//!
//! ## What the note holds
//!
//! - **The body is the clip's text** — its plain-text flavour, the text "paste without formatting"
//!   puts on the pasteboard (`ipc::commands::flavors_to_write`), so a rich-text clip becomes
//!   exactly that plain text. A file clip's body is its paths, one a line: what a note can hold of
//!   a file truthfully. A picture's text is not stored as a flavour, so neither verb is offered on
//!   one: "Make a note from image text" and "Make a sticky from image text" are its own
//!   (`recall::image_text`), and make their note here, under these rules ([`make_note_from_image`]).
//! - **The title** is the first line that is not blank, trimmed, at most [`MAX_TITLE_CHARS`]. A
//!   link's is its page's title when the copy brought one (`public.url-name`, which a browser puts
//!   beside the link), else the link itself. A file clip's is its file's name.
//!
//! ## What it leaves alone
//!
//! The clip. It is read, never written: it stays in the history as it was, pinned or not, on its
//! boards or not. The note is a copy.
//!
//! ## Never offered, rather than refused
//!
//! A verb that is listed and then refuses is a dead control. [`offered`] judges from what the
//! [`Clip`] already carries, with no I/O (the palette asks it for every clip it ranks): not
//! hidden, a kind a note can hold, and — for text — a plain-text flavour no larger than
//! [`MAX_NOTE_BYTES`]. `note_from_clip` checks all of it again, because the clip can change between
//! the list and the ↵.
//!
//! ## Hidden clips (bug class 7)
//!
//! Neither verb is offered on a hidden clip, and the command refuses one by id — and one whose
//! hidden flag cannot be read. A note is shown in Notes, found by search, synced to the user's
//! other Macs, and a sticky puts it on screen for good: a hidden clip's text must reach none of
//! them (`tests/privacy.rs`'s census rows for this file).

use crate::actions::{Action, ActionContext, ActionError, Result as ActionResultOf};
use crate::contracts::{ActionKind, ActionResult, Clip, ClipKind};
use crate::store::{clips, notes, Store};
use async_trait::async_trait;
use rusqlite::OptionalExtension;

/// The view "Make a note" names: the panel makes the note and opens it in Notes.
pub const NOTE_VIEW: &str = "notes:from-clip";
/// The view "Make a sticky" names: the panel makes the note and Rust opens its sticky.
pub const STICKY_VIEW: &str = "stickies:from-clip";

const NOTE_ID: &str = "note.fromClip";
const STICKY_ID: &str = "sticky.fromClip";

/// The longest clip text either verb is offered for, in bytes of its plain-text flavour: half of
/// what one synced record holds (`sync::record::MAX_RECORD_BYTES`, 1 MiB), so the note fits it
/// even with every line break and quote escaped. A note is synced whole, and one that does not fit
/// is never sent — so the command measures the note as it would be sent, exactly, and refuses one
/// that would not fit (re-check #6); this bound keeps the list from offering what that refuses,
/// save text made mostly of control characters.
pub const MAX_NOTE_BYTES: u64 = 512 * 1024;

/// The longest title made from a clip — Ask's `create_note` cap (`ai::tools::builtin`).
pub const MAX_TITLE_CHARS: usize = 120;

/// The page title a browser puts beside a copied link.
const UTI_URL_NAME: &str = "public.url-name";

/// The longest `public.url-name` read for a title: it is a page title, never a document.
const MAX_URL_NAME_BYTES: usize = 4096;

/// Every kind a note is made from: those with text, and files (their paths). Not pictures.
const KINDS: &[ClipKind] = &[
    ClipKind::Text,
    ClipKind::Url,
    ClipKind::Json,
    ClipKind::Code,
    ClipKind::Color,
    ClipKind::Email,
    ClipKind::Rtf,
    ClipKind::Html,
    ClipKind::GitSha,
    ClipKind::Base64,
    ClipKind::Number,
    ClipKind::File,
];

pub fn ids() -> impl Iterator<Item = &'static str> {
    [NOTE_ID, STICKY_ID].into_iter()
}

/// Both verbs, for the registry (`lib.rs`). They read `sync.excludeApps` from `settings` when
/// the list asks: a clip sync keeps on this Mac is not offered (re-check #5).
pub fn all(settings: std::sync::Arc<crate::settings::Settings>) -> Vec<std::sync::Arc<dyn Action>> {
    vec![
        std::sync::Arc::new(FromClip { which: Which::Note, settings: settings.clone() }),
        std::sync::Arc::new(FromClip { which: Which::Sticky, settings }),
    ]
}

/// The apps the user keeps out of sync (`sync.excludeApps`) — read for every verb that makes a
/// synced item of a clip: these, the image-text ones (`recall::image_text`) and "New snippet from
/// clip…" (`snippets`).
pub fn excluded_apps(settings: &crate::settings::Settings) -> Vec<String> {
    settings.get_string_list(crate::sync::service::EXCLUDE_APPS_KEY).unwrap_or_default()
}

/// Why sync keeps this clip on this Mac, if it does — and a note, which syncs, must not carry it
/// off (re-check #5, the orchestrator's ruling). First, a clip Dibs cannot judge to be anything
/// but a secret (`capture::secrecy::uncertain`, 0.5.0): from a password manager, or marked
/// concealed by its app — and one made from a password manager's clip, as `Source`. Then the clip's own app excluded
/// from sync, or one of the apps it was made from (`derivedFromApps`), or a source that never
/// leaves (`syncKeptHere`). A file clip is not asked those: a note of paths is text the user chose
/// to keep.
pub fn kept_here(clip: &Clip, excluded: &[String]) -> Option<KeptHere> {
    use crate::capture::secrecy::{marked_concealed, uncertain};
    if let Some(why) = uncertain(clip.source.bundle_id.as_deref(), marked_concealed(&clip.meta)) {
        return Some(KeptHere::Uncertain(why));
    }
    let derived_apps = || {
        clip.meta
            .get(crate::sync::derived::META_DERIVED_APPS)
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
    };
    // Made from a password manager's clip before 0.5.0 marked such a clip kept here: it did not
    // come from that app, so its refusal says it was made from something kept here.
    if derived_apps().any(|app| uncertain(Some(app), false).is_some()) {
        return Some(KeptHere::Source);
    }
    if clip.kind == ClipKind::File {
        return None;
    }
    // Matched as sync matches it — trimmed, ignoring case (`sync::local::source_kept_here`): matched
    // exactly, a hand-typed `com.Work.Vault` kept the clip off the Nest and still made a note of it.
    let policy = crate::sync::local::Policy { exclude_apps: excluded.iter().cloned().collect(), ..Default::default() };
    let excludes = |app: &str| crate::sync::local::source_kept_here(&policy, app);
    if let Some(app) = clip.source.bundle_id.as_deref().filter(|app| excludes(app)) {
        return Some(KeptHere::App(clip.source.app_name.clone().unwrap_or_else(|| app.to_owned())));
    }
    let meta = &clip.meta;
    if meta.get(crate::sync::derived::META_KEPT_HERE).and_then(serde_json::Value::as_bool) == Some(true) {
        return Some(KeptHere::Source);
    }
    derived_apps().find(|app| excludes(app)).map(|app| KeptHere::App(app.to_owned()))
}

/// Why a clip stays on this Mac ([`kept_here`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeptHere {
    /// Copied from — or made from a clip copied from — an app excluded from sync.
    App(String),
    /// Made from a clip that never leaves this Mac.
    Source,
    /// A clip Dibs cannot judge to be anything but a secret — from a password manager, or marked
    /// concealed by its app (`capture::secrecy::uncertain`) — which sync never sends.
    Uncertain(crate::capture::secrecy::Uncertain),
}

/// A password manager's name, as Settings › Privacy lists it, for a refusal.
fn manager_name(bundle_id: &str) -> &'static str {
    crate::capture::secrecy::password_manager(bundle_id).map_or("a password manager", |m| m.name)
}

impl KeptHere {
    /// The refusal, as the user reads it.
    pub fn refusal(&self) -> String {
        match self {
            Self::App(app) => format!(
                "This clip came from {app}, which you keep out of sync, and notes go to your other Macs when sync is on \
                 — so it cannot become a note."
            ),
            Self::Source => "This clip was made from something sync keeps on this Mac, and notes go to your other Macs \
                             when sync is on — so it cannot become a note."
                .to_owned(),
            Self::Uncertain(crate::capture::secrecy::Uncertain::PasswordManager { bundle_id }) => format!(
                "This clip came from {}, a password manager, and notes go to your other Macs when sync is on — so it \
                 cannot become a note.",
                manager_name(bundle_id)
            ),
            Self::Uncertain(crate::capture::secrecy::Uncertain::MarkedConcealed) => {
                "This clip was marked private by the app it came from, and notes go to your other Macs when sync is \
                 on — so it cannot become a note."
                    .to_owned()
            }
        }
    }

    /// The refusal for "New snippet from clip…" (`snippets::commands::from_clip`): snippets sync as
    /// notes do. In the snippets' own style, with no full stop.
    pub fn snippet_refusal(&self) -> String {
        match self {
            Self::App(app) => format!(
                "This clip came from {app}, which you keep out of sync, and snippets go to your other Macs when sync \
                 is on — so it cannot become a snippet"
            ),
            Self::Source => "This clip was made from something sync keeps on this Mac, and snippets go to your other \
                             Macs when sync is on — so it cannot become a snippet"
                .to_owned(),
            Self::Uncertain(crate::capture::secrecy::Uncertain::PasswordManager { bundle_id }) => format!(
                "This clip came from {}, a password manager, and snippets go to your other Macs when sync is on — so \
                 it cannot become a snippet",
                manager_name(bundle_id)
            ),
            Self::Uncertain(crate::capture::secrecy::Uncertain::MarkedConcealed) => {
                "This clip was marked private by the app it came from, and snippets go to your other Macs when sync \
                 is on — so it cannot become a snippet"
                    .to_owned()
            }
        }
    }

    /// The refusal for a picture's text ([`make_note_from_image`]).
    pub fn image_refusal(&self) -> String {
        match self {
            Self::App(app) => format!(
                "This image came from {app}, which you keep out of sync, and notes go to your other Macs when sync is on \
                 — so its text cannot become a note."
            ),
            Self::Source => "This image was made from something sync keeps on this Mac, and notes go to your other Macs \
                             when sync is on — so its text cannot become a note."
                .to_owned(),
            Self::Uncertain(crate::capture::secrecy::Uncertain::PasswordManager { bundle_id }) => format!(
                "This image came from {}, a password manager, and notes go to your other Macs when sync is on — so \
                 its text cannot become a note.",
                manager_name(bundle_id)
            ),
            Self::Uncertain(crate::capture::secrecy::Uncertain::MarkedConcealed) => {
                "This image was marked private by the app it came from, and notes go to your other Macs when sync is \
                 on — so its text cannot become a note."
                    .to_owned()
            }
        }
    }
}

/// A file clip's paths, as the capture pipeline listed them (`meta.filePaths`), blank ones left out.
fn file_paths(clip: &Clip) -> Vec<String> {
    clip.meta
        .get("filePaths")
        .and_then(|v| v.as_array())
        .map(|paths| {
            paths
                .iter()
                .filter_map(|p| p.as_str())
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The plain-text flavour's size, if the clip has one.
fn text_bytes(clip: &Clip) -> Option<u64> {
    clip.flavors
        .iter()
        .find(|flavour| flavour.uti == crate::capture::classify::UTI_TEXT)
        .map(|flavour| flavour.byte_size)
}

/// Whether a note can hold this clip truthfully: a file's paths, or text no larger than the cap.
fn offered_kind(clip: &Clip) -> bool {
    match clip.kind {
        ClipKind::Image => false,
        ClipKind::File => !file_paths(clip).is_empty(),
        _ => text_bytes(clip).is_some_and(|size| size > 0 && size <= MAX_NOTE_BYTES),
    }
}

/// Whether either verb is offered on `clip`, with `excluded` the apps kept out of sync. No I/O
/// (the module header).
pub fn offered(clip: &Clip, excluded: &[String]) -> bool {
    !crate::store::clips::is_secret(clip) && offered_kind(clip) && kept_here(clip, excluded).is_none()
}

/// "Make a note" or "Make a sticky".
pub struct FromClip {
    which: Which,
    settings: std::sync::Arc<crate::settings::Settings>,
}

#[derive(Clone, Copy)]
enum Which {
    Note,
    Sticky,
}

#[async_trait]
impl Action for FromClip {
    fn id(&self) -> &str {
        match self.which {
            Which::Note => NOTE_ID,
            Which::Sticky => STICKY_ID,
        }
    }

    fn title(&self) -> &str {
        match self.which {
            Which::Note => "Make a note",
            Which::Sticky => "Make a sticky",
        }
    }

    fn keywords(&self) -> Vec<&str> {
        match self.which {
            Which::Note => vec!["note", "notes", "new note", "save as note", "write down", "keep", "remember"],
            Which::Sticky => {
                vec!["sticky", "stickies", "sticky note", "new sticky", "keep on screen", "on top", "reminder", "pin to screen"]
            }
        }
    }

    fn icon(&self) -> Option<&str> {
        match self.which {
            Which::Note => Some("📝"),
            Which::Sticky => Some("🗒️"),
        }
    }

    fn kind(&self) -> ActionKind {
        ActionKind::Clip
    }

    /// Not hidden, a kind a note can hold truthfully, and nothing sync keeps here — [`offered`]; and
    /// "Make a sticky" only while Stickies are on (`stickies.enabled`), since off nothing in Dibs
    /// makes a new one. "Make a note" either way.
    fn applies_to(&self, clip: &Clip) -> bool {
        offered(clip, &excluded_apps(&self.settings))
            && (matches!(self.which, Which::Note) || super::commands::stickies_on(&self.settings))
    }

    fn preferred_kinds(&self) -> &[ClipKind] {
        KINDS
    }

    async fn run(&self, ctx: &ActionContext) -> ActionResultOf<ActionResult> {
        ctx.clip().ok_or(ActionError::MissingNoun { id: self.id().to_owned(), needs: "a selected clip" })?;
        let view = match self.which {
            Which::Note => NOTE_VIEW,
            Which::Sticky => STICKY_VIEW,
        };
        Ok(ActionResult::Reveal { view: view.to_owned() })
    }
}

/// The note's title: a link's page title when the copy brought one, a file's name, else the first
/// line that is not blank — trimmed, one line, at most [`MAX_TITLE_CHARS`].
pub fn title_for(kind: ClipKind, body: &str, page_title: Option<&str>, paths: &[String]) -> String {
    let first_line = |text: &str| text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default().to_owned();
    let chosen = match kind {
        ClipKind::Url => page_title.map(first_line).filter(|t| !t.is_empty()).unwrap_or_else(|| first_line(body)),
        ClipKind::File => {
            let name = paths
                .first()
                .map(|path| std::path::Path::new(path).file_name().map_or(path.clone(), |n| n.to_string_lossy().into_owned()))
                .unwrap_or_default();
            match paths.len() {
                0 | 1 => name,
                n => format!("{name} and {} more", n - 1),
            }
        }
        _ => first_line(body),
    };
    let capped: String = chosen.chars().filter(|c| !c.is_control()).take(MAX_TITLE_CHARS).collect();
    capped.trim().to_owned()
}

/// "Make a note"'s write: the clip, read here by id, made a note in one write. Refused for a clip
/// that is gone, hidden — or whose hidden flag cannot be read — one sync keeps on this Mac, one a
/// note cannot hold, and one too large to sync as a note.
///
/// **The gate and the read are one hold of the store's connection** (re-check #22): the hidden
/// flag as stored and the text are read without letting go, so a clip hidden in the hub at the
/// same moment is never read after the check that let it by.
pub fn make_note(store: &Store, settings: &crate::settings::Settings, clip_id: &str) -> Result<notes::Note, String> {
    let said = |e: crate::store::StoreError| e.to_string();
    const HIDDEN: &str = "A hidden clip cannot become a note — show it first.";
    let clip = clips::get(store, clip_id).map_err(said)?.ok_or("That clip is gone.")?;
    if clips::is_secret(&clip) {
        return Err(HIDDEN.into());
    }
    if let Some(why) = kept_here(&clip, &excluded_apps(settings)) {
        return Err(why.refusal());
    }
    let paths = file_paths(&clip);
    if clip.kind == ClipKind::Image {
        return Err("A picture's text becomes a note with “Make a note from image text”.".into());
    }
    if clip.kind == ClipKind::File && paths.is_empty() {
        return Err("That clip does not name a file.".into());
    }
    if clip.kind != ClipKind::File && text_bytes(&clip).is_some_and(|size| size > MAX_NOTE_BYTES) {
        return Err(TOO_LARGE.into());
    }
    let (body, page_title) = {
        let conn = store.conn();
        if !stored_shown(&conn, clip_id)? {
            return Err(HIDDEN.into());
        }
        let body = if clip.kind == ClipKind::File {
            paths.join("\n")
        } else {
            let bytes = stored_text(&conn, clip_id)?;
            if bytes.len() as u64 > MAX_NOTE_BYTES {
                return Err(TOO_LARGE.into());
            }
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let page_title = if clip.kind == ClipKind::Url {
            flavour(&conn, clip_id, UTI_URL_NAME)?
                .and_then(|(inline, _)| inline)
                .filter(|bytes| bytes.len() <= MAX_URL_NAME_BYTES)
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        } else {
            None
        };
        (body, page_title)
    };
    if body.trim().is_empty() {
        return Err(NO_TEXT.into());
    }
    let title = title_for(clip.kind, &body, page_title.as_deref(), &paths);
    if !syncs_whole(&title, &body) {
        return Err(TOO_LARGE.into());
    }
    notes::create_with(store, &title, &body).map_err(said)
}

const NO_TEXT: &str = "That clip has no text to keep.";

/// The title of a note made of a picture's text when its first line is no title: a line of
/// symbols — a rule, a bullet, a stray `|` — is what Vision often reads first.
pub const IMAGE_TITLE: &str = "Text from image";

const IMAGE_HIDDEN: &str = "A hidden image's text cannot become a note. Show it first.";
const IMAGE_TOO_LARGE: &str =
    "The text in this image is too long to be a note: notes go to your other Macs when sync is on, and one this long could not be sent.";

/// A note's title made of a picture's text: the first line that is not blank, as Make a note
/// titles one ([`title_for`]) — or [`IMAGE_TITLE`] when that line has no letter or digit in it.
pub fn image_title(text: &str) -> String {
    let first = title_for(ClipKind::Text, text, None, &[]);
    if first.chars().any(char::is_alphanumeric) {
        first
    } else {
        IMAGE_TITLE.to_owned()
    }
}

/// Whether image `clip_id`'s text may become a note: there, shown, a picture, and nothing sync keeps
/// on this Mac. Asked before the picture is read, so a refusal is said at once and Vision is not run
/// for nothing — and again by [`make_note_from_image`], since the clip can change while it reads.
pub fn image_may_become_note(store: &Store, settings: &crate::settings::Settings, clip_id: &str) -> Result<(), String> {
    let image = clips::get(store, clip_id).map_err(|e| e.to_string())?.ok_or("That clip is gone.")?;
    if clips::is_secret(&image) {
        return Err(IMAGE_HIDDEN.into());
    }
    if image.kind != ClipKind::Image {
        return Err("That clip is not a picture.".into());
    }
    if let Some(why) = kept_here(&image, &excluded_apps(settings)) {
        return Err(why.image_refusal());
    }
    Ok(())
}

/// "Make a note from image text"'s write: `text`, read from image `clip_id` (`recall::image_text`),
/// made a note in one write — by Make a note's rules: never a hidden clip (by its flag as read and
/// as stored, "cannot tell" read as hidden), never one sync keeps on this Mac, and never one sync
/// could not send. Titled by [`image_title`].
pub fn make_note_from_image(
    store: &Store,
    settings: &crate::settings::Settings,
    clip_id: &str,
    text: &str,
) -> Result<notes::Note, String> {
    image_may_become_note(store, settings, clip_id)?;
    if text.trim().is_empty() {
        return Err("No text was found in this image.".into());
    }
    if text.len() as u64 > MAX_NOTE_BYTES {
        return Err(IMAGE_TOO_LARGE.into());
    }
    let title = image_title(text);
    if !syncs_whole(&title, text) {
        return Err(IMAGE_TOO_LARGE.into());
    }
    if !stored_shown(&store.conn(), clip_id)? {
        return Err(IMAGE_HIDDEN.into());
    }
    notes::create_with(store, &title, text).map_err(|e| e.to_string())
}

/// Whether the clip's stored hidden flag says shown. A clip whose metadata cannot be read may be a
/// hidden one: `clips::get` reads damaged `meta_json` as `{}`, which says "shown". The column as
/// stored, and "cannot tell" read as hidden, as `snippet_from_clip` reads it
/// (`store::snippets::metadata_says_shown`). Read under the caller's hold of the connection, with
/// the text after it (re-check #22).
fn stored_shown(conn: &rusqlite::Connection, clip_id: &str) -> Result<bool, String> {
    let shown = conn
        .query_row("SELECT meta_json FROM clips WHERE id = ?1 AND deleted_at IS NULL", [clip_id], |r| r.get::<_, String>(0))
        .optional()
        .map_err(|e| e.to_string())?
        .is_some_and(|meta| clips::may_index_contents(&meta));
    Ok(shown)
}

/// One flavour's row of a clip.
fn flavour(conn: &rusqlite::Connection, clip_id: &str, uti: &str) -> Result<Option<FlavourRow>, String> {
    conn.query_row(
        "SELECT inline_blob, file_path FROM clip_flavors WHERE clip_id = ?1 AND uti = ?2",
        rusqlite::params![clip_id, uti],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .map_err(|e| e.to_string())
}

/// The clip's plain-text flavour, read no further than one byte past [`MAX_NOTE_BYTES`] (so the
/// caller can tell "too long" from "just fits").
fn stored_text(conn: &rusqlite::Connection, clip_id: &str) -> Result<Vec<u8>, String> {
    let Some((inline, path)) = flavour(conn, clip_id, crate::capture::classify::UTI_TEXT)? else {
        return Err(NO_TEXT.into());
    };
    match (inline, path) {
        (Some(bytes), _) => Ok(bytes),
        (None, Some(path)) => read_bounded(std::path::Path::new(&path)),
        (None, None) => Err(NO_TEXT.into()),
    }
}

/// A paste from the hub into a sticky (`stickies::commands::paste_into_sticky`): the clip's plain
/// text, refused for a hidden clip — or one whose hidden flag cannot be read, the flag and the text
/// read under one hold of the store (re-check #22) — for one sync keeps on this Mac ([`kept_here`],
/// as Make a sticky refuses it: the note it lands in syncs; the bug hunt), and for text longer than
/// a note made of a clip may be.
pub fn text_for_sticky(store: &Store, settings: &crate::settings::Settings, clip_id: &str) -> Result<String, String> {
    const HIDDEN: &str =
        "A hidden clip is not put into a sticky, which keeps its note on screen. Show it first, or paste it into another app.";
    const TOO_LONG: &str = "That clip is too long to put into a sticky: notes go to your other Macs when sync is on, and \
                            one this long could not be sent.";
    const NONE: &str = "That clip has no text a sticky can hold.";
    let clip = clips::get(store, clip_id).map_err(|e| e.to_string())?.ok_or("That clip is gone.")?;
    let conn = store.conn();
    // The flag as `get` read it, and as stored now — the text read under this same hold.
    if clips::is_secret(&clip) || !stored_shown(&conn, clip_id)? {
        return Err(HIDDEN.into());
    }
    // Its own line, which the privacy census finds this gate by (`make_note` opens with the other).
    let kept_out_of_sync = kept_here(&clip, &excluded_apps(settings));
    if let Some(why) = kept_out_of_sync {
        return Err(why.refusal());
    }
    if text_bytes(&clip).is_some_and(|size| size > MAX_NOTE_BYTES) {
        return Err(TOO_LONG.into());
    }
    let bytes = stored_text(&conn, clip_id).map_err(|e| if e == NO_TEXT { NONE.to_owned() } else { e })?;
    drop(conn);
    if bytes.len() as u64 > MAX_NOTE_BYTES {
        return Err(TOO_LONG.into());
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if text.is_empty() {
        return Err(NONE.into());
    }
    Ok(text)
}

/// A flavour's row: its inline bytes, or the path of its file.
type FlavourRow = (Option<Vec<u8>>, Option<String>);

/// A note is synced whole, so one that cannot be sent cannot be made: said in what the user can
/// act on, not in bytes the note does not show.
const TOO_LARGE: &str = "That clip is too long to be a note: notes go to your other Macs when sync is on, and one this long could not be sent.";

/// Whether a note of `title` and `body` is one sync can send: each of its fields as the record sync
/// writes for it (`sync::local`'s note edits), measured by the codec itself (re-check #6).
pub fn syncs_whole(title: &str, body: &str) -> bool {
    use crate::sync::merge::{ItemEdit, ItemKey, Record};
    // An id and a counter as long as any can be, so the measure is never short.
    let item = ItemKey::new(crate::sync::local::NOTES, "00000000-0000-7000-8000-000000000000");
    [("title", title), ("body", body)].into_iter().all(|(field, value)| {
        let record = Record::ItemEdit(ItemEdit { item: item.clone(), field: field.into(), value: Some(value.to_owned()), counter: u64::MAX });
        crate::sync::codec::encode(&record, None).is_ok()
    })
}

/// A text flavour's file, read no further than a note may hold, and not through a link.
fn read_bounded(path: &std::path::Path) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| NO_TEXT.to_owned())?;
    let mut bytes = Vec::new();
    file.take(MAX_NOTE_BYTES + 1).read_to_end(&mut bytes).map_err(|_| NO_TEXT.to_owned())?;
    Ok(bytes)
}

/// Undo of "Make a note" / "Make a sticky": the note it made goes — **unless it has been written
/// since** (`made`, its `updatedAt` as made), when it is the user's words now and stays. `Ok(true)`
/// deleted, `Ok(false)` already gone.
pub fn undo(store: &Store, note_id: &str, made: &str) -> Result<bool, String> {
    match notes::delete_if_unchanged(store, note_id, made).map_err(|e| e.to_string())? {
        notes::Removed::Deleted => Ok(true),
        notes::Removed::Gone => Ok(false),
        notes::Removed::Changed(now) => {
            let name = if now.title.trim().is_empty() { "The note".to_owned() } else { format!("“{}”", now.title.trim()) };
            Err(format!("{name} was changed after it was made, so Undo left it. Delete it from Notes if you meant to."))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ClipFlavor, ClipSource};

    fn clip(kind: ClipKind, secret: bool, text_bytes: Option<u64>) -> Clip {
        Clip {
            id: "c".into(),
            kind,
            hash: "h".into(),
            preview_text: String::new(),
            flavors: text_bytes
                .map(|size| vec![ClipFlavor { uti: crate::capture::classify::UTI_TEXT.into(), byte_size: size, inline: true }])
                .unwrap_or_default(),
            source: ClipSource { bundle_id: None, app_name: None },
            first_copied_at: String::new(),
            last_copied_at: String::new(),
            copy_count: 1,
            pinned: false,
            pin_alias: None,
            meta: if secret { serde_json::json!({ "secret": true }) } else { serde_json::json!({}) },
        }
    }

    fn insert(store: &Store, kind: ClipKind, flavours: &[(&str, &[u8])], meta: serde_json::Value) -> Clip {
        clips::insert(
            store,
            &clips::NewClip {
                id: clips::new_id(),
                kind,
                hash: format!("h-{}", clips::new_id()),
                preview_text: String::from_utf8_lossy(flavours.first().map_or(&b""[..], |(_, b)| *b)).into_owned(),
                source: ClipSource { bundle_id: None, app_name: None },
                meta,
                flavors: flavours
                    .iter()
                    .map(|(uti, bytes)| clips::NewFlavor { uti: (*uti).into(), bytes: clips::FlavorBytes::Inline(bytes.to_vec()) })
                    .collect(),
                copied_at: "2026-10-30T10:00:00Z".into(),
            },
        )
        .unwrap()
    }

    const TEXT: &str = crate::capture::classify::UTI_TEXT;

    /// The settings as shipped: no app kept out of sync. Read from nowhere, never written.
    fn shipped() -> crate::settings::Settings {
        crate::settings::Settings::load(std::path::Path::new("/nonexistent/dibs-from-clip-tests"))
    }

    /// Settings with `apps` kept out of sync.
    fn excluding(apps: &[&str]) -> (tempfile::TempDir, crate::settings::Settings) {
        let dir = tempfile::tempdir().unwrap();
        let settings = crate::settings::Settings::load(dir.path());
        settings.set(crate::sync::service::EXCLUDE_APPS_KEY, serde_json::json!(apps)).unwrap();
        (dir, settings)
    }

    /// Bug class 7, and the census rows: neither verb is offered on a hidden clip; the ordinary one
    /// is the control.
    #[test]
    fn neither_verb_is_offered_on_a_hidden_clip() {
        for verb in all(std::sync::Arc::new(shipped())) {
            assert!(verb.applies_to(&clip(ClipKind::Text, false, Some(10))), "the control");
            assert!(!verb.applies_to(&clip(ClipKind::Text, true, Some(10))), "{}", verb.id());
        }
    }

    /// Offered where a note can hold the clip truthfully, and nowhere it would then refuse.
    /// With Stickies off, "Make a sticky" is not offered — a door that would make a new sticky
    /// (review focus 5) — and "Make a note" is, either way: notes are not the switch's.
    #[test]
    fn make_a_sticky_is_not_offered_while_stickies_are_off() {
        let dir = tempfile::tempdir().unwrap();
        let settings = std::sync::Arc::new(crate::settings::Settings::load(dir.path()));
        let text = clip(ClipKind::Text, false, Some(10));
        let offered_ids = |settings: &std::sync::Arc<crate::settings::Settings>| -> Vec<String> {
            all(settings.clone()).into_iter().filter(|v| v.applies_to(&text)).map(|v| v.id().to_owned()).collect()
        };
        assert_eq!(offered_ids(&settings), vec![NOTE_ID.to_owned(), STICKY_ID.to_owned()], "the control");
        settings.set(crate::stickies::commands::ENABLED_KEY, serde_json::json!(false)).unwrap();
        assert_eq!(offered_ids(&settings), vec![NOTE_ID.to_owned()]);
    }

    #[test]
    fn make_a_note_is_offered_either_way() {
        let dir = tempfile::tempdir().unwrap();
        let settings = std::sync::Arc::new(crate::settings::Settings::load(dir.path()));
        settings.set(crate::stickies::commands::ENABLED_KEY, serde_json::json!(false)).unwrap();
        let note = FromClip { which: Which::Note, settings };
        assert!(note.applies_to(&clip(ClipKind::Text, false, Some(10))));
    }

    #[test]
    fn offered_for_text_links_code_and_rich_text_and_a_file_by_its_path_never_a_picture() {
        for kind in [ClipKind::Text, ClipKind::Url, ClipKind::Code, ClipKind::Rtf, ClipKind::Html, ClipKind::Json] {
            assert!(offered(&clip(kind, false, Some(20)), &[]), "{kind:?}");
            assert!(!offered(&clip(kind, false, None), &[]), "{kind:?} with no plain text would be refused");
            assert!(!offered(&clip(kind, false, Some(MAX_NOTE_BYTES + 1)), &[]), "{kind:?} too long would be refused");
        }
        assert!(!offered(&clip(ClipKind::Image, false, Some(20)), &[]));
        let mut file = clip(ClipKind::File, false, None);
        assert!(!offered(&file, &[]), "a file clip naming no path");
        file.meta = serde_json::json!({ "filePaths": ["/Users/me/report.pdf"] });
        assert!(offered(&file, &[]));
        for kind in KINDS {
            assert_ne!(*kind, ClipKind::Image);
        }
    }

    #[test]
    fn the_title_is_the_first_line_a_links_page_title_or_a_files_name_capped() {
        assert_eq!(title_for(ClipKind::Text, "\n\n  Call the bank  \nabout the card", None, &[]), "Call the bank");
        assert_eq!(title_for(ClipKind::Url, "https://example.com/a", Some("Example — A page\n"), &[]), "Example — A page");
        assert_eq!(title_for(ClipKind::Url, "https://example.com/a", None, &[]), "https://example.com/a");
        assert_eq!(title_for(ClipKind::Url, "https://example.com/a", Some("   "), &[]), "https://example.com/a");
        let paths = vec!["/Users/me/report.pdf".to_owned(), "/Users/me/b.txt".to_owned()];
        assert_eq!(title_for(ClipKind::File, &paths.join("\n"), None, &paths[..1]), "report.pdf");
        assert_eq!(title_for(ClipKind::File, &paths.join("\n"), None, &paths), "report.pdf and 1 more");
        let long = "x".repeat(MAX_TITLE_CHARS * 2);
        assert_eq!(title_for(ClipKind::Text, &long, None, &[]).chars().count(), MAX_TITLE_CHARS);
        assert_eq!(title_for(ClipKind::Text, "a\tb", None, &[]), "ab", "no control character in a title");
    }

    /// The owner's ask, end to end in the store: the note holds the clip's text, and the clip is
    /// copied, not moved — in the history as it was, pinned as it was.
    #[test]
    fn the_note_holds_the_clips_text_and_the_clip_is_left_as_it_was() {
        let store = Store::open_in_memory().unwrap();
        let made = insert(&store, ClipKind::Text, &[(TEXT, b"Buy milk\nand eggs")], serde_json::json!({}));
        clips::set_pinned(&store, &made.id, true).unwrap();
        let before = clips::get(&store, &made.id).unwrap().unwrap();
        let note = make_note(&store, &shipped(), &made.id).unwrap();
        assert_eq!((note.title.as_str(), note.body.as_str()), ("Buy milk", "Buy milk\nand eggs"));
        assert_eq!(clips::get(&store, &made.id).unwrap().unwrap(), before, "the clip is untouched");
    }

    /// Rich text becomes what "paste without formatting" pastes: the plain-text flavour.
    #[test]
    fn rich_text_becomes_the_plain_text_paste_as_plain_gives() {
        let store = Store::open_in_memory().unwrap();
        let rich = insert(
            &store,
            ClipKind::Rtf,
            &[(TEXT, b"Quarterly plan"), (crate::capture::classify::UTI_RTF, br"{\rtf1 {\b Quarterly} plan}")],
            serde_json::json!({}),
        );
        assert_eq!(make_note(&store, &shipped(), &rich.id).unwrap().body, "Quarterly plan");
    }

    #[test]
    fn a_link_is_titled_by_its_page_when_the_copy_brought_one() {
        let store = Store::open_in_memory().unwrap();
        let link = insert(&store, ClipKind::Url, &[(TEXT, b"https://example.com/p"), (UTI_URL_NAME, b"The Page")], serde_json::json!({}));
        let note = make_note(&store, &shipped(), &link.id).unwrap();
        assert_eq!((note.title.as_str(), note.body.as_str()), ("The Page", "https://example.com/p"));
        let bare = insert(&store, ClipKind::Url, &[(TEXT, b"https://example.com/q")], serde_json::json!({}));
        assert_eq!(make_note(&store, &shipped(), &bare.id).unwrap().title, "https://example.com/q");
    }

    #[test]
    fn a_file_clip_becomes_a_note_of_its_paths() {
        let store = Store::open_in_memory().unwrap();
        let file = insert(
            &store,
            ClipKind::File,
            &[(crate::capture::classify::UTI_FILE_URL, b"file:///Users/me/report.pdf")],
            serde_json::json!({ "filePaths": ["/Users/me/report.pdf"] }),
        );
        let note = make_note(&store, &shipped(), &file.id).unwrap();
        assert_eq!((note.title.as_str(), note.body.as_str()), ("report.pdf", "/Users/me/report.pdf"));
    }

    /// The census row: by id, whatever asked — a stale list, a hand-typed command.
    #[test]
    fn a_hidden_clip_is_refused_by_id_and_nothing_is_made() {
        let store = Store::open_in_memory().unwrap();
        let hidden = insert(&store, ClipKind::Text, &[(TEXT, b"hunter2 is the password")], serde_json::json!({}));
        clips::set_secret(&store, &hidden.id, true).unwrap();
        let refused = make_note(&store, &shipped(), &hidden.id).unwrap_err();
        assert!(!refused.contains("hunter2"), "the refusal quotes nothing of the clip: {refused}");
        assert_eq!(notes::count(&store).unwrap(), 0, "nothing was made");
        clips::set_secret(&store, &hidden.id, false).unwrap();
        assert_eq!(make_note(&store, &shipped(), &hidden.id).unwrap().body, "hunter2 is the password", "the control");
    }

    /// The census row: damaged metadata reads as `{}` — "shown" — through `clips::get`, so the
    /// column is read as stored, and "cannot tell" is hidden.
    #[test]
    fn a_clip_whose_hidden_flag_cannot_be_read_is_refused() {
        let store = Store::open_in_memory().unwrap();
        let damaged = insert(&store, ClipKind::Text, &[(TEXT, b"hunter2")], serde_json::json!({}));
        store.conn().execute("UPDATE clips SET meta_json = '{\"secret\": tru' WHERE id = ?1", [&damaged.id]).unwrap();
        assert!(make_note(&store, &shipped(), &damaged.id).is_err());
        assert_eq!(notes::count(&store).unwrap(), 0);
    }

    /// Re-check #9's paste into a sticky, and its census row: a hidden clip — or one whose hidden
    /// flag cannot be read — gives a sticky none of its text; a long one is refused before it is
    /// read; a shown one is its plain text (the control).
    #[test]
    fn a_hidden_clip_gives_a_sticky_none_of_its_text() {
        let store = Store::open_in_memory().unwrap();
        let hidden = insert(&store, ClipKind::Text, &[(TEXT, b"hunter2 is the password")], serde_json::json!({}));
        clips::set_secret(&store, &hidden.id, true).unwrap();
        let refused = text_for_sticky(&store, &shipped(), &hidden.id).unwrap_err();
        assert!(refused.contains("hidden") && !refused.contains("hunter2"), "{refused}");
        let damaged = insert(&store, ClipKind::Text, &[(TEXT, b"hunter3")], serde_json::json!({}));
        store.conn().execute("UPDATE clips SET meta_json = '{\"secret\": tru' WHERE id = ?1", [&damaged.id]).unwrap();
        assert!(text_for_sticky(&store, &shipped(), &damaged.id).unwrap_err().contains("hidden"));
        let long = vec![b'x'; usize::try_from(MAX_NOTE_BYTES).unwrap() + 1];
        let over = insert(&store, ClipKind::Text, &[(TEXT, &long)], serde_json::json!({}));
        assert!(text_for_sticky(&store, &shipped(), &over.id).unwrap_err().contains("too long"));
        assert!(text_for_sticky(&store, &shipped(), "no-such-clip").is_err());
        clips::set_secret(&store, &hidden.id, false).unwrap();
        assert_eq!(text_for_sticky(&store, &shipped(), &hidden.id).unwrap(), "hunter2 is the password", "the control");
    }

    #[test]
    fn a_clip_too_long_or_with_no_text_is_refused_and_nothing_is_made() {
        let store = Store::open_in_memory().unwrap();
        let blank = insert(&store, ClipKind::Text, &[(TEXT, b"   \n ")], serde_json::json!({}));
        assert!(make_note(&store, &shipped(), &blank.id).is_err());
        let long = vec![b'x'; usize::try_from(MAX_NOTE_BYTES).unwrap() + 1];
        let over = insert(&store, ClipKind::Text, &[(TEXT, &long)], serde_json::json!({}));
        assert!(make_note(&store, &shipped(), &over.id).unwrap_err().contains("too long"));
        assert_eq!(notes::count(&store).unwrap(), 0);
        assert!(make_note(&store, &shipped(), "no-such-clip").is_err());
    }

    /// Re-check #5, the orchestrator's ruling: a note syncs, so a clip sync keeps on this Mac does
    /// not become one — copied from an app kept out of sync, made from one, or made from a clip
    /// that never leaves. Neither offered nor made, with the reason; a file clip's paths stay
    /// allowed, and an ordinary clip from another app is the control.
    #[test]
    fn a_clip_sync_keeps_on_this_mac_is_neither_offered_nor_made_a_note() {
        let (_dir, settings) = excluding(&["com.work.vault"]);
        let excluded = vec!["com.work.vault".to_owned()];
        let mut from_work = clip(ClipKind::Text, false, Some(10));
        from_work.source = ClipSource { bundle_id: Some("com.work.vault".into()), app_name: Some("Vault".into()) };
        assert!(!offered(&from_work, &excluded));
        assert_eq!(kept_here(&from_work, &excluded), Some(KeptHere::App("Vault".into())));
        let mut made_from_work = clip(ClipKind::Text, false, Some(10));
        made_from_work.meta = serde_json::json!({ "derivedFromApps": ["com.work.vault"] });
        assert!(!offered(&made_from_work, &excluded));
        let mut made_from_kept = clip(ClipKind::Text, false, Some(10));
        made_from_kept.meta = serde_json::json!({ "syncKeptHere": true });
        assert!(!offered(&made_from_kept, &excluded));
        let mut file = clip(ClipKind::File, false, None);
        file.source = from_work.source.clone();
        file.meta = serde_json::json!({ "filePaths": ["/Users/me/plan.pdf"] });
        assert!(offered(&file, &excluded), "a note of paths is text the user chose to keep");
        let mut elsewhere = clip(ClipKind::Text, false, Some(10));
        elsewhere.source = ClipSource { bundle_id: Some("com.apple.Safari".into()), app_name: Some("Safari".into()) };
        assert!(offered(&elsewhere, &excluded), "the control");

        let store = Store::open_in_memory().unwrap();
        let kept = clips::insert(
            &store,
            &clips::NewClip {
                id: clips::new_id(),
                kind: ClipKind::Text,
                hash: "h-work".into(),
                preview_text: "the work password".into(),
                source: ClipSource { bundle_id: Some("com.work.vault".into()), app_name: Some("Vault".into()) },
                meta: serde_json::json!({}),
                flavors: vec![clips::NewFlavor { uti: TEXT.into(), bytes: clips::FlavorBytes::Inline(b"the work password".to_vec()) }],
                copied_at: "2026-10-30T10:00:00Z".into(),
            },
        )
        .unwrap();
        let refused = make_note(&store, &settings, &kept.id).unwrap_err();
        assert!(refused.contains("Vault") && refused.contains("keep out of sync"), "{refused}");
        assert!(!refused.contains("password"), "the refusal quotes nothing of the clip");
        assert_eq!(notes::count(&store).unwrap(), 0, "nothing was made");
    }

    /// 0.5.0 (spec §6 item 2): a clip from a password manager — recorded because the user turned
    /// "Never capture from password managers" off — never syncs, and a note, a sticky or a snippet
    /// would carry its text to every other Mac. So none is offered or made, whatever
    /// `sync.excludeApps` says: these lists are empty here.
    #[test]
    fn a_password_managers_clip_cannot_become_a_note_a_sticky_or_a_snippet() {
        let settings = std::sync::Arc::new(shipped());
        let mut from_passwords = clip(ClipKind::Text, false, Some(10));
        from_passwords.source = ClipSource { bundle_id: Some("com.apple.passwords".into()), app_name: None };
        let expected = KeptHere::Uncertain(crate::capture::secrecy::Uncertain::PasswordManager {
            bundle_id: "com.apple.Passwords".into(),
        });
        assert_eq!(kept_here(&from_passwords, &[]), Some(expected.clone()));
        for verb in all(settings.clone()).into_iter().chain(crate::snippets::verbs::all(settings.clone())) {
            assert!(!verb.applies_to(&from_passwords), "{} is offered on a password manager's clip", verb.id());
        }
        // A clip made from one, before 0.5.0 marked nothing kept here, is still kept by its app —
        // and said to be made from something kept here: it did not come from 1Password.
        let mut made_from = clip(ClipKind::Text, false, Some(10));
        made_from.meta = serde_json::json!({ "derivedFromApps": ["com.1password.1password"] });
        assert_eq!(kept_here(&made_from, &[]), Some(KeptHere::Source), "made from a password manager's clip");

        let store = Store::open_in_memory().unwrap();
        let mut kept = insert(&store, ClipKind::Text, &[(TEXT, b"hunter2")], serde_json::json!({}));
        store.conn().execute("UPDATE clips SET source_bundle_id = 'com.apple.Passwords' WHERE id = ?1", [&kept.id]).unwrap();
        kept = clips::get(&store, &kept.id).unwrap().unwrap();
        assert_eq!(kept_here(&kept, &[]), Some(expected));
        // The bug hunt: ↵ from the hub into a sticky put a password manager's clip into a synced note,
        // where Make a sticky refuses it.
        assert_eq!(text_for_sticky(&store, &settings, &kept.id).unwrap_err(), make_note(&store, &settings, &kept.id).unwrap_err());
        let refused = make_note(&store, &settings, &kept.id).unwrap_err();
        assert_eq!(
            refused,
            "This clip came from Passwords, a password manager, and notes go to your other Macs when sync is on — so it \
             cannot become a note."
        );
        assert_eq!(notes::count(&store).unwrap(), 0, "nothing was made");
    }

    /// Review M7: an app kept out of sync is matched as sync matches it — trimmed, ignoring case
    /// (`sync::local::Policy::excludes_app`). Matched exactly, a hand-typed `com.Work.Vault ` kept
    /// the clip off the Nest and still offered Make a note, whose note synced.
    #[test]
    fn an_app_kept_out_of_sync_is_matched_as_sync_matches_it() {
        let excluded = vec![" com.Work.Vault ".to_owned()];
        let mut from_work = clip(ClipKind::Text, false, Some(10));
        from_work.source = ClipSource { bundle_id: Some("com.work.vault".into()), app_name: Some("Vault".into()) };
        assert_eq!(kept_here(&from_work, &excluded), Some(KeptHere::App("Vault".into())));
        let mut made_from = clip(ClipKind::Text, false, Some(10));
        made_from.meta = serde_json::json!({ "derivedFromApps": ["COM.WORK.VAULT"] });
        assert_eq!(kept_here(&made_from, &excluded), Some(KeptHere::App("COM.WORK.VAULT".into())));
        assert_eq!(kept_here(&from_work, &[" ".to_owned()]), None, "a blank entry matches nothing");
    }

    /// The same for a copy an app marked concealed and an exception let in — a Firefox private
    /// window's — which Dibs cannot tell from a password.
    #[test]
    fn a_marked_clip_cannot_become_a_note_a_sticky_or_a_snippet() {
        let settings = std::sync::Arc::new(shipped());
        let mut marked = clip(ClipKind::Text, false, Some(10));
        marked.source = ClipSource { bundle_id: Some("org.mozilla.firefox".into()), app_name: Some("Firefox".into()) };
        marked.meta = serde_json::json!({ "markedConcealed": true });
        assert_eq!(kept_here(&marked, &[]), Some(KeptHere::Uncertain(crate::capture::secrecy::Uncertain::MarkedConcealed)));
        for verb in all(settings.clone()).into_iter().chain(crate::snippets::verbs::all(settings.clone())) {
            assert!(!verb.applies_to(&marked), "{} is offered on a marked clip", verb.id());
        }
        assert_eq!(
            KeptHere::Uncertain(crate::capture::secrecy::Uncertain::MarkedConcealed).refusal(),
            "This clip was marked private by the app it came from, and notes go to your other Macs when sync is on — so \
             it cannot become a note."
        );
        let mut unmarked = marked.clone();
        unmarked.meta = serde_json::json!({});
        assert_eq!(kept_here(&unmarked, &[]), None, "the control: the same app's ordinary copy");
    }

    /// The re-check of st040 (PROBE-5): a note sync cannot send is not made. A JSON document of
    /// about 900 KB was under the old 1 MiB cap and over what one synced record holds, escaped; and
    /// text of control characters under the offered bound escapes to six bytes a character. Refused,
    /// both, saying why; what is made is always one sync can send.
    #[test]
    fn a_note_made_from_a_clip_is_always_one_sync_can_send() {
        let store = Store::open_in_memory().unwrap();
        let json = "    \"key\": \"value\",\n".repeat(45_000);
        let big = insert(&store, ClipKind::Json, &[(TEXT, json.as_bytes())], serde_json::json!({}));
        assert!(make_note(&store, &shipped(), &big.id).unwrap_err().contains("could not be sent"));
        let controls = "\u{1}".repeat(400_000);
        let escaped = insert(&store, ClipKind::Text, &[(TEXT, format!("start\n{controls}").as_bytes())], serde_json::json!({}));
        assert!(make_note(&store, &shipped(), &escaped.id).unwrap_err().contains("could not be sent"));
        assert_eq!(notes::count(&store).unwrap(), 0);
        let lines = "a line\n".repeat(60_000);
        let fits = insert(&store, ClipKind::Text, &[(TEXT, lines.as_bytes())], serde_json::json!({}));
        let note = make_note(&store, &shipped(), &fits.id).expect("under the bound and sendable");
        assert!(syncs_whole(&note.title, &note.body));
    }

    /// An image clip, as capture keeps a screenshot, copied from `app`.
    fn picture(store: &Store, app: Option<(&str, &str)>) -> Clip {
        clips::insert(
            store,
            &clips::NewClip {
                id: clips::new_id(),
                kind: ClipKind::Image,
                hash: format!("h-{}", clips::new_id()),
                preview_text: "PNG image 800×600".into(),
                source: ClipSource { bundle_id: app.map(|(b, _)| b.to_owned()), app_name: app.map(|(_, n)| n.to_owned()) },
                meta: serde_json::json!({}),
                flavors: vec![clips::NewFlavor { uti: "public.png".into(), bytes: clips::FlavorBytes::Inline(b"png".to_vec()) }],
                copied_at: "2026-11-01T10:00:00Z".into(),
            },
        )
        .unwrap()
    }

    /// "Make a note from image text": the text read from the picture, titled by its first line —
    /// capped as Make a note caps one — or "Text from image" when that line is no title. The picture
    /// is left as it was.
    #[test]
    fn an_images_text_becomes_a_note_titled_by_its_first_line() {
        let store = Store::open_in_memory().unwrap();
        let shot = picture(&store, None);
        let before = clips::get(&store, &shot.id).unwrap().unwrap();
        let note = make_note_from_image(&store, &shipped(), &shot.id, "Boarding pass\nDXB to LHR\n\nGate 22").unwrap();
        assert_eq!((note.title.as_str(), note.body.as_str()), ("Boarding pass", "Boarding pass\nDXB to LHR\n\nGate 22"));
        assert_eq!(clips::get(&store, &shot.id).unwrap().unwrap(), before, "the picture is untouched");
        assert_eq!(make_note_from_image(&store, &shipped(), &shot.id, "• • •\nThe agenda").unwrap().title, IMAGE_TITLE);
        assert_eq!(make_note_from_image(&store, &shipped(), &shot.id, "|\n").unwrap().title, IMAGE_TITLE);
        let long = format!("{}\nmore", "word ".repeat(100));
        assert_eq!(make_note_from_image(&store, &shipped(), &shot.id, &long).unwrap().title.chars().count(), MAX_TITLE_CHARS - 1, "capped, trimmed");
        assert_eq!(image_title("Total — 120 AED"), "Total — 120 AED");
    }

    /// The census row: a hidden picture's text becomes no note, by id — and neither does one whose
    /// hidden flag cannot be read. The refusal quotes nothing.
    #[test]
    fn a_hidden_images_text_is_refused_by_id_and_nothing_is_made() {
        let store = Store::open_in_memory().unwrap();
        let shot = picture(&store, None);
        clips::set_secret(&store, &shot.id, true).unwrap();
        let refused = make_note_from_image(&store, &shipped(), &shot.id, "hunter2").unwrap_err();
        assert!(refused.contains("hidden") && !refused.contains("hunter2"), "{refused}");
        assert!(image_may_become_note(&store, &shipped(), &shot.id).is_err(), "refused before it is read");
        let damaged = picture(&store, None);
        store.conn().execute("UPDATE clips SET meta_json = '{\"secret\": tru' WHERE id = ?1", [&damaged.id]).unwrap();
        assert!(make_note_from_image(&store, &shipped(), &damaged.id, "hunter3").unwrap_err().contains("hidden"));
        assert_eq!(notes::count(&store).unwrap(), 0, "nothing was made");
        clips::set_secret(&store, &shot.id, false).unwrap();
        assert_eq!(make_note_from_image(&store, &shipped(), &shot.id, "hunter2").unwrap().body, "hunter2", "the control");
    }

    /// A note syncs: a picture copied from an app kept out of sync gives no note — refused before
    /// Vision reads it, saying why.
    #[test]
    fn an_image_from_an_app_kept_out_of_sync_does_not_become_a_note() {
        let (_dir, settings) = excluding(&["com.work.vault"]);
        let store = Store::open_in_memory().unwrap();
        let shot = picture(&store, Some(("com.work.vault", "Vault")));
        let refused = image_may_become_note(&store, &settings, &shot.id).unwrap_err();
        assert!(refused.contains("Vault") && refused.contains("keep out of sync") && refused.contains("its text"), "{refused}");
        assert!(make_note_from_image(&store, &settings, &shot.id, "the work password").is_err());
        assert_eq!(notes::count(&store).unwrap(), 0);
        let elsewhere = picture(&store, Some(("com.apple.screencaptureui", "Screenshot")));
        assert!(make_note_from_image(&store, &settings, &elsewhere.id, "a meeting").is_ok(), "the control");
    }

    /// Capped at what sync can send, measured by the codec, as Make a note is; and text is never
    /// made into a note that is not one.
    #[test]
    fn an_images_text_too_long_to_sync_or_with_no_words_is_refused() {
        let store = Store::open_in_memory().unwrap();
        let shot = picture(&store, None);
        let long = "x".repeat(usize::try_from(MAX_NOTE_BYTES).unwrap() + 1);
        assert!(make_note_from_image(&store, &shipped(), &shot.id, &long).unwrap_err().contains("could not be sent"));
        let escaped = format!("start\n{}", "\u{1}".repeat(400_000));
        assert!(make_note_from_image(&store, &shipped(), &shot.id, &escaped).unwrap_err().contains("could not be sent"));
        assert!(make_note_from_image(&store, &shipped(), &shot.id, "  \n ").is_err());
        assert_eq!(notes::count(&store).unwrap(), 0);
        let text = insert(&store, ClipKind::Text, &[(TEXT, b"words")], serde_json::json!({}));
        assert!(make_note_from_image(&store, &shipped(), &text.id, "words").unwrap_err().contains("not a picture"));
    }

    /// Undo takes back the note it made — and never words typed into it since.
    #[test]
    fn undo_deletes_the_note_it_made_and_keeps_one_written_since() {
        let store = Store::open_in_memory().unwrap();
        let source = insert(&store, ClipKind::Text, &[(TEXT, b"a reminder")], serde_json::json!({}));
        let made = make_note(&store, &shipped(), &source.id).unwrap();
        assert_eq!(undo(&store, &made.id, &made.updated_at), Ok(true));
        assert_eq!(undo(&store, &made.id, &made.updated_at), Ok(false), "already gone: nothing to do");

        let again = make_note(&store, &shipped(), &source.id).unwrap();
        notes::update(&store, &again.id, "a reminder", "a reminder, and mine").unwrap();
        let refused = undo(&store, &again.id, &again.updated_at).unwrap_err();
        assert!(refused.contains("“a reminder”") && refused.contains("Undo left it"), "{refused}");
        assert_eq!(notes::count(&store).unwrap(), 1, "kept");
        assert!(clips::get(&store, &source.id).unwrap().is_some(), "and the clip is still in the history");
    }
}
