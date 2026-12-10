//! Stickies: a note kept on screen in a small window of its own, and brought back where it was
//! left at the next launch.
//!
//! "a 'sticky', so i can create a note and make it 'sticky' and then it will sit on screen the
//! whole time and when i reopen [Dibs] on reboot or whatever then the sticky/s will open again,
//! then i can toggle them to smaller so only their heading stays" — the owner, 2026-10-30.
//!
//! ## What is stored, and where
//!
//! **The layout only, never the note.** A sticky is a note: its title and body live in
//! `dibs.db`'s `notes` table and are read and written through the same `store::notes` calls the
//! Notes editor uses. What this module keeps is how each sticky sits on screen — its frame, whether
//! it is folded to its header, whether it floats and follows the Spaces, its colour — in
//! `stickies.json` beside the database (`SIDECAR`). A sidecar rather than a migration, so a
//! release with stickies changes nothing in the history's schema, and so erasing the history
//! leaves it alone exactly as it leaves the notes alone.
//!
//! The file holds note ids and numbers. No text from a note is ever written to it (asserted by
//! `the_sidecar_never_holds_a_notes_text`).
//!
//! ## Written whole, by rename
//!
//! `private_files::replace` with `Flush::ToStableStorage`: a sibling `.tmp`, flushed to the media,
//! then renamed into place, 0600. A reader — the next launch, after a power cut too — sees the old
//! file or the new one, never half of one. `Flush::No` would have been cheaper and can leave an
//! *empty* file after a power loss, which here would read as "no stickies": every sticky gone
//! from the screen on the reboot the owner named.
//!
//! ## A file that will not read is set aside, not deleted
//!
//! A damaged `stickies.json` (hand-edited, truncated by a disk error) is renamed to
//! `stickies.json.unreadable` and Dibs starts with no stickies — the notes are all still in
//! Notes — and says so once (`Stickies::take_notice`). AGENTS.md §1.6: quarantine, keep going,
//! say so.
//!
//! ## Bounded
//!
//! [`MAX_STICKIES`] windows at most, and a read of at most [`MAX_SIDECAR_BYTES`]: every sticky is
//! a webview, and a sidecar edited to list ten thousand would otherwise open ten thousand of them at
//! launch.
//!
//! ## The pure part and the shell
//!
//! Placement ([`default_frame`], [`place_on_screen`]), the file format and the service are here and
//! asserted without a window server. The windows themselves are `commands.rs`, and the AppKit
//! flags `platform/macos/stickies.rs`.

pub mod commands;
pub mod from_clip;

use crate::platform::geometry::{self, Rect};
use crate::private_files;
use serde::{Deserialize, Serialize};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The sidecar's name, beside `dibs.db` in the app's data directory.
pub const SIDECAR: &str = "stickies.json";

/// Where an unreadable sidecar is moved, so nothing the user had is deleted to recover.
pub const QUARANTINE: &str = "stickies.json.unreadable";

/// The most stickies on screen at once.
///
/// Each is a window with a webview of its own — tens of megabytes apiece — so a bound is a
/// promise about memory as much as about clutter. Fifty is far past what fits on a screen and
/// leaves room for a wall of reminders.
pub const MAX_STICKIES: usize = 50;

/// The largest sidecar read. Fifty entries are about 15 KB; anything near this is not ours.
pub const MAX_SIDECAR_BYTES: u64 = 256 * 1024;

/// What the bound says when it is reached — on screen, where the user is looking (§1.1).
pub const LIMIT_MESSAGE: &str =
    "Dibs keeps at most 50 stickies, shown or hidden. Close one (its note stays in Notes) to make another.";

/// Where the notes are named whose sticky held typing it could not write when Dibs quit without
/// being able to ask it (a logout, an update): note ids only, never text, and read once at the
/// next launch to say what was not kept ([`HeldRecord`]).
pub const HELD_RECORD: &str = "stickies-unsaved.json";

/// The height a folded sticky keeps: its header, and nothing under it. Points.
pub const HEADER_HEIGHT: f64 = 30.0;

/// A new sticky's size, in points: room for a heading and a short list.
pub const DEFAULT_SIZE: (f64, f64) = (260.0, 220.0);

/// The smallest a sticky can be dragged to, in points. Narrower and the header's buttons overlap
/// the title; shorter is what folding is for.
pub const MIN_SIZE: (f64, f64) = (180.0, 90.0);

/// The sidecar's format version. Readers ignore fields they do not know, so 0.4.0 can add one.
const VERSION: u32 = 1;

/// A sticky's colour. The six Apple's Stickies offers, near enough, so the owner's habit carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Colour {
    #[default]
    Yellow,
    Blue,
    Green,
    Pink,
    Purple,
    Grey,
}

/// A window's frame in logical points, top-left origin — `geometry::Rect`'s space, so a frame
/// saved on a Retina display comes back the same size on a 1× one (the panel's lesson, D-0.1.6).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Frame {
    pub fn rect(&self) -> Rect {
        Rect::new(self.x, self.y, self.width, self.height)
    }

    pub fn from_rect(rect: Rect) -> Self {
        Self { x: rect.x, y: rect.y, width: rect.width, height: rect.height }
    }

    /// Every number finite and the size positive: what a hand-edited file must hold to be placed.
    fn is_sane(&self) -> bool {
        [self.x, self.y, self.width, self.height].iter().all(|v| v.is_finite())
            && self.width > 0.0
            && self.height > 0.0
    }
}

fn yes() -> bool {
    true
}

/// How one sticky sits on screen. Everything but the note.
///
/// `frame` is the **unfolded** frame: folding changes the window's height and not this, so
/// unfolding puts back the size the user chose.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layout {
    pub frame: Frame,
    #[serde(default)]
    pub collapsed: bool,
    /// Floats over other apps' windows. On by default: the point of a sticky is that it is seen.
    #[serde(default = "yes")]
    pub on_top: bool,
    /// On every Space, the one the user is looking at included. On by default, for the same reason.
    #[serde(default = "yes")]
    pub all_spaces: bool,
    #[serde(default)]
    pub colour: Colour,
    /// See-through while another window has the keyboard.
    #[serde(default)]
    pub translucent: bool,
}

impl Layout {
    pub fn new(frame: Frame) -> Self {
        Self {
            frame,
            collapsed: false,
            on_top: true,
            all_spaces: true,
            colour: Colour::Yellow,
            translucent: false,
        }
    }

    /// The window's height as drawn: the header alone while folded.
    pub fn drawn_height(&self) -> f64 {
        if self.collapsed {
            HEADER_HEIGHT
        } else {
            self.frame.height
        }
    }
}

/// One sticky: which note, and how it sits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub note_id: String,
    #[serde(flatten)]
    pub layout: Layout,
}

/// The file, as written.
#[derive(Debug, Serialize, Deserialize)]
struct SidecarFile {
    version: u32,
    #[serde(default)]
    stickies: Vec<Entry>,
}

/// A change the sticky's own header asks for. `None` leaves a field as it is.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Change {
    pub collapsed: Option<bool>,
    pub on_top: Option<bool>,
    pub all_spaces: Option<bool>,
    pub colour: Option<Colour>,
    pub translucent: Option<bool>,
}

impl Change {
    pub fn apply(&self, layout: &mut Layout) {
        if let Some(v) = self.collapsed {
            layout.collapsed = v;
        }
        if let Some(v) = self.on_top {
            layout.on_top = v;
        }
        if let Some(v) = self.all_spaces {
            layout.all_spaces = v;
        }
        if let Some(v) = self.colour {
            layout.colour = v;
        }
        if let Some(v) = self.translucent {
            layout.translucent = v;
        }
    }
}

/// Whether `id` can name a window. Note ids are uuidv7s (`store::notes::new_id`); anything else —
/// a hand-edited sidecar, a page asking for `../` — is refused before it reaches a window label or
/// a URL.
pub fn is_note_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The window label of note `id`'s sticky. Only for ids [`is_note_id`] accepts.
pub fn label_for(id: &str) -> String {
    format!("{LABEL_PREFIX}{id}")
}

/// Every sticky window's label starts with this; `capabilities/stickies.json` grants `sticky-*`.
pub const LABEL_PREFIX: &str = "sticky-";

/// The note a window label names, if it is a sticky's.
pub fn note_for_label(label: &str) -> Option<&str> {
    label.strip_prefix(LABEL_PREFIX).filter(|id| is_note_id(id))
}

/// The smallest a sticky's window may be made, in height: its header alone while folded, room to
/// read unfolded ([`MIN_SIZE`]).
pub fn min_height(collapsed: bool) -> f64 {
    if collapsed {
        HEADER_HEIGHT
    } else {
        MIN_SIZE.1
    }
}

/// What a note is called on screen — its title, else its first line, else "Empty note" — as the
/// webview's `noteTitle` says it, for a sentence Rust says about one.
pub fn note_name(note: &crate::store::notes::Note) -> String {
    let title = note.title.trim();
    if !title.is_empty() {
        return title.to_owned();
    }
    note.body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        // A joined emoji is one visible mark and several scalar values. Truncating by `char`
        // changed a family into one person in the sticky header. Walk grapheme boundaries while
        // retaining the 200-character bound, as board names do, so one pathological cluster
        // cannot turn a fallback title into an unbounded string.
        .map(|line| {
            use unicode_segmentation::UnicodeSegmentation as _;
            let mut kept = String::new();
            let mut chars = 0;
            for grapheme in line.graphemes(true) {
                let next = grapheme.chars().count();
                if chars + next > 200 {
                    break;
                }
                kept.push_str(grapheme);
                chars += next;
            }
            if kept.is_empty() {
                // The first grapheme alone can exceed the scalar cap (one base plus hundreds of
                // combining marks). Keeping it makes the cap a lie; dropping it must not make the
                // sticky nameless.
                "Untitled note".to_owned()
            } else {
                kept
            }
        })
        .unwrap_or_else(|| "Empty note".to_owned())
}

/// Where a new sticky goes on `visible` (a screen's visible frame): near its top-right corner, each
/// further one stepped down and left so a new one never lands exactly on the last.
pub fn default_frame(existing: usize, visible: Rect) -> Frame {
    const MARGIN: f64 = 24.0;
    const STEP: (f64, f64) = (26.0, 30.0);
    // Ten steps and round again: the eleventh lands back near the corner rather than walking off
    // the screen's bottom-left.
    let step = (existing % 10) as f64;
    let (width, height) = DEFAULT_SIZE;
    let desired = Rect::new(
        visible.right() - width - MARGIN - step * STEP.0,
        visible.y + MARGIN + step * STEP.1,
        width,
        height,
    );
    Frame::from_rect(geometry::clamp_into(desired, visible))
}

/// Put a remembered frame back on a screen that exists now.
///
/// `screens` pairs each display's full frame with its visible frame, primary first — the shape
/// `geometry::after_screens_changed` takes. A frame wholly inside a display's visible area is left
/// exactly where the user put it. One that is not — its display unplugged, a resolution dropped, a
/// hand-edited number — goes into the display holding most of it, or the primary when it is on
/// none, shrunk if it must be. A frame that is not a frame (NaN, a negative size) starts again at
/// the primary's default place. No screens at all: left alone, and placed when one appears.
///
/// **Never smaller than [`MIN_SIZE`]**, wherever it is, unless the screen itself is smaller: a
/// frame saved on another display, or edited by hand, can be a sliver with a header too small to
/// grab, and the window would be built at it (`set_frame` does not ask AppKit's minimum).
pub fn place_on_screen(frame: Frame, screens: &[(Rect, Rect)]) -> Frame {
    if !frame.is_sane() {
        return match screens.first() {
            Some((_, primary_visible)) => default_frame(0, *primary_visible),
            None => frame,
        };
    }
    let rect = frame.rect();
    let at_least = Rect::new(rect.x, rect.y, rect.width.max(MIN_SIZE.0), rect.height.max(MIN_SIZE.1));
    let Some((_, primary_visible)) = screens.first() else {
        return Frame::from_rect(at_least);
    };
    if screens.iter().any(|(_, visible)| at_least.is_inside(visible)) {
        return Frame::from_rect(at_least);
    }
    let frames: Vec<Rect> = screens.iter().map(|(full, _)| *full).collect();
    let index = geometry::screen_holding_most_of(at_least, &frames).unwrap_or(0);
    let visible = screens.get(index).map_or(*primary_visible, |(_, visible)| *visible);
    Frame::from_rect(geometry::clamp_into(at_least, visible))
}

/// What an open sticky does about a note a sync round wrote or removed ([`follow_synced`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Follow {
    /// Its note was deleted on another Mac: the sticky goes with it, as with a delete here.
    Close(String),
    /// Its note was changed on another Mac: the sticky reads it again (`StickySurface`).
    Reread(String),
}

/// The stickies' answer to a sync round: a removed note's sticky closes and a rewritten note's
/// sticky reads it again, so none goes on showing words its note no longer holds — or a note that
/// is gone. A note that is no sticky asks nothing; each sticky is answered once, by the last thing
/// the round did to its note.
pub fn follow_synced(stickies: &Stickies, applied: &[crate::sync::store_history::NoteApplied]) -> Vec<Follow> {
    use crate::sync::store_history::NoteApplied;
    // The stickies first — at most `MAX_STICKIES`, under one lock — so a round that wrote every
    // note of a large history costs one pass over what it applied, not a search of it per note.
    let ours: std::collections::HashSet<String> = stickies.entries().into_iter().map(|entry| entry.note_id).collect();
    let mut last: Vec<(&str, bool)> = Vec::new();
    for change in applied {
        let (id, removed) = match change {
            NoteApplied::Written(id) => (id.as_str(), false),
            NoteApplied::Removed(id) => (id.as_str(), true),
        };
        if !ours.contains(id) {
            continue;
        }
        match last.iter_mut().find(|(seen, _)| *seen == id) {
            Some(entry) => entry.1 = removed,
            None => last.push((id, removed)),
        }
    }
    last.into_iter()
        .map(|(id, removed)| if removed { Follow::Close(id.to_owned()) } else { Follow::Reread(id.to_owned()) })
        .collect()
}

/// What a sticky's window does when something outside its page asks it to close
/// (`WindowEvent::CloseRequested`): ⌘W from the window menu, the system's own close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnClose {
    /// Held for the page, which writes what is pending and then closes (`sticky_close`).
    AskThePage,
    /// Closed now.
    Let,
}

/// The re-check's open item 4. A close from outside the page is held for the page — **except**
/// when Dibs is quitting, where nothing may hold the way out (the page saved on its blur and
/// the frames are written by `save_now`), and when the note is no sticky any more (deleted here or
/// on another Mac): there is nothing to save, and a page that no longer answers would otherwise
/// keep its window on screen for good.
pub fn on_close(exiting: bool, still_a_sticky: bool) -> OnClose {
    if exiting || !still_a_sticky {
        OnClose::Let
    } else {
        OnClose::AskThePage
    }
}

/// Why a sticky could not be made or kept. The message is the user's to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StickyError {
    /// [`MAX_STICKIES`] are on screen.
    Limit,
    /// The id cannot be a note's.
    BadId,
    /// The sidecar could not be written. The change is in effect for this session.
    NotSaved(String),
}

impl std::fmt::Display for StickyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Limit => f.write_str(LIMIT_MESSAGE),
            Self::BadId => f.write_str("That is not a note Dibs can make a sticky of."),
            Self::NotSaved(e) => write!(
                f,
                "The sticky is on screen, but where it sits could not be saved, so the next launch \
                 may not bring it back: {e}"
            ),
        }
    }
}

/// The stickies of this Mac: the list, in the order they were made, and the file behind it.
///
/// ## Two locks, and the write under only one of them
///
/// The list's lock (`list`) is taken for every frame of a drag, on the main thread
/// ([`Self::moved`], from a window event), so it is never held across the write: a write is a file
/// flushed to the media and a rename, tens of milliseconds on a busy disk, and the window being
/// dragged would stutter for each. A change takes the list's lock, makes its change and its bytes
/// and a generation number, and lets go; the write itself is under the writer's lock (`written`),
/// which remembers the generation on disk and writes nothing older — so two writers can still
/// never put an older list over a newer one, whichever reaches the disk first.
pub struct Stickies {
    path: PathBuf,
    list: Mutex<List>,
    /// The generation on disk; held across a write, and only a write.
    written: Mutex<u64>,
    /// How the bytes reach the file — `private_files::replace`, flushed — or, in a test, a writer
    /// that waits on the test's word.
    write: Writer,
    /// Said once, then taken: the sidecar would not read and was set aside.
    notice: Mutex<Option<String>>,
}

/// How a list's bytes reach the file ([`write_flushed`]).
type Writer = Box<dyn Fn(&Path, &[u8]) -> Result<(), StickyError> + Send + Sync>;

/// The list as it is now, and how many changes to it have been asked to be written.
struct List {
    entries: Vec<Entry>,
    generation: u64,
}

impl List {
    /// The bytes to write for the list as it is now, and their generation — taken under the list's
    /// lock, so generations are in the order the changes were made.
    fn snapshot(&mut self) -> Result<(u64, Vec<u8>), StickyError> {
        let file = SidecarFile { version: VERSION, stickies: self.entries.clone() };
        let bytes = serde_json::to_vec_pretty(&file).map_err(|e| StickyError::NotSaved(e.to_string()))?;
        self.generation += 1;
        Ok((self.generation, bytes))
    }
}

/// The lock, through a poisoned mutex too: the list is plain data and a panic elsewhere cannot leave
/// it half-written.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The write: a sibling `.tmp`, flushed to the media, renamed into place, 0600 (the module's
/// header says why flushed).
fn write_flushed(path: &Path, bytes: &[u8]) -> Result<(), StickyError> {
    match private_files::replace(path, bytes, private_files::Flush::ToStableStorage) {
        Ok(private_files::Replaced::Done) => Ok(()),
        // In place for every reader; only a power cut could bring the old one back.
        Ok(private_files::Replaced::NotFlushed(e)) => {
            tracing::warn!("stickies: written, but the rename may not survive a power loss: {e}");
            Ok(())
        }
        Err(e) => Err(StickyError::NotSaved(e.to_string())),
    }
}

impl Stickies {
    /// Read `dir/stickies.json`. A missing file is no stickies; an unreadable one is set aside to
    /// [`QUARANTINE`] and is no stickies, with a notice.
    pub fn load(dir: &Path) -> Self {
        Self::load_writing_with(dir, Box::new(write_flushed))
    }

    fn load_writing_with(dir: &Path, write: Writer) -> Self {
        let path = dir.join(SIDECAR);
        let (entries, notice) = match read_sidecar(&path) {
            Ok((entries, 0)) => (entries, None),
            Ok((entries, left)) => {
                let said = format!(
                    "stickies.json lists {} stickies, and Dibs opens at most {MAX_STICKIES}, so {left} stayed \
                     closed and their places will not be kept. Their notes are all in Notes.",
                    entries.len() + left
                );
                tracing::warn!("stickies: {left} over the bound stayed closed");
                (entries, Some(said))
            }
            Err(ReadError::Missing) => (Vec::new(), None),
            Err(ReadError::Unreadable(why)) => {
                let aside = quarantine_path(dir);
                let said = match std::fs::rename(&path, &aside) {
                    Ok(()) => format!(
                        "Your stickies' places could not be read ({why}), so none were reopened. \
                         Their notes are all in Notes; the file was kept as {}.",
                        aside.display()
                    ),
                    Err(e) => format!(
                        "Your stickies' places could not be read ({why}), so none were reopened, \
                         and the file could not be set aside ({e}). Their notes are all in Notes."
                    ),
                };
                tracing::warn!("{said}");
                (Vec::new(), Some(said))
            }
        };
        Self {
            path,
            list: Mutex::new(List { entries, generation: 0 }),
            written: Mutex::new(0),
            write,
            notice: Mutex::new(notice),
        }
    }

    /// Every sticky, in the order they were made.
    pub fn entries(&self) -> Vec<Entry> {
        lock(&self.list).entries.clone()
    }

    pub fn count(&self) -> usize {
        lock(&self.list).entries.len()
    }

    pub fn get(&self, note_id: &str) -> Option<Layout> {
        lock(&self.list)
            .entries
            .iter()
            .find(|entry| entry.note_id == note_id)
            .map(|entry| entry.layout.clone())
    }

    /// The sidecar notice, once.
    pub fn take_notice(&self) -> Option<String> {
        lock(&self.notice).take()
    }

    /// Make note `note_id` a sticky at `frame`, or answer the layout it already has.
    ///
    /// `Ok((layout, true))` when it is new. Refused at [`MAX_STICKIES`] before anything changes.
    pub fn add(&self, note_id: &str, frame: Frame) -> Result<(Layout, bool), StickyError> {
        if !is_note_id(note_id) {
            return Err(StickyError::BadId);
        }
        let (layout, snapshot) = {
            let mut list = lock(&self.list);
            if let Some(entry) = list.entries.iter().find(|entry| entry.note_id == note_id) {
                return Ok((entry.layout.clone(), false));
            }
            if list.entries.len() >= MAX_STICKIES {
                return Err(StickyError::Limit);
            }
            let layout = Layout::new(frame);
            list.entries.push(Entry { note_id: note_id.to_owned(), layout: layout.clone() });
            (layout, list.snapshot())
        };
        self.persist(snapshot).map(|()| (layout, true))
    }

    /// Change note `note_id`'s sticky. `Ok(None)` when it is not a sticky.
    pub fn update(&self, note_id: &str, change: &Change) -> Result<Option<Layout>, StickyError> {
        let (layout, snapshot) = {
            let mut list = lock(&self.list);
            let Some(entry) = list.entries.iter_mut().find(|entry| entry.note_id == note_id) else {
                return Ok(None);
            };
            change.apply(&mut entry.layout);
            let layout = entry.layout.clone();
            (layout, list.snapshot())
        };
        self.persist(snapshot).map(|()| Some(layout))
    }

    /// Record where the window is now, in memory only — a drag reports a frame per display frame,
    /// so the write is [`Self::save`]'s, later. While folded only the origin and width are taken:
    /// the window's height then is the header's, not the user's. Never waits for a write: it runs
    /// on the main thread (the type's header).
    ///
    /// Whether anything changed.
    pub fn moved(&self, note_id: &str, drawn: Frame) -> bool {
        if !drawn.is_sane() {
            return false;
        }
        let mut list = lock(&self.list);
        let Some(entry) = list.entries.iter_mut().find(|entry| entry.note_id == note_id) else {
            return false;
        };
        let mut next = drawn;
        if entry.layout.collapsed {
            next.height = entry.layout.frame.height;
        }
        if entry.layout.frame == next {
            return false;
        }
        entry.layout.frame = next;
        true
    }

    /// Un-stick note `note_id`. Whether it was a sticky.
    pub fn remove(&self, note_id: &str) -> Result<bool, StickyError> {
        let snapshot = {
            let mut list = lock(&self.list);
            let before = list.entries.len();
            list.entries.retain(|entry| entry.note_id != note_id);
            if list.entries.len() == before {
                return Ok(false);
            }
            list.snapshot()
        };
        self.persist(snapshot).map(|()| true)
    }

    /// Keep only the stickies whose notes `exists` still finds — a note deleted while Dibs was
    /// not running (or by a build without stickies) leaves no window behind. The ones dropped.
    ///
    /// `exists` answers `None` when it could not tell (the read failed): that sticky is kept, so a
    /// database that would not answer at one launch does not cost every sticky its place for good.
    /// Asked with no lock held — each answer is a read of the database.
    pub fn retain_existing(&self, exists: impl Fn(&str) -> Option<bool>) -> Vec<String> {
        let ids: Vec<String> = lock(&self.list).entries.iter().map(|entry| entry.note_id.clone()).collect();
        let dropped: Vec<String> = ids.into_iter().filter(|id| exists(id) == Some(false)).collect();
        if dropped.is_empty() {
            return dropped;
        }
        let snapshot = {
            let mut list = lock(&self.list);
            list.entries.retain(|entry| !dropped.contains(&entry.note_id));
            list.snapshot()
        };
        if let Err(e) = self.persist(snapshot) {
            tracing::warn!("stickies: {e}");
        }
        dropped
    }

    /// Write the list as it is now — what the debounced frame save calls.
    pub fn save(&self) -> Result<(), StickyError> {
        let snapshot = lock(&self.list).snapshot();
        self.persist(snapshot)
    }

    /// The write, under the writer's lock only (the type's header): a generation already on disk,
    /// or older than the one there, is not written again — a newer list holds its change too.
    fn persist(&self, snapshot: Result<(u64, Vec<u8>), StickyError>) -> Result<(), StickyError> {
        let (generation, bytes) = snapshot?;
        let mut written = lock(&self.written);
        if *written >= generation {
            return Ok(());
        }
        (self.write)(&self.path, &bytes)?;
        *written = generation;
        Ok(())
    }
}

enum ReadError {
    Missing,
    Unreadable(String),
}

/// The sidecar's entries: a regular file, not followed through a symlink, bounded, and valid.
///
/// Entries that cannot name a window (a bad id, a frame that is not one) are dropped one by one
/// rather than failing the file: one bad line in a hand edit should not cost every other sticky.
/// Duplicates keep the first. More than [`MAX_STICKIES`] keep the first fifty, and how many were
/// left out is the second answer — said once, at launch, never left silent (re-check #18).
fn read_sidecar(path: &Path) -> Result<(Vec<Entry>, usize), ReadError> {
    use std::os::unix::fs::OpenOptionsExt as _;

    let file = match std::fs::OpenOptions::new()
        .read(true)
        // A FIFO in its place would block the launch on an open that never returns.
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ReadError::Missing),
        Err(e) => return Err(ReadError::Unreadable(e.to_string())),
    };
    let meta = file.metadata().map_err(|e| ReadError::Unreadable(e.to_string()))?;
    if !meta.is_file() {
        return Err(ReadError::Unreadable("it is not a regular file".into()));
    }
    if meta.len() > MAX_SIDECAR_BYTES {
        return Err(ReadError::Unreadable(format!("it is {} bytes, far larger than Dibs writes", meta.len())));
    }
    let mut bytes = Vec::new();
    file.take(MAX_SIDECAR_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| ReadError::Unreadable(e.to_string()))?;
    let parsed: SidecarFile =
        serde_json::from_slice(&bytes).map_err(|e| ReadError::Unreadable(format!("it is not valid: {e}")))?;
    let mut seen = std::collections::HashSet::new();
    let mut entries = Vec::new();
    let mut left = 0;
    for entry in parsed.stickies {
        if !is_note_id(&entry.note_id) || !entry.layout.frame.is_sane() || !seen.insert(entry.note_id.clone()) {
            tracing::warn!("stickies: skipped an entry that cannot be placed");
            continue;
        }
        if entries.len() >= MAX_STICKIES {
            left += 1;
            continue;
        }
        entries.push(entry);
    }
    Ok((entries, left))
}

/// Where an unreadable sidecar goes: [`QUARANTINE`], or the first of `.unreadable-2` … that is
/// free, so a second damaged file never takes the place of the first (re-check #18). Past a
/// hundred, the hundredth is reused rather than the count growing without bound.
fn quarantine_path(dir: &Path) -> PathBuf {
    let first = dir.join(QUARANTINE);
    if std::fs::symlink_metadata(&first).is_err() {
        return first;
    }
    (2..=100)
        .map(|n| dir.join(format!("{QUARANTINE}-{n}")))
        .find(|path| std::fs::symlink_metadata(path).is_err())
        .unwrap_or_else(|| dir.join(format!("{QUARANTINE}-100")))
}

/// The answers a user's quit waits for: one from each open sticky, which has written what it held
/// or says why it could not (`commands::hold_quit_for_stickies`). A refusal decides at once; a
/// sticky that never answers is waited for only until the deadline.
#[derive(Debug)]
pub struct QuitAsk {
    request: u64,
    waiting: std::collections::BTreeSet<String>,
    refusals: Vec<(String, String)>,
}

/// What a quit's question came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuitOutcome {
    /// Every sticky answered with nothing held, or did not answer in time (`unanswered`): the quit
    /// goes on. A sticky that cannot answer cannot write either.
    GoOn { unanswered: Vec<String> },
    /// These stickies could not write what they held: `(note id, why)`. Dibs stays.
    Refused(Vec<(String, String)>),
}

impl QuitAsk {
    pub fn new(request: u64, notes: impl IntoIterator<Item = String>) -> Self {
        Self { request, waiting: notes.into_iter().collect(), refusals: Vec::new() }
    }

    /// One sticky's answer: `unsaved` is why it could not write what it held. Whether it was this
    /// question's — an answer to an older quit, or from a note not asked, is not counted.
    pub fn answer(&mut self, request: u64, note_id: &str, unsaved: Option<String>) -> bool {
        if request != self.request || !self.waiting.remove(note_id) {
            return false;
        }
        if let Some(why) = unsaved {
            self.refusals.push((note_id.to_owned(), why));
        }
        true
    }

    pub fn decided(&self) -> bool {
        self.waiting.is_empty() || !self.refusals.is_empty()
    }

    pub fn outcome(&self) -> QuitOutcome {
        if self.refusals.is_empty() {
            QuitOutcome::GoOn { unanswered: self.waiting.iter().cloned().collect() }
        } else {
            QuitOutcome::Refused(self.refusals.clone())
        }
    }
}

/// A [`QuitAsk`] one thread waits on and the stickies' answers fill.
#[derive(Default)]
pub struct QuitAnswers {
    asked: Mutex<Option<QuitAsk>>,
    answered: std::sync::Condvar,
}

impl QuitAnswers {
    /// Ask: `false` when a quit is already asking (a second ⌘Q while the first waits asks nothing).
    pub fn ask(&self, ask: QuitAsk) -> bool {
        let mut asked = lock(&self.asked);
        if asked.is_some() {
            return false;
        }
        *asked = Some(ask);
        true
    }

    pub fn answer(&self, request: u64, note_id: &str, unsaved: Option<String>) {
        let mut asked = lock(&self.asked);
        if let Some(ask) = asked.as_mut() {
            if ask.answer(request, note_id, unsaved) {
                self.answered.notify_all();
            }
        }
    }

    /// Wait until every sticky answered, one refused, or `deadline` passed — then the outcome, and
    /// the question is over.
    pub fn wait(&self, deadline: std::time::Duration) -> QuitOutcome {
        let asked = lock(&self.asked);
        let (mut asked, _) = self
            .answered
            .wait_timeout_while(asked, deadline, |asked| asked.as_ref().is_some_and(|ask| !ask.decided()))
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        asked.take().map_or(QuitOutcome::GoOn { unanswered: Vec::new() }, |ask| ask.outcome())
    }
}

/// The notes whose sticky held typing it could not write when Dibs quit without asking it —
/// [`HELD_RECORD`]. Ids only: the next launch names them from the notes themselves.
#[derive(Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HeldRecord {
    #[serde(default)]
    pub notes: Vec<String>,
}

impl HeldRecord {
    /// Write it beside the sidecar, or remove it when there is nothing to say.
    pub fn write(dir: &Path, notes: &[String]) -> Result<(), String> {
        let path = dir.join(HELD_RECORD);
        if notes.is_empty() {
            return match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            };
        }
        let notes: Vec<String> = notes.iter().filter(|id| is_note_id(id)).take(MAX_STICKIES).cloned().collect();
        let bytes = serde_json::to_vec(&HeldRecord { notes }).map_err(|e| e.to_string())?;
        write_flushed(&path, &bytes).map_err(|e| e.to_string())
    }

    /// Read it once, and remove it: what the last quit left unsaid, said now. Bounded, not followed
    /// through a link, and a file that is not one of ours is nothing to say.
    pub fn take(dir: &Path) -> Vec<String> {
        use std::os::unix::fs::OpenOptionsExt as _;
        let path = dir.join(HELD_RECORD);
        let Ok(file) = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(&path) else {
            return Vec::new();
        };
        let mut bytes = Vec::new();
        let read = file.metadata().is_ok_and(|m| m.is_file()) && file.take(16 * 1024).read_to_end(&mut bytes).is_ok();
        let _ = std::fs::remove_file(&path);
        if !read {
            return Vec::new();
        }
        serde_json::from_slice::<HeldRecord>(&bytes)
            .map(|record| record.notes.into_iter().filter(|id| is_note_id(id)).take(MAX_STICKIES).collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "0192f3a0-0000-7000-8000-00000000000a";
    const B: &str = "0192f3a0-0000-7000-8000-00000000000b";

    fn frame(x: f64, y: f64) -> Frame {
        Frame { x, y, width: 260.0, height: 220.0 }
    }

    /// This machine's laptop display, menu bar and Dock removed, and its full frame.
    fn laptop() -> (Rect, Rect) {
        (Rect::new(0.0, 0.0, 1512.0, 982.0), Rect::new(0.0, 38.0, 1512.0, 906.0))
    }

    /// A display to the right.
    fn side() -> (Rect, Rect) {
        (Rect::new(1512.0, 0.0, 2560.0, 1440.0), Rect::new(1512.0, 25.0, 2560.0, 1415.0))
    }

    /// The whole point of the feature: a sticky made, quit, relaunched, is back as it was left.
    #[test]
    fn a_sticky_comes_back_after_a_relaunch_exactly_as_it_was_left() {
        let dir = tempfile::tempdir().unwrap();
        {
            let stickies = Stickies::load(dir.path());
            stickies.add(A, frame(100.0, 120.0)).unwrap();
            stickies.add(B, frame(400.0, 120.0)).unwrap();
            stickies
                .update(A, &Change { collapsed: Some(true), colour: Some(Colour::Pink), on_top: Some(false), ..Change::default() })
                .unwrap();
            assert!(stickies.moved(B, Frame { x: 410.0, y: 130.0, width: 300.0, height: 240.0 }));
            stickies.save().unwrap();
        }
        let again = Stickies::load(dir.path());
        let entries = again.entries();
        assert_eq!(entries.iter().map(|e| e.note_id.as_str()).collect::<Vec<_>>(), [A, B], "made order is kept");
        let a = &entries[0].layout;
        assert!(a.collapsed && !a.on_top && a.all_spaces && !a.translucent);
        assert_eq!(a.colour, Colour::Pink);
        assert_eq!(entries[1].layout.frame, Frame { x: 410.0, y: 130.0, width: 300.0, height: 240.0 });
        assert!(again.take_notice().is_none());
    }

    #[test]
    fn a_sticky_name_has_a_fallback_when_its_first_grapheme_exceeds_the_cap() {
        // One base plus combining marks is one visible grapheme. Keeping it would defeat the cap;
        // dropping it must still leave a name the sticky header can show.
        let store = crate::store::Store::open_in_memory().unwrap();
        let body = format!("a{}", "\u{301}".repeat(200));
        let note = crate::store::notes::create_with(&store, "", &body).unwrap();

        assert_eq!(note_name(&note), "Untitled note");
    }

    #[test]
    fn a_sticky_name_never_cuts_an_emoji_grapheme_in_half() {
        // A note body is unbounded and the sticky header takes only its first 200 visible
        // characters. Counting scalar values cut a family at one person plus a joiner, leaving a
        // different glyph in the title than the note actually contains.
        let store = crate::store::Store::open_in_memory().unwrap();
        let family = "👨‍👩‍👧";
        let body = format!("{}{family}tail", "x".repeat(199));
        let note = crate::store::notes::create_with(&store, "", &body).unwrap();

        let shown = note_name(&note);

        assert_eq!(shown, "x".repeat(199));
    }

    /// The defaults the owner asked for: on top and on every Space unless switched off.
    #[test]
    fn a_new_sticky_floats_and_follows_every_space_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let stickies = Stickies::load(dir.path());
        let (layout, new) = stickies.add(A, frame(0.0, 50.0)).unwrap();
        assert!(new);
        assert!(layout.on_top && layout.all_spaces && !layout.collapsed && !layout.translucent);
        assert_eq!(layout.colour, Colour::Yellow);
        // Making it again answers the sticky that is there rather than a second one.
        let (again, new) = stickies.add(A, frame(500.0, 500.0)).unwrap();
        assert!(!new);
        assert_eq!(again.frame, frame(0.0, 50.0));
        assert_eq!(stickies.count(), 1);
    }

    /// A field this build does not know — one 0.4.0 adds — must not cost the sticky.
    #[test]
    fn a_sidecar_from_a_later_build_still_reads() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(SIDECAR),
            format!(
                r#"{{"version":2,"stickies":[{{"noteId":"{A}","frame":{{"x":1,"y":40,"width":200,"height":150}},"syncedAt":"x"}}]}}"#
            ),
        )
        .unwrap();
        let stickies = Stickies::load(dir.path());
        let layout = stickies.get(A).expect("the entry reads");
        // Absent fields take the defaults the owner chose.
        assert!(layout.on_top && layout.all_spaces);
        assert_eq!(layout.frame, Frame { x: 1.0, y: 40.0, width: 200.0, height: 150.0 });
    }

    #[test]
    fn a_missing_sidecar_is_no_stickies_and_no_notice() {
        let dir = tempfile::tempdir().unwrap();
        let stickies = Stickies::load(dir.path());
        assert_eq!(stickies.count(), 0);
        assert!(stickies.take_notice().is_none());
        assert!(!dir.path().join(QUARANTINE).exists());
    }

    /// AGENTS.md §1.6: an unreadable file is quarantined, never deleted, and the user is told once.
    #[test]
    fn a_corrupt_sidecar_is_set_aside_said_once_and_replaced_by_the_next_write() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(SIDECAR), b"{\"version\":1,\"stickies\":[{\"noteId\"").unwrap();
        let stickies = Stickies::load(dir.path());
        assert_eq!(stickies.count(), 0);
        assert_eq!(
            std::fs::read(dir.path().join(QUARANTINE)).unwrap(),
            b"{\"version\":1,\"stickies\":[{\"noteId\"",
            "the damaged bytes are kept as they were"
        );
        let notice = stickies.take_notice().expect("said");
        assert!(notice.contains("Notes"), "{notice}");
        assert!(stickies.take_notice().is_none(), "said once");
        stickies.add(A, frame(10.0, 50.0)).unwrap();
        assert_eq!(Stickies::load(dir.path()).count(), 1, "the next write starts a good file");
    }

    #[test]
    fn a_symlinked_sidecar_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = dir.path().join("elsewhere.json");
        std::fs::write(&elsewhere, format!(r#"{{"version":1,"stickies":[{{"noteId":"{A}","frame":{{"x":1,"y":40,"width":200,"height":150}}}}]}}"#)).unwrap();
        std::os::unix::fs::symlink(&elsewhere, dir.path().join(SIDECAR)).unwrap();
        let stickies = Stickies::load(dir.path());
        assert_eq!(stickies.count(), 0, "a link is not our file");
        assert!(stickies.take_notice().is_some());
        assert!(elsewhere.exists(), "what it pointed at is untouched");
    }

    #[test]
    fn an_oversized_sidecar_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = br#"{"version":1,"stickies":[]}"#.to_vec();
        bytes.resize(usize::try_from(MAX_SIDECAR_BYTES).unwrap() + 10, b' ');
        std::fs::write(dir.path().join(SIDECAR), bytes).unwrap();
        let stickies = Stickies::load(dir.path());
        assert_eq!(stickies.count(), 0);
        assert!(stickies.take_notice().unwrap().contains("bytes"));
    }

    /// One bad entry in a hand edit costs that entry, not the file.
    #[test]
    fn bad_entries_are_skipped_one_by_one_and_duplicates_keep_the_first() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(SIDECAR),
            format!(
                r#"{{"version":1,"stickies":[
                    {{"noteId":"../../etc","frame":{{"x":1,"y":40,"width":200,"height":150}}}},
                    {{"noteId":"{A}","frame":{{"x":1,"y":40,"width":-5,"height":150}}}},
                    {{"noteId":"{B}","frame":{{"x":7,"y":40,"width":200,"height":150}}}},
                    {{"noteId":"{B}","frame":{{"x":9,"y":40,"width":200,"height":150}}}}
                ]}}"#
            ),
        )
        .unwrap();
        let stickies = Stickies::load(dir.path());
        let entries = stickies.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].note_id, B);
        assert_eq!(entries[0].layout.frame.x, 7.0);
    }

    /// The bound, at the bound: the 51st is refused with the message, and nothing changed.
    #[test]
    fn the_fifty_first_sticky_is_refused_with_a_message_and_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let stickies = Stickies::load(dir.path());
        for i in 0..MAX_STICKIES {
            stickies.add(&format!("0192f3a0-0000-7000-8000-{i:012}"), frame(0.0, 50.0)).unwrap();
        }
        let refused = stickies.add(A, frame(0.0, 50.0)).unwrap_err();
        assert_eq!(refused, StickyError::Limit);
        assert!(refused.to_string().contains("50"));
        assert_eq!(stickies.count(), MAX_STICKIES);
        assert_eq!(Stickies::load(dir.path()).count(), MAX_STICKIES, "nothing was written for the refusal");
        // One closed, one more fits.
        stickies.remove("0192f3a0-0000-7000-8000-000000000000").unwrap();
        assert!(stickies.add(A, frame(0.0, 50.0)).is_ok());
    }

    /// A sidecar listing more than the bound opens the first fifty, not all of them.
    #[test]
    fn a_sidecar_over_the_bound_opens_only_the_first_fifty() {
        let dir = tempfile::tempdir().unwrap();
        let list: Vec<String> = (0..MAX_STICKIES + 20)
            .map(|i| format!(r#"{{"noteId":"0192f3a0-0000-7000-8000-{i:012}","frame":{{"x":1,"y":40,"width":200,"height":150}}}}"#))
            .collect();
        std::fs::write(dir.path().join(SIDECAR), format!(r#"{{"version":1,"stickies":[{}]}}"#, list.join(","))).unwrap();
        assert_eq!(Stickies::load(dir.path()).count(), MAX_STICKIES);
    }

    #[test]
    fn ids_that_cannot_be_a_notes_are_refused_before_a_window_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let stickies = Stickies::load(dir.path());
        for bad in ["", "../x", "a b", "sticky?x=1", &"a".repeat(65)] {
            assert_eq!(stickies.add(bad, frame(0.0, 50.0)).unwrap_err(), StickyError::BadId, "{bad:?}");
        }
        assert_eq!(note_for_label(&label_for(A)), Some(A));
        assert_eq!(note_for_label("clipboard"), None);
        assert_eq!(note_for_label("sticky-../x"), None);
    }

    /// The write is whole or not at all: the temp file is gone after a write, and the file is 0600.
    #[test]
    fn the_sidecar_is_written_by_rename_and_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let stickies = Stickies::load(dir.path());
        stickies.add(A, frame(0.0, 50.0)).unwrap();
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, [std::ffi::OsString::from(SIDECAR)], "no .tmp left beside it");
        let mode = std::fs::metadata(dir.path().join(SIDECAR)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    /// A failed write says so and keeps the change for the session — a sticky does not vanish from
    /// the screen because the disk is full.
    #[test]
    fn a_write_that_fails_is_said_and_the_change_stays_in_effect() {
        let dir = tempfile::tempdir().unwrap();
        let stickies = Stickies::load(&dir.path().join("gone"));
        let refused = stickies.add(A, frame(0.0, 50.0)).unwrap_err();
        assert!(matches!(refused, StickyError::NotSaved(_)));
        assert!(refused.to_string().contains("next launch"));
        assert_eq!(stickies.count(), 1, "still on screen this session");
    }

    /// Note text never reaches the sidecar: only ids and numbers do.
    #[test]
    fn the_sidecar_never_holds_a_notes_text() {
        let dir = tempfile::tempdir().unwrap();
        let stickies = Stickies::load(dir.path());
        stickies.add(A, frame(0.0, 50.0)).unwrap();
        let text = std::fs::read_to_string(dir.path().join(SIDECAR)).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        let entry = &value["stickies"][0];
        let keys: Vec<_> = entry.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["allSpaces", "collapsed", "colour", "frame", "noteId", "onTop", "translucent"]);
    }

    /// Folding changes the window and not the remembered size, so unfolding restores it — and a
    /// drag while folded moves it without making the header its new height.
    #[test]
    fn a_move_while_folded_keeps_the_unfolded_height() {
        let dir = tempfile::tempdir().unwrap();
        let stickies = Stickies::load(dir.path());
        stickies.add(A, frame(100.0, 100.0)).unwrap();
        stickies.update(A, &Change { collapsed: Some(true), ..Change::default() }).unwrap();
        assert!(stickies.moved(A, Frame { x: 300.0, y: 200.0, width: 280.0, height: HEADER_HEIGHT }));
        let layout = stickies.get(A).unwrap();
        assert_eq!(layout.frame, Frame { x: 300.0, y: 200.0, width: 280.0, height: 220.0 });
        assert_eq!(layout.drawn_height(), HEADER_HEIGHT);
        // The same frame again is not a change, so a burst of identical events writes nothing.
        assert!(!stickies.moved(A, Frame { x: 300.0, y: 200.0, width: 280.0, height: HEADER_HEIGHT }));
        assert!(!stickies.moved(B, frame(0.0, 0.0)), "not a sticky");
    }

    #[test]
    fn a_sticky_whose_note_is_gone_is_dropped_at_launch() {
        let dir = tempfile::tempdir().unwrap();
        let stickies = Stickies::load(dir.path());
        stickies.add(A, frame(0.0, 50.0)).unwrap();
        stickies.add(B, frame(0.0, 50.0)).unwrap();
        let dropped = stickies.retain_existing(|id| Some(id == B));
        assert_eq!(dropped, [A]);
        assert_eq!(Stickies::load(dir.path()).entries().iter().map(|e| e.note_id.clone()).collect::<Vec<_>>(), [B]);
    }

    /// A read that failed is not a note that is gone: the sticky keeps its place for the next
    /// launch rather than being dropped from the file for good (re-check, 2026-10-30).
    #[test]
    fn a_sticky_whose_note_could_not_be_read_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let stickies = Stickies::load(dir.path());
        stickies.add(A, frame(0.0, 50.0)).unwrap();
        stickies.add(B, frame(0.0, 50.0)).unwrap();
        let dropped = stickies.retain_existing(|id| if id == A { None } else { Some(true) });
        assert!(dropped.is_empty(), "{dropped:?}");
        assert_eq!(Stickies::load(dir.path()).count(), 2);
    }

    /// The re-check's open item 2: a note sync deletes or rewrites must reach its open sticky. A
    /// removal closes it, a write reads it again, a note with no sticky asks nothing, and the last
    /// thing a round did to a note is the one answered.
    #[test]
    fn a_synced_delete_closes_its_sticky_and_a_synced_edit_rereads_it() {
        use crate::sync::store_history::NoteApplied;
        const C: &str = "0192f3a0-0000-7000-8000-00000000000c";
        let dir = tempfile::tempdir().unwrap();
        let stickies = Stickies::load(dir.path());
        stickies.add(A, frame(0.0, 50.0)).unwrap();
        stickies.add(B, frame(0.0, 50.0)).unwrap();
        let follow = follow_synced(
            &stickies,
            &[
                NoteApplied::Written(A.into()),
                NoteApplied::Removed(B.into()),
                NoteApplied::Written(C.into()),
                NoteApplied::Removed(C.into()),
                NoteApplied::Written(A.into()),
            ],
        );
        assert_eq!(follow, [Follow::Reread(A.into()), Follow::Close(B.into())]);
        // Written, then removed in the same round: closed.
        assert_eq!(
            follow_synced(&stickies, &[NoteApplied::Written(A.into()), NoteApplied::Removed(A.into())]),
            [Follow::Close(A.into())]
        );
        assert!(follow_synced(&stickies, &[]).is_empty());
        // At the scale a first sync applies — every note of a large history — still only the
        // stickies' own, in the order the round reached them.
        let mut many: Vec<NoteApplied> = (0..20_000).map(|i| NoteApplied::Written(format!("0192f3a0-0000-7000-8000-{i:012}"))).collect();
        many.push(NoteApplied::Removed(B.into()));
        many.push(NoteApplied::Written(A.into()));
        assert_eq!(follow_synced(&stickies, &many), [Follow::Close(B.into()), Follow::Reread(A.into())]);
    }

    /// The re-check's open item 3: the list's lock was held across the write — a file flushed to
    /// the media and a rename — and a drag takes that lock on the main thread for every frame, so a
    /// slow disk stalled the window being dragged. A write is parked here mid-flush; the drag's
    /// `moved` and a `get` must answer meanwhile. A bounded count of yields, never a time; on a
    /// regression the write is let go, so the test fails rather than hangs.
    #[test]
    fn a_drag_is_never_held_up_by_a_write_in_progress() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let (parked_tx, parked_rx) = std::sync::mpsc::channel::<()>();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let armed = AtomicBool::new(true);
        let parked = Mutex::new(parked_tx);
        let go = Mutex::new(go_rx);
        let stickies = Stickies::load_writing_with(
            dir.path(),
            Box::new(move |path, bytes| {
                if armed.swap(false, Ordering::SeqCst) {
                    lock(&parked).send(()).unwrap();
                    lock(&go).recv().unwrap();
                }
                write_flushed(path, bytes)
            }),
        );
        let dragged = AtomicBool::new(false);
        let answered = std::thread::scope(|scope| {
            let adding = scope.spawn(|| stickies.add(A, frame(100.0, 100.0)));
            parked_rx.recv().unwrap();
            let drag = scope.spawn(|| {
                let moved = stickies.moved(A, frame(140.0, 160.0));
                let seen = stickies.get(A).map(|layout| layout.frame);
                dragged.store(true, Ordering::SeqCst);
                (moved, seen)
            });
            // A deadline, not a count of yields: under the whole suite's load (the container release gate,
            // 2026-12-07) a count ran out in milliseconds, before the thread or task it waits for was scheduled.
            let give_up_at = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while std::time::Instant::now() < give_up_at {
                if dragged.load(Ordering::SeqCst) {
                    break;
                }
                std::thread::yield_now();
            }
            let answered = dragged.load(Ordering::SeqCst);
            go_tx.send(()).unwrap();
            adding.join().unwrap().unwrap();
            assert_eq!(drag.join().unwrap(), (true, Some(frame(140.0, 160.0))));
            answered
        });
        assert!(answered, "the drag waited for a write to reach the disk");
        // And the move is written by the next save, as before.
        stickies.save().unwrap();
        assert_eq!(Stickies::load(dir.path()).get(A).unwrap().frame, frame(140.0, 160.0));
    }

    /// Off the list's lock, two writes can reach the disk in either order: the newer list wins
    /// whichever lands first, and an older one is never written over it.
    #[test]
    fn an_older_list_is_never_written_over_a_newer_one() {
        let dir = tempfile::tempdir().unwrap();
        let writes: std::sync::Arc<Mutex<Vec<Vec<u8>>>> = std::sync::Arc::default();
        let stickies = Stickies::load_writing_with(dir.path(), {
            let writes = writes.clone();
            Box::new(move |_, bytes| {
                lock(&writes).push(bytes.to_vec());
                Ok(())
            })
        });
        stickies.persist(Ok((2, b"newer".to_vec()))).unwrap();
        stickies.persist(Ok((1, b"older".to_vec()))).unwrap();
        stickies.persist(Ok((2, b"newer".to_vec()))).unwrap();
        assert_eq!(*lock(&writes), [b"newer".to_vec()]);
        // A write that failed is not on disk, so the same generation is tried again.
        let failing = Stickies::load_writing_with(dir.path(), Box::new(|_, _| Err(StickyError::NotSaved("disk full".into()))));
        assert!(failing.persist(Ok((1, b"x".to_vec()))).is_err());
        assert_eq!(*lock(&failing.written), 0);
    }

    #[test]
    fn a_close_is_held_for_the_page_only_while_there_is_a_sticky_to_save_and_no_quit() {
        assert_eq!(on_close(false, true), OnClose::AskThePage);
        assert_eq!(on_close(true, true), OnClose::Let, "a quit is never held");
        assert_eq!(on_close(false, false), OnClose::Let, "a note that is gone has nothing to save");
        assert_eq!(on_close(true, false), OnClose::Let);
    }

    /// Re-check #18: a second damaged file is set aside beside the first, never over it.
    #[test]
    fn a_second_unreadable_sidecar_is_kept_beside_the_first() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(SIDECAR), b"{first").unwrap();
        drop(Stickies::load(dir.path()));
        std::fs::write(dir.path().join(SIDECAR), b"{second").unwrap();
        let again = Stickies::load(dir.path());
        assert_eq!(std::fs::read(dir.path().join(QUARANTINE)).unwrap(), b"{first");
        assert_eq!(std::fs::read(dir.path().join(format!("{QUARANTINE}-2"))).unwrap(), b"{second");
        assert!(again.take_notice().unwrap().contains(&format!("{QUARANTINE}-2")));
    }

    /// Re-check #18: more than fifty listed is said, not dropped in silence.
    #[test]
    fn stickies_past_the_bound_are_said_once() {
        let dir = tempfile::tempdir().unwrap();
        let list: Vec<String> = (0..MAX_STICKIES + 3)
            .map(|i| format!(r#"{{"noteId":"0192f3a0-0000-7000-8000-{i:012}","frame":{{"x":1,"y":40,"width":200,"height":150}}}}"#))
            .collect();
        std::fs::write(dir.path().join(SIDECAR), format!(r#"{{"version":1,"stickies":[{}]}}"#, list.join(","))).unwrap();
        let stickies = Stickies::load(dir.path());
        assert_eq!(stickies.count(), MAX_STICKIES);
        let said = stickies.take_notice().expect("said");
        assert!(said.contains("53 stickies") && said.contains("3 stayed"), "{said}");
    }

    /// Re-check #3: a quit waits for every open sticky, a refusal decides at once, an answer to an
    /// older question or from a note not asked is not counted, and one that never answers is
    /// waited for only to the deadline. Counted, never timed: the deadline is zero.
    #[test]
    fn a_quit_counts_the_stickies_answers_and_a_refusal_decides() {
        let answers = QuitAnswers::default();
        assert!(answers.ask(QuitAsk::new(7, [A.to_owned(), B.to_owned()])));
        assert!(!answers.ask(QuitAsk::new(8, [A.to_owned()])), "one question at a time");
        answers.answer(6, A, None);
        answers.answer(7, "0192f3a0-0000-7000-8000-00000000000c", None);
        answers.answer(7, A, None);
        assert_eq!(answers.wait(std::time::Duration::ZERO), QuitOutcome::GoOn { unanswered: vec![B.to_owned()] });

        assert!(answers.ask(QuitAsk::new(9, [A.to_owned(), B.to_owned()])), "the question is over: a new one may be asked");
        answers.answer(9, B, Some("“Groceries” was changed somewhere else".into()));
        assert_eq!(answers.wait(std::time::Duration::ZERO), QuitOutcome::Refused(vec![(B.to_owned(), "“Groceries” was changed somewhere else".into())]));

        assert!(answers.ask(QuitAsk::new(10, [A.to_owned()])));
        answers.answer(10, A, None);
        assert_eq!(answers.wait(std::time::Duration::ZERO), QuitOutcome::GoOn { unanswered: vec![] });

        // Counted, not timed: the waiter is let go once every sticky has answered, or at the first
        // refusal — before the others have.
        let mut ask = QuitAsk::new(11, [A.to_owned(), B.to_owned()]);
        assert!(!ask.decided());
        assert!(ask.answer(11, A, None));
        assert!(!ask.decided(), "one of two answered, and it wrote what it held");
        let mut refused = QuitAsk::new(12, [A.to_owned(), B.to_owned()]);
        assert!(refused.answer(12, B, Some("why".into())));
        assert!(refused.decided(), "a refusal decides before every sticky has answered");
    }

    /// Re-check #3: what a quit that could not ask left unsaid is said once at the next launch —
    /// note ids only, never text — and a record that is not ours says nothing.
    #[test]
    fn the_held_record_names_notes_once_and_holds_no_text() {
        let dir = tempfile::tempdir().unwrap();
        HeldRecord::write(dir.path(), &[A.to_owned(), "../x".to_owned()]).unwrap();
        let text = std::fs::read_to_string(dir.path().join(HELD_RECORD)).unwrap();
        assert_eq!(text, format!(r#"{{"notes":["{A}"]}}"#));
        assert_eq!(HeldRecord::take(dir.path()), [A.to_owned()]);
        assert!(HeldRecord::take(dir.path()).is_empty(), "said once");
        HeldRecord::write(dir.path(), &[A.to_owned()]).unwrap();
        HeldRecord::write(dir.path(), &[]).unwrap();
        assert!(!dir.path().join(HELD_RECORD).exists(), "nothing held: nothing left to say");
        std::fs::write(dir.path().join(HELD_RECORD), b"not json").unwrap();
        assert!(HeldRecord::take(dir.path()).is_empty());
    }

    // ── Placement ─────────────────────────────────────────────────────────

    #[test]
    fn a_frame_on_a_screen_that_exists_stays_exactly_where_it_was_put() {
        let screens = [laptop(), side()];
        let on_side = Frame { x: 2000.0, y: 300.0, width: 260.0, height: 220.0 };
        assert_eq!(place_on_screen(on_side, &screens), on_side);
    }

    /// The owner's case: the display it was on is gone.
    #[test]
    fn a_sticky_left_on_an_unplugged_display_comes_back_onto_the_primary_whole() {
        let on_side = Frame { x: 2000.0, y: 300.0, width: 260.0, height: 220.0 };
        let placed = place_on_screen(on_side, &[laptop()]);
        assert!(placed.rect().is_inside(&laptop().1), "{placed:?}");
        assert_eq!((placed.width, placed.height), (260.0, 220.0), "its size is kept when it fits");
    }

    #[test]
    fn a_sticky_hanging_off_an_edge_is_pulled_onto_the_screen_holding_most_of_it() {
        let screens = [laptop(), side()];
        // Mostly on the side display, its top above that display's menu bar.
        let hanging = Frame { x: 1700.0, y: 0.0, width: 260.0, height: 220.0 };
        let placed = place_on_screen(hanging, &screens);
        assert!(placed.rect().is_inside(&side().1), "{placed:?}");
    }

    #[test]
    fn a_frame_too_big_for_the_screen_is_shrunk_into_it() {
        let huge = Frame { x: -50.0, y: -50.0, width: 5000.0, height: 3000.0 };
        let placed = place_on_screen(huge, &[laptop()]);
        assert!(placed.rect().is_inside(&laptop().1), "{placed:?}");
    }

    #[test]
    fn a_frame_that_is_not_a_frame_starts_again_at_the_default_place() {
        let broken = Frame { x: f64::NAN, y: 0.0, width: 260.0, height: 220.0 };
        let placed = place_on_screen(broken, &[laptop()]);
        assert_eq!(placed, default_frame(0, laptop().1));
        assert!(placed.rect().is_inside(&laptop().1));
    }

    /// The re-check's open item 5: a frame from another display, or a hand edit, can be a sliver on
    /// a screen that exists. It is grown to the smallest a sticky can be, where it was, and pulled
    /// in if growing took it off the screen.
    #[test]
    fn a_frame_too_small_to_grab_is_grown_to_the_smallest_a_sticky_can_be() {
        let sliver = Frame { x: 300.0, y: 200.0, width: 12.0, height: 4.0 };
        let placed = place_on_screen(sliver, &[laptop()]);
        assert_eq!(placed, Frame { x: 300.0, y: 200.0, width: MIN_SIZE.0, height: MIN_SIZE.1 }, "kept where it was");
        let in_the_corner = Frame { x: 1500.0, y: 940.0, width: 10.0, height: 3.0 };
        let placed = place_on_screen(in_the_corner, &[laptop()]);
        assert!(placed.rect().is_inside(&laptop().1), "{placed:?}");
        assert_eq!((placed.width, placed.height), MIN_SIZE);
        // With no screen to measure, still not a sliver.
        let unmeasured = place_on_screen(sliver, &[]);
        assert_eq!((unmeasured.width, unmeasured.height), MIN_SIZE);
        // A screen smaller than the minimum still holds it.
        let tiny = (Rect::new(0.0, 0.0, 150.0, 80.0), Rect::new(0.0, 0.0, 150.0, 80.0));
        assert!(place_on_screen(sliver, &[tiny]).rect().is_inside(&tiny.1));
    }

    #[test]
    fn with_no_screen_to_measure_a_frame_is_left_as_it_was() {
        let f = frame(5000.0, 5000.0);
        assert_eq!(place_on_screen(f, &[]), f);
    }

    /// New stickies step down from the corner, and each lands on screen — the eleventh too.
    #[test]
    fn new_stickies_cascade_from_the_top_right_and_never_leave_the_screen() {
        let visible = laptop().1;
        let first = default_frame(0, visible);
        let second = default_frame(1, visible);
        assert!(second.x < first.x && second.y > first.y, "stepped, not stacked");
        for n in 0..MAX_STICKIES {
            assert!(default_frame(n, visible).rect().is_inside(&visible), "#{n}");
        }
        assert_eq!(default_frame(10, visible), first, "round again after ten");
        // A screen smaller than a sticky still holds it.
        let tiny = Rect::new(0.0, 25.0, 200.0, 150.0);
        assert!(default_frame(3, tiny).rect().is_inside(&tiny));
    }
}
