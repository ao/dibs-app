//! The apply step's executor: [`apply::LocalHistory`] over the app's own `Store` and settings.
//!
//! The engine decides what changes (`apply::plan`, pure); this writes it, through `store/`'s own
//! functions wherever one exists, so the search index, the cost column and the census triggers stay
//! in step exactly as they do for a capture or an edit:
//!
//! | operation | how |
//! |---|---|
//! | a clip this Mac has never had | `clips::insert` under the clip's own id — or one minted here, for an id that is not one — then the setters below |
//! | a clip held in this Mac's delete window | `trash::revive`, as a re-copy here would |
//! | its pin, name, ⌥-letter, hidden flag | `set_pinned`, `set_label`, `set_alias`, `set_secret` |
//! | its counts and times | one `UPDATE` of `copy_count`, `first_copied_at`, `last_copied_at` — none of which the index, the cost or a trigger reads |
//! | a large flavour that arrived later | an `INSERT` into `clip_flavors` (a file for one over 64 KiB, under the blob lock) and the cost raised by `cost::flavor` |
//! | a delete | `clips::delete`, which puts it in the delete window like any delete |
//! | an erase — another Mac's "Erase everything" | `trash::erase_now`: at once, live or held, so ⌘Z here cannot read it or bring it back; the log is emptied once, when the round ends |
//! | a board | `boards::apply_synced` / `apply_synced_removal` (BS's executors), under the caps, keeping what is this Mac's alone |
//! | a snippet | `snippets::apply_synced` / `apply_synced_removal`, under the cap |
//! | a note | `notes::update` / `set_pinned`, or an `INSERT` with the note's own id (`notes::create` mints one, and a note must keep its id on every Mac) |
//! | a setting | `Settings::set`, which validates it against the schema |
//!
//! The raw statements are the three places `store/` has no function for what sync needs, and each
//! touches only columns nothing derived depends on, or maintains the one that does (`cost`). A
//! later change that moves them into `store/` changes nothing here but the call.
//!
//! # WHAT A DELETE FROM ANOTHER MAC LOOKS LIKE HERE
//!
//! A held delete, in the window `clipboard.keepDeletedForDays` keeps — the same as one made here,
//! so ⌘Z puts it back. Putting it back is a re-copy as far as sync is concerned (the app's undo
//! hook reports it as `LocalChange::Captured`), so the clip comes back on the other Macs too, as a
//! new life above the tombstone. A hidden clip is erased at once, as `trash::discard` always does.
//!
//! # A CLIP HIDDEN HERE STAYS HIDDEN HERE (F5-1)
//!
//! Another Mac's copy of the same text has the same hash, so it lands on this Mac's row. A row
//! hidden here keeps its hidden flag, its pin, its name and its ⌥-letter whatever the Nest says,
//! unless the plan says another Mac showed the clip again after a hide this Mac applied
//! (`AppliedClip::shown_again`), as a snippet does. A hide made here may not be in the Nest: made
//! before the clip ever synced, it was told to nobody (`intake::queue`'s `NothingToTell`), and the
//! Nest's "shown" is then only that nobody there hid it. Such a hide is told now, once the Nest
//! knows the clip ([`StoreHistory::take_untold_hides`]), so the other Macs hide their copy too.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use rusqlite::{params, OptionalExtension};
use serde_json::Value;

use super::apply::{Apply, AppliedClip, LocalHistory, NameRules, ResolvedBoard, ResolvedSnippet, TEXT_UTI};
use super::local::{waiting_name, BOARDS, BOARD_WAITING_JOINER, SNIPPETS, SNIPPET_WAITING_JOINER};
use crate::contracts::{ClipSource, INLINE_BLOB_MAX_BYTES};
use crate::settings::Settings;
use crate::snippets::names;
use crate::store::{self, boards, clips, notes, snippets, trash, Store};

/// What reads the boards again after a round changed them: the boards' in-memory index
/// (`boards::index::BoardIndex::refresh`), which `store::boards::apply_synced`'s caller must call.
pub type BoardsChanged = Arc<dyn Fn() + Send + Sync>;

/// A note a round wrote or removed here, by id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteApplied {
    /// Its words or its pin, as another Mac left them.
    Written(String),
    /// Removed: another Mac deleted it.
    Removed(String),
}

/// What hears the notes a round wrote or removed, once it ends: an open sticky of one closes with
/// its note or reads it again (`stickies::commands::notes_synced`) — never left showing words a
/// note no longer holds, or a note that is gone.
pub type NotesChanged = Arc<dyn Fn(&[NoteApplied]) + Send + Sync>;

/// What hears a clip the instant a sync apply commits its visible-to-hidden transition. Open Ask
/// turns are cancelled here; cards are also told before any later setter or round-end work.
pub type HiddenClipsChanged = Arc<dyn Fn(&[String]) + Send + Sync>;

/// The app's history, for the apply step.
pub struct StoreHistory {
    store: Arc<Store>,
    settings: Arc<Settings>,
    /// The directory large flavours live under, as `clips::blob_dir_for` takes it: the app's data
    /// directory, whose `blobs/` holds one directory per clip.
    blob_root: PathBuf,
    boards_changed: Option<BoardsChanged>,
    /// A round touched a board or a clip, so the boards' index is read again when it ends.
    boards_touched: bool,
    notes_changed: Option<NotesChanged>,
    /// The notes this round wrote or removed, told to `notes_changed` when it ends.
    notes_applied: Vec<NoteApplied>,
    hidden_clips_changed: Option<HiddenClipsChanged>,
    /// When the last round ended (or this history was made): a note written here since may hold
    /// words this round did not stamp, so a resolved value is not written over it (re-check #8).
    /// `None` only when the store could not say the time: then nothing waits, as before.
    rounds_since: Option<String>,
    /// When the last round ended, kept until the service says that round left nothing of this Mac's
    /// unstamped ([`StoreHistory::all_stamped`], the re-check's #18): only then is it `rounds_since`.
    ended: Option<String>,
    /// The live snippets, id → the fold of its name, read once a round on first need: for the cap
    /// and for a name another snippet holds.
    live_snippets: Option<std::collections::HashMap<String, String>>,
    /// A round erased clips (another Mac's "Erase everything"), so the write-ahead log is emptied
    /// when it ends — once, not once a clip — and again at the next round's end if it could not be.
    scrub_pending: bool,
    /// The last apply that failed waits instead (`LocalHistory::take_wait`).
    waited: bool,
    /// A round applied another Mac's "Erase everything" notice: the boards and snippets it removed
    /// are erased when the round ends, not held for ⌘Z (`finished`).
    erase_applied: bool,
    /// A round removed a board or a snippet here.
    removed_items: bool,
    /// The notes the apply waited for (re-check #8), by id: the `updated_at` last seen, the rounds
    /// it has waited at that `updated_at`, and the round it was last counted in
    /// ([`StoreHistory::keeps_waiting`]).
    note_waits: std::collections::HashMap<String, (String, u32, u64)>,
    /// Rounds that stamped everything this Mac had queued ([`StoreHistory::all_stamped`]): what a
    /// note's wait is counted in — only such a round sent the words it waits for.
    stamped_rounds: u64,
    /// Clips hidden here that another Mac's record showed, whose hide the Nest never heard
    /// ([`StoreHistory::take_untold_hides`]), by hash.
    untold_hides: Vec<String>,
}

/// The most rounds a note written "since the last round" waits at one `updated_at` (the final
/// re-check #16): enough for the round after to stamp this Mac's words, and never for ever.
pub const NOTE_WAIT_ROUNDS: u32 = 3;

/// The store's own rules for a board's and a snippet's name.
pub struct StoreNames;

impl NameRules for StoreNames {
    fn clean(&self, collection: &str, name: &str) -> String {
        if collection == SNIPPETS {
            names::validate(name).unwrap_or_else(|_| "snippet".to_owned())
        } else {
            boards::clean_name(name).unwrap_or_else(|| "Board".to_owned())
        }
    }
    fn fold(&self, collection: &str, name: &str) -> String {
        if collection == SNIPPETS {
            names::fold(name)
        } else {
            boards::fold_name(name)
        }
    }
    fn suffixed(&self, collection: &str, name: &str, n: u32) -> String {
        // As the store's own `free_name` suffixes, so the store keeps what the plan chose.
        if collection == SNIPPETS {
            let suffix = format!("-{n}");
            let room = names::MAX_NAME_CHARS.saturating_sub(suffix.len());
            format!("{}{suffix}", name.chars().take(room).collect::<String>())
        } else {
            let suffix = format!(" ({n})");
            let room = boards::NAME_MAX_CHARS.saturating_sub(suffix.chars().count());
            let base: String = name.chars().take(room).collect();
            format!("{}{suffix}", base.trim_end())
        }
    }
}

/// Now, as the notes table writes it (`strftime`, one clock for every row); `None` if the store
/// cannot say.
fn store_now(store: &Store) -> Option<String> {
    store.conn().query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now')", [], |r| r.get(0)).ok()
}

/// Now, in `store_now`'s form, read from this process's clock (the one SQLite's `'now'` reads) rather
/// than through the store: a history is made as sync starts, and a start never waits for the store's
/// lock (`lifecycle_tests::a_start_never_waits_for_the_stores_lock`).
fn clock_now() -> Option<String> {
    Some(jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
}

impl StoreHistory {
    pub fn new(store: Arc<Store>, settings: Arc<Settings>, blob_root: PathBuf) -> Self {
        let rounds_since = clock_now();
        Self {
            store,
            settings,
            blob_root,
            boards_changed: None,
            boards_touched: false,
            notes_changed: None,
            notes_applied: Vec::new(),
            hidden_clips_changed: None,
            rounds_since,
            ended: None,
            live_snippets: None,
            scrub_pending: false,
            waited: false,
            erase_applied: false,
            removed_items: false,
            note_waits: std::collections::HashMap::new(),
            stamped_rounds: 0,
            untold_hides: Vec::new(),
        }
    }

    /// After a round: the clips hidden here whose hide the Nest may never have heard, now that it
    /// knows each one — another Mac copied the same text — by hash, each once. The service tells
    /// each as a hide (`SyncService::round`), so the other Macs hide their copy too (F5-1). A hide
    /// the Nest did hear is told twice, which changes nothing.
    pub fn take_untold_hides(&mut self) -> Vec<String> {
        let mut hashes = std::mem::take(&mut self.untold_hides);
        hashes.sort();
        hashes.dedup();
        hashes
    }

    /// Read the boards' index again after a round that changed a board or a clip.
    pub fn with_boards_changed(mut self, changed: Option<BoardsChanged>) -> Self {
        self.boards_changed = changed;
        self
    }

    /// Hear the notes a round wrote or removed, when it ends ([`NotesChanged`]).
    /// After a round: whether it stamped everything this Mac had queued (`RoundReport`'s
    /// `intents_left` none, nothing deferred). Only then are the words written here before it ended
    /// sent, so a note written since is all a later change must wait for (the re-check's #18); a
    /// round that stamped nothing it had to does not move the line on.
    pub fn all_stamped(&mut self, stamped: bool) {
        if stamped {
            // And a note's bounded wait counts this round (`keeps_waiting`, the re-check's #16).
            self.stamped_rounds += 1;
            if let Some(ended) = self.ended.take() {
                self.rounds_since = Some(ended);
            }
        }
    }

    pub fn with_notes_changed(mut self, changed: Option<NotesChanged>) -> Self {
        self.notes_changed = changed;
        self
    }

    /// Hear each existing visible clip at the instant sync commits its hide.
    pub fn with_hidden_clips_changed(mut self, changed: Option<HiddenClipsChanged>) -> Self {
        self.hidden_clips_changed = changed;
        self
    }

    /// A board as sync resolved it, under MAX_BOARDS and MAX_CLIPS_PER_BOARD. What is this Mac's
    /// alone stays: a membership of a clip hidden here (design §3.3), of a clip the board's item
    /// does not name (the Nest never had it, or this Mac's own change to it is still on its way
    /// out), and of a clip held in this Mac's delete window (⌘Z here puts it back on the board, and
    /// its hook publishes the membership again above the delete). Members over the cap, counting
    /// those, are left off — the last in board order.
    fn upsert_board(&mut self, board: &ResolvedBoard) -> Result<(), String> {
        let live = boards::list(&self.store).map_err(Self::err)?;
        if !live.iter().any(|b| b.id == board.id) && live.len() >= boards::MAX_BOARDS {
            self.waited = true;
            return Err(format!(
                "Dibs keeps at most {} boards, so “{}” from another Mac waits until one is deleted here",
                boards::MAX_BOARDS,
                board.name
            ));
        }
        let existing: Vec<String> =
            boards::synced_view(&self.store, &board.id).map_err(Self::err)?.map(|b| b.members.into_iter().map(|(h, _)| h).collect()).unwrap_or_default();
        let mentioned: std::collections::HashSet<&str> = board.mentioned.iter().map(String::as_str).collect();
        let members: std::collections::HashSet<&str> = board.members.iter().map(|(h, _)| h.as_str()).collect();
        let keep_days = trash::keep_days(&self.settings);
        let mut local_only = std::collections::HashSet::new();
        let mut kept_beside = 0usize;
        for hash in &existing {
            let held = trash::held_copy(&self.store, hash, keep_days, SystemTime::now()).map_err(Self::err)?.is_some();
            let hidden = clips::find_by_hash(&self.store, hash).map_err(Self::err)?.is_some_and(|c| clips::is_secret(&c));
            if !mentioned.contains(hash.as_str()) || held {
                local_only.insert(hash.clone());
            }
            if (hidden || local_only.contains(hash)) && !members.contains(hash.as_str()) {
                kept_beside += 1;
            }
        }
        let room = boards::MAX_CLIPS_PER_BOARD.saturating_sub(kept_beside);
        // Another board here may hold the name until its own change is applied — later in this
        // round, or the next. Until then this one waits under a name no plan gives (its id's
        // tail), so it blocks no one, and the apply is not recorded: the next round tries again.
        let fold = StoreNames.fold(BOARDS, &board.name);
        let held = live.iter().any(|b| b.id != board.id && StoreNames.fold(BOARDS, &b.name) == fold);
        let name = if held { waiting_name(&board.name, &board.id, boards::NAME_MAX_CHARS, BOARD_WAITING_JOINER) } else { board.name.clone() };
        let synced = boards::SyncedBoard {
            id: board.id.clone(),
            name,
            position: board.position.clone(),
            members: board.members.iter().take(room).cloned().collect(),
        };
        boards::apply_synced(&self.store, &synced, &local_only).map_err(Self::err)?;
        self.boards_touched = true;
        if held {
            self.waited = true;
            return Err(format!("the board “{}” waits for another board here to give up its name", board.name));
        }
        Ok(())
    }

    /// A snippet as sync resolved it, under MAX_SNIPPETS.
    fn upsert_snippet(&mut self, snippet: &ResolvedSnippet) -> Result<(), String> {
        if self.live_snippets.is_none() {
            let live = snippets::list(&self.store).map_err(Self::err)?.into_iter().map(|s| (s.id, StoreNames.fold(SNIPPETS, &s.name))).collect();
            self.live_snippets = Some(live);
        }
        let live = self.live_snippets.as_mut().expect("read above");
        if !live.contains_key(&snippet.id) && live.len() >= snippets::MAX_SNIPPETS {
            self.waited = true;
            return Err(format!(
                "Dibs keeps at most {} snippets, so ;{} from another Mac waits until one is deleted here",
                snippets::MAX_SNIPPETS,
                snippet.name
            ));
        }
        // As for a board: a name another snippet here still holds is waited for.
        let fold = StoreNames.fold(SNIPPETS, &snippet.name);
        let holder = live.iter().any(|(id, f)| *id != snippet.id && *f == fold);
        let name = if holder { waiting_name(&snippet.name, &snippet.id, names::MAX_NAME_CHARS, SNIPPET_WAITING_JOINER) } else { snippet.name.clone() };
        // Shown again on another Mac after a hide this Mac applied: shown here too, which
        // `apply_synced` alone never does for a snippet hidden here.
        if snippet.shown_again && !snippet.secret {
            let hidden_here = snippets::get(&self.store, &snippet.id).map_err(Self::err)?.is_some_and(|s| s.secret);
            if hidden_here {
                snippets::set_secret(&self.store, &snippet.id, false).map_err(Self::err)?;
            }
        }
        let synced = snippets::SyncedSnippet { id: snippet.id.clone(), name: name.clone(), body: snippet.body.clone(), secret: snippet.secret };
        snippets::apply_synced(&self.store, &synced).map_err(Self::err)?;
        live.insert(snippet.id.clone(), StoreNames.fold(SNIPPETS, &name));
        if holder {
            self.waited = true;
            return Err(format!("the snippet ;{} waits for another snippet here to give up its name", snippet.name));
        }
        Ok(())
    }

    fn err(e: impl std::fmt::Display) -> String {
        e.to_string()
    }

    fn upsert_clip(&mut self, c: &AppliedClip) -> Result<(), String> {
        let existing = match clips::find_by_hash(&self.store, &c.hash).map_err(Self::err)? {
            Some(row) => Some(row),
            // Held in this Mac's delete window, and live again on another Mac: it comes back, as a
            // copy here would bring it back. A second row is what the `UNIQUE` hash refuses.
            None => trash::revive(&self.store, &c.hash, &c.last_copied_at, trash::keep_days(&self.settings), SystemTime::now())
                .map_err(Self::err)?,
        };
        let was_visible = existing.as_ref().is_some_and(|row| !clips::is_secret(row));
        // Hidden here, and not shown again by another Mac after a hide applied here: it stays as
        // the user left it here (the module comment's A CLIP HIDDEN HERE STAYS HIDDEN HERE).
        let kept_hidden = existing.as_ref().is_some_and(clips::is_secret) && !c.shown_again;
        let id = match existing {
            Some(row) => row.id,
            None => {
                let text = c
                    .flavors
                    .iter()
                    .find(|f| f.uti == TEXT_UTI)
                    .and_then(|f| f.bytes.as_ref())
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                let mut meta = serde_json::Map::new();
                if let Some(label) = &c.label {
                    meta.insert(clips::META_LABEL_KEY.to_owned(), Value::String(label.clone()));
                }
                if c.secret {
                    meta.insert(clips::META_SECRET_KEY.to_owned(), Value::Bool(true));
                }
                let flavors = c
                    .flavors
                    .iter()
                    .filter_map(|f| {
                        // Only what is here; a large one follows as `AttachFlavor`. Inline flavours
                        // travel at most 32 KiB, under the store's 64 KiB inline limit.
                        f.bytes.as_ref().map(|b| clips::NewFlavor { uti: f.uti.clone(), bytes: clips::FlavorBytes::Inline(b.clone()) })
                    })
                    .collect();
                // The id names this clip's directory under `blobs/`: one from another Mac that is
                // not an id — a buggy or hostile peer holding the key — or that this Mac already
                // uses for another clip, is replaced with one minted here. Ids are per row; every
                // later operation finds the clip by its hash.
                let id = if is_an_id(&c.id) && clips::get(&self.store, &c.id).map_err(Self::err)?.is_none() {
                    c.id.clone()
                } else {
                    clips::new_id()
                };
                let new = clips::NewClip {
                    id,
                    kind: crate::capture::classify::classify(&text, &c.utis),
                    hash: c.hash.clone(),
                    preview_text: c.preview_text.clone(),
                    source: ClipSource {
                        bundle_id: (!c.source_bundle_id.is_empty()).then(|| c.source_bundle_id.clone()),
                        app_name: (!c.source_name.is_empty()).then(|| c.source_name.clone()),
                    },
                    meta: Value::Object(meta),
                    flavors,
                    copied_at: c.last_copied_at.clone(),
                };
                clips::insert(&self.store, &new).map_err(Self::err)?.id
            }
        };
        if kept_hidden {
            // Its hidden flag, pin, name and letter are this Mac's: a hide is never undone, nor a
            // hidden clip unpinned (eviction would take it), by a record that did not show it again.
            // Shown in the Nest, by a record this Mac never applied before, the Nest has not heard
            // its hide: told after the round.
            if !c.secret && c.new_here {
                self.untold_hides.push(c.hash.clone());
            }
        } else {
            // The setters are idempotent, and each refuses a held row the same way, so a clip
            // deleted here and still in the window is not edited behind the user's back. A hidden
            // clip stays pinned, as `set_secret` pins it: a hide tells no pin, so the Nest's says
            // nothing of it.
            clips::set_secret(&self.store, &id, c.secret).map_err(Self::err)?;
            clips::set_label(&self.store, &id, c.label.as_deref()).map_err(Self::err)?;
            clips::set_alias(&self.store, &id, c.pin_alias.as_deref()).map_err(Self::err)?;
            clips::set_pinned(&self.store, &id, c.pinned || c.secret || c.pin_alias.is_some() || c.label.is_some()).map_err(Self::err)?;
            if was_visible && c.secret {
                // `set_secret` has already cancelled provider requests through the Store's one
                // secrecy listener. Announce the row only after this record's label, alias and pin
                // have settled, or the open list can retain the old name indefinitely (R8G-9).
                if let Some(changed) = &self.hidden_clips_changed {
                    changed(std::slice::from_ref(&id));
                }
            }
        }
        let conn = self.store.conn();
        conn.execute(
            "UPDATE clips SET copy_count = ?1, first_copied_at = ?2, last_copied_at = ?3
             WHERE id = ?4 AND deleted_at IS NULL",
            params![c.copy_count.min(u64::from(u32::MAX)) as i64, c.first_copied_at, c.last_copied_at, id],
        )
        .map_err(Self::err)?;
        Ok(())
    }

    fn attach(&self, hash: &str, uti: &str, bytes: &[u8]) -> Result<(), String> {
        let row = clips::find_by_hash(&self.store, hash).map_err(Self::err)?.ok_or_else(|| format!("no clip for {hash}"))?;
        let conn = self.store.conn();
        let present: Option<i64> = conn
            .query_row("SELECT 1 FROM clip_flavors WHERE clip_id = ?1 AND uti = ?2", params![row.id, uti], |r| r.get(0))
            .optional()
            .map_err(Self::err)?;
        if present.is_some() {
            return Ok(());
        }
        let size = bytes.len() as u64;
        let on_disk = size >= INLINE_BLOB_MAX_BYTES;
        if on_disk {
            drop(conn);
            let _blobs = self.store.blob_lock();
            let dir = clips::blob_dir_for(&self.blob_root, &row.id);
            std::fs::create_dir_all(&dir).map_err(Self::err)?;
            let path = dir.join(format!("sync-{}.bin", sanitize(uti)));
            write_new(&path, bytes).map_err(Self::err)?;
            let conn = self.store.conn();
            conn.execute(
                "INSERT INTO clip_flavors (clip_id, uti, inline_blob, file_path, byte_size) VALUES (?1, ?2, NULL, ?3, ?4)",
                params![row.id, uti, path.to_string_lossy(), size as i64],
            )
            .map_err(Self::err)?;
            conn.execute(
                "UPDATE clips SET cost = cost + ?1 WHERE id = ?2",
                params![store::cost::flavor(size, true) as i64, row.id],
            )
            .map_err(Self::err)?;
        } else {
            conn.execute(
                "INSERT INTO clip_flavors (clip_id, uti, inline_blob, file_path, byte_size) VALUES (?1, ?2, ?3, NULL, ?4)",
                params![row.id, uti, bytes, size as i64],
            )
            .map_err(Self::err)?;
            conn.execute(
                "UPDATE clips SET cost = cost + ?1 WHERE id = ?2",
                params![store::cost::flavor(size, false) as i64, row.id],
            )
            .map_err(Self::err)?;
        }
        Ok(())
    }

    /// `body` `None`: this Mac's own words are kept, and only the title and the pin written (a note
    /// this Mac could not send, `Apply::UpsertNoteTitle`).
    fn upsert_note(&mut self, id: &str, title: &str, body: Option<&str>, pinned: bool) -> Result<(), String> {
        let Some(now) = notes::get(&self.store, id).map_err(Self::err)? else {
            let Some(body) = body else { return Ok(()) };
            let conn = self.store.conn();
            conn.execute(
                "INSERT INTO notes (id, title, body, created_at, updated_at, pinned)
                 VALUES (?1, ?2, ?3, strftime('%Y-%m-%dT%H:%M:%fZ','now'), strftime('%Y-%m-%dT%H:%M:%fZ','now'), ?4)",
                params![id, title, body, pinned as i64],
            )
            .map_err(Self::err)?;
            return Ok(());
        };
        // The words only when they changed: a write moves `updated_at`, the token an open editor's
        // guarded save compares (`notes::update_if_unchanged`), and a pin from another Mac is no
        // change to the words — an open sticky would otherwise be told its typing lost a race to
        // nothing.
        let body = body.unwrap_or(now.body.as_str()).to_owned();
        if now.title != title.trim() || now.body != body {
            // Written here since the last round ended: its words may be an autosave that landed after
            // this round stamped what was queued, so what the round resolved is older than them.
            // Not written over — they would be lost here, and the sticky showing them reopened on
            // the older text without a word (re-check #8). It waits: the next round stamps them,
            // and resolves the two.
            if self.rounds_since.as_deref().is_some_and(|since| now.updated_at.as_str() > since) && self.keeps_waiting(id, &now.updated_at) {
                self.waited = true;
                // Named by its title alone: no line of a note's body goes into sync's status.
                let name = now.title.trim();
                let name = if name.is_empty() { "A note".to_owned() } else { format!("“{name}”") };
                return Err(format!(
                    "{name} was being written on this Mac as another Mac's change arrived; it waits for this Mac's words to be sent first"
                ));
            }
            self.note_waits.remove(id);
            notes::update(&self.store, id, title, &body).map_err(Self::err)?;
        }
        notes::set_pinned(&self.store, id, pinned).map_err(Self::err)?;
        Ok(())
    }

    /// Whether a note written here since the last round still waits for this Mac's words to be
    /// stamped (the final re-check #16): while its `updated_at` moves from round to round — it is
    /// still being written — and at most [`NOTE_WAIT_ROUNDS`] rounds at one `updated_at`. A note
    /// stamped ahead of the clock — `updated_at` never goes back (`notes::NEXT`), so after the clock
    /// is corrected it stays "written since" for as long as the clock is behind it — waited for
    /// ever, and no change from another Mac was ever applied to it. Counted in rounds, not time, and
    /// only in rounds that stamped everything queued ([`StoreHistory::all_stamped`], #18): one that
    /// did not may not have sent the words this note waits for. A round may retry what waited, and
    /// that is still one round.
    fn keeps_waiting(&mut self, id: &str, updated_at: &str) -> bool {
        let round = self.stamped_rounds;
        let wait = self.note_waits.entry(id.to_owned()).or_insert_with(|| (updated_at.to_owned(), 0, round));
        if wait.0 != updated_at {
            *wait = (updated_at.to_owned(), 0, round);
        }
        if wait.1 == 0 || wait.2 != round {
            wait.1 += 1;
            wait.2 = round;
        }
        wait.1 <= NOTE_WAIT_ROUNDS
    }
}

/// A clip id as this app mints them: a UUID's alphabet, of a UUID's length or less.
fn is_an_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn sanitize(uti: &str) -> String {
    uti.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect()
}

fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

impl LocalHistory for StoreHistory {
    fn apply(&mut self, op: &Apply) -> Result<(), String> {
        match op {
            Apply::UpsertClip(c) => {
                self.boards_touched = true;
                self.upsert_clip(c)
            }
            Apply::AttachFlavor { hash, uti, bytes } => self.attach(hash, uti, bytes),
            Apply::RemoveClip { hash } => {
                self.boards_touched = true;
                match clips::find_by_hash(&self.store, hash).map_err(Self::err)? {
                    Some(row) => clips::delete(&self.store, &row.id).map(|_| ()).map_err(Self::err),
                    None => Ok(()),
                }
            }
            Apply::EraseClip { hash } => {
                self.boards_touched = true;
                let erased = trash::erase_now_counted(&self.store, hash).map_err(Self::err)?;
                self.scrub_pending |= erased.erased() > 0;
                erased.finish().map(|_| ()).map_err(Self::err)
            }
            Apply::EraseCopiedBefore { hash, at } => {
                let before: bool = self
                    .store
                    .conn()
                    .query_row("SELECT EXISTS(SELECT 1 FROM clips WHERE hash = ?1 AND last_copied_at <= ?2)", params![hash, at], |r| r.get(0))
                    .map_err(Self::err)?;
                if before {
                    self.boards_touched = true;
                    let erased = trash::erase_now_counted(&self.store, hash).map_err(Self::err)?;
                    self.scrub_pending |= erased.erased() > 0;
                    erased.finish().map(|_| ()).map_err(Self::err)?;
                }
                Ok(())
            }
            Apply::UpsertBoard(board) => self.upsert_board(board),
            Apply::RemoveBoard { id } => {
                self.boards_touched = true;
                self.removed_items = true;
                boards::apply_synced_removal(&self.store, id, SystemTime::now()).map_err(Self::err)
            }
            Apply::UpsertSnippet(snippet) => self.upsert_snippet(snippet),
            Apply::RemoveSnippet { id } => {
                self.removed_items = true;
                if let Some(live) = self.live_snippets.as_mut() {
                    live.remove(id);
                }
                snippets::apply_synced_removal(&self.store, id, SystemTime::now()).map_err(Self::err)
            }
            Apply::UpsertNote { id, title, body, pinned } => {
                self.upsert_note(id, title, Some(body), *pinned)?;
                self.notes_applied.push(NoteApplied::Written(id.clone()));
                Ok(())
            }
            // A note this Mac could not send (D14): its words stay; the title and pin are the Nest's.
            Apply::UpsertNoteTitle { id, title, pinned } => {
                if notes::get(&self.store, id).map_err(Self::err)?.is_some() {
                    self.upsert_note(id, title, None, *pinned)?;
                    self.notes_applied.push(NoteApplied::Written(id.clone()));
                }
                Ok(())
            }
            Apply::RemoveNote { id } => {
                if notes::delete(&self.store, id).map_err(Self::err)? {
                    self.notes_applied.push(NoteApplied::Removed(id.clone()));
                }
                Ok(())
            }
            // One key — or both halves of the ignored-apps pair, and neither when the pair is not
            // whole (`local::settings_to_write`) — in ONE write: both halves are published together
            // (`Settings::set_many`), so the capture poller and the selection read
            // (`capture::filter::ignored_apps`) never see one half new and the other old. A save
            // the disk refuses leaves both in effect, and is reported, so the apply is tried again.
            Apply::SetSetting { key, value_json } => {
                let writes = super::local::settings_to_write(key, value_json)?;
                let entries: Vec<(&str, serde_json::Value)> = writes.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
                self.settings.set_many(&entries).map(|_| ()).map_err(Self::err)
            }
            // Shown from the status; the clips are already gone by their tombstones, and the boards
            // and snippets by their removals — erased when the round ends (`finished`).
            Apply::Notice { .. } => {
                self.erase_applied = true;
                Ok(())
            }
        }
    }

    fn may_publish(&self, hash: &str) -> bool {
        // Live here and shown: a clip hidden, deleted or evicted since it was stamped keeps its
        // bytes on this Mac. An error reading is a no, for the same reason.
        clips::find_by_hash(&self.store, hash).ok().flatten().is_some_and(|c| !clips::is_secret(&c))
    }

    fn take_wait(&mut self) -> bool {
        std::mem::take(&mut self.waited)
    }

    fn read_file(&self, path: &str) -> Option<Vec<u8>> {
        std::fs::read(path).ok()
    }

    fn flavour_bytes(&self, hash: &str, uti: &str) -> Option<Vec<u8>> {
        // The live clip's flavour, as a paste reads it: inline in `clip_flavors`, or its file.
        let clip = clips::find_by_hash(&self.store, hash).ok().flatten()?;
        let sources = clips::paste_sources(&self.store, &clip.id).ok().flatten()?;
        let (_, inline, path) = sources.into_iter().find(|(u, _, _)| u == uti)?;
        inline.or_else(|| path.and_then(|p| std::fs::read(p).ok()))
    }

    fn names(&self) -> &dyn NameRules {
        &StoreNames
    }

    fn finished(&mut self) {
        self.live_snippets = None;
        // Another Mac erased everything, boards and snippets included (the owner's ruling 3): what
        // its removals took off this Mac's lists is erased now, with whatever this Mac held for ⌘Z
        // — an erase is never a delete ⌘Z takes back, here or there, as it is not for a clip.
        let erase = std::mem::take(&mut self.erase_applied);
        let removed = std::mem::take(&mut self.removed_items);
        if erase && removed && !boards::ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS {
            const EVERY_ONE: &str = "9999-12-31T23:59:59Z";
            let erased = boards::purge_deleted(&self.store, EVERY_ONE).and_then(|_| snippets::purge_deleted(&self.store, EVERY_ONE));
            if let Err(e) = erased {
                tracing::warn!("the boards and snippets another Mac's erase removed are held for undo here until the next erase: {e}");
            }
            self.boards_touched = true;
        }
        // What the round's erases freed is overwritten in the file (`secure_delete`); the log's
        // frames that still hold it go now, in one checkpoint for the whole erase.
        if self.scrub_pending {
            match self.store.scrub() {
                Ok(()) => self.scrub_pending = false,
                Err(e) => tracing::warn!("the write-ahead log could not be emptied after an erase from another Mac; tried again next round: {e}"),
            }
        }
        if std::mem::take(&mut self.boards_touched) {
            if let Some(changed) = &self.boards_changed {
                changed();
            }
        }
        self.ended = store_now(&self.store);
        let applied = std::mem::take(&mut self.notes_applied);
        if !applied.is_empty() {
            if let Some(changed) = &self.notes_changed {
                changed(&applied);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::apply::AppliedFlavor;

    fn history() -> (StoreHistory, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("scratch");
        let store = Arc::new(Store::open_in_memory().expect("a store"));
        let settings = Arc::new(Settings::load(dir.path()));
        let mut h = StoreHistory::new(store, settings, dir.path().to_path_buf());
        // Every write a test makes here is before "the last round ended": the apply as these tests
        // knew it. The wait for a note written since is its own test's (re-check #8).
        h.rounds_since = Some("9999-12-31T23:59:59.999Z".into());
        (h, dir)
    }

    #[test]
    fn a_remote_erase_marks_the_wal_for_scrubbing_before_reporting_shell_residue() {
        let dir = tempfile::tempdir().expect("scratch");
        let store = Arc::new(Store::open(&dir.path().join("dibs.db")).expect("a store"));
        let settings = Arc::new(Settings::load(dir.path()));
        let mut history = StoreHistory::new(store, settings, dir.path().to_path_buf());
        local_text(&history, "sha-shell-residue", "private remote erase");
        std::fs::write(dir.path().join(crate::shell::store::FILE_NAME), b"not a sqlite database").unwrap();

        let result = history.apply(&Apply::EraseClip { hash: "sha-shell-residue".into() });

        assert!(result.is_err(), "the shell residue was not reported");
        assert!(history.scrub_pending, "the shell error returned before sync remembered to scrub the WAL");
        history.finished();
        assert!(!history.scrub_pending, "the round did not run the scrub it remembered");
    }

    /// What a blob sent again is sealed from (`Engine::round`, step 6b): the live clip's flavour, as
    /// the store holds it — and nothing for a type it does not have, or a clip it does not.
    #[test]
    fn flavour_bytes_reads_the_live_clips_flavour_as_the_store_holds_it() {
        let (mut h, _dir) = history();
        h.apply(&Apply::UpsertClip(Box::new(remote("sha-remote")))).expect("applies");
        assert_eq!(h.flavour_bytes("sha-remote", TEXT_UTI), Some(b"copied on the other Mac".to_vec()));
        assert_eq!(h.flavour_bytes("sha-remote", "public.png"), None);
        assert_eq!(h.flavour_bytes("sha-nowhere", TEXT_UTI), None);
        // A large flavour is on disk under `blobs/`: read from its file.
        let png = vec![7u8; 200_000];
        h.apply(&Apply::AttachFlavor { hash: "sha-remote".into(), uti: "public.png".into(), bytes: png.clone() }).expect("attaches");
        assert_eq!(h.flavour_bytes("sha-remote", "public.png"), Some(png));
    }

    fn remote(hash: &str) -> AppliedClip {
        AppliedClip {
            hash: hash.into(),
            id: "0192aaaa-0000-7000-8000-000000000001".into(),
            preview_text: "copied on the other Mac".into(),
            utis: vec![TEXT_UTI.into()],
            first_copied_at: "2026-10-01T09:00:00Z".into(),
            last_copied_at: "2026-10-28T09:00:00Z".into(),
            copy_count: 5,
            pinned: true,
            pin_alias: Some("t".into()),
            label: Some("deploy".into()),
            secret: false,
            source_bundle_id: "com.apple.Safari".into(),
            source_name: "Safari".into(),
            flavors: vec![AppliedFlavor { uti: TEXT_UTI.into(), size: 23, bytes: Some(b"copied on the other Mac".to_vec()) }],
            shown_again: false,
            new_here: false,
        }
    }

    /// F5-1: a clip hidden here before it ever synced — its hide told to nobody — keeps its hide,
    /// its pin, its name and its letter when another Mac's copy of the same text lands on its row,
    /// shown and unpinned; the hide is handed to the service to tell, once; and only a show after a
    /// hide this Mac applied (`shown_again`) shows it here.
    #[test]
    fn a_clip_hidden_here_stays_hidden_pinned_and_named_under_another_macs_copy_of_it() {
        let (mut h, _dir) = history();
        let id = local_text(&h, "sha-r", "sk-live-HIDDEN-HERE");
        clips::set_label(&h.store, &id, Some("prod key")).expect("named");
        clips::set_alias(&h.store, &id, Some("k")).expect("lettered");
        clips::set_secret(&h.store, &id, true).expect("hidden");
        let mut theirs = remote("sha-r");
        (theirs.pinned, theirs.pin_alias, theirs.label, theirs.new_here) = (false, None, None, true);
        h.apply(&Apply::UpsertClip(Box::new(theirs.clone()))).expect("applies");
        let row = clips::find_by_hash(&h.store, "sha-r").expect("reads").expect("a row");
        assert!(clips::is_secret(&row), "another Mac's copy showed a clip hidden here");
        assert_eq!(row.preview_text, "prod key", "the list draws the hidden clip's text");
        assert!(row.pinned, "a clip hidden here was unpinned, so eviction can take it");
        assert_eq!(row.meta.get(clips::META_LABEL_KEY).and_then(Value::as_str), Some("prod key"), "its name went");
        assert_eq!(row.pin_alias.as_deref(), Some("k"), "its letter went");
        assert_eq!(row.copy_count, 5, "the counts are the Nest's, as for any clip");
        assert_eq!(h.take_untold_hides(), vec!["sha-r".to_owned()], "the hide the Nest never heard is not told");
        assert!(h.take_untold_hides().is_empty(), "told twice");
        // A later record of it, not new here: still hidden, and the hide is not told again.
        theirs.new_here = false;
        theirs.copy_count = 6;
        h.apply(&Apply::UpsertClip(Box::new(theirs.clone()))).expect("applies");
        let row = clips::find_by_hash(&h.store, "sha-r").expect("reads").expect("a row");
        assert!(clips::is_secret(&row) && row.pinned && row.pin_alias.as_deref() == Some("k"));
        assert_eq!(row.copy_count, 6);
        assert!(h.take_untold_hides().is_empty());
        // Shown again on another Mac after a hide this Mac applied: shown here, as the Nest has it.
        theirs.shown_again = true;
        h.apply(&Apply::UpsertClip(Box::new(theirs))).expect("applies");
        let row = clips::find_by_hash(&h.store, "sha-r").expect("reads").expect("a row");
        assert!(!clips::is_secret(&row), "shown again on another Mac, still hidden here");
        assert_eq!(row.preview_text, "sk-live-HIDDEN-HERE");
        assert!(h.take_untold_hides().is_empty());
    }

    #[test]
    fn a_hide_applied_by_sync_announces_the_row_after_the_same_records_metadata() {
        // R8G-9: sync used to emit immediately after `set_secret`, before the same record's label,
        // alias and pin setters. The open list then retained the old name indefinitely because no
        // round-end row refresh followed. Observe the row exactly when production re-reads it.
        type Seen = (Vec<String>, Option<String>, Option<String>, bool, bool);
        let heard: Arc<std::sync::Mutex<Vec<Seen>>> = Arc::default();
        let (h, _dir) = history();
        let id = local_text(&h, "sha-sensitive", "safe fixture text");
        clips::set_label(&h.store, &id, Some("old name")).expect("old name");
        clips::set_alias(&h.store, &id, Some("o")).expect("old alias");
        let store = h.store.clone();
        let mut h = h.with_hidden_clips_changed(Some({
            let heard = heard.clone();
            Arc::new(move |ids: &[String]| {
                let row = clips::get(&store, &ids[0]).expect("reads").expect("the hidden row");
                heard.lock().unwrap().push((
                    ids.to_vec(),
                    row.meta.get(clips::META_LABEL_KEY).and_then(Value::as_str).map(str::to_owned),
                    row.pin_alias.clone(),
                    row.pinned,
                    clips::is_secret(&row),
                ));
            })
        }));
        let mut theirs = remote("sha-sensitive");
        theirs.secret = true;
        theirs.preview_text.clear();
        theirs.label = Some("new name".into());
        theirs.pin_alias = Some("n".into());
        theirs.pinned = true;

        h.apply(&Apply::UpsertClip(Box::new(theirs.clone()))).expect("applies");
        assert_eq!(
            *heard.lock().unwrap(),
            [(vec![id.clone()], Some("new name".into()), Some("n".into()), true, true)],
            "the open list was notified before the sync record's metadata settled"
        );
        h.apply(&Apply::UpsertClip(Box::new(theirs))).expect("an idempotent repeat applies");
        assert_eq!(heard.lock().unwrap().len(), 1, "an idempotent hide was announced twice");
        h.finished();

        assert_eq!(heard.lock().unwrap().len(), 1, "the round end repeated a final row");
        let hidden = clips::get(&h.store, &id).expect("reads").expect("the clip remains");
        assert!(clips::is_secret(&hidden));
        assert_ne!(hidden.preview_text, "safe fixture text", "the callback would expose the hidden body");
    }

    /// F5-1, the verdict's aside: a hide from another Mac pins the clip here, as a hide made here
    /// does (`set_secret`) — a hide tells no pin, so the Nest's "unpinned" said nothing of it, and
    /// the apply unpinned what it had just hidden.
    #[test]
    fn a_clip_hidden_on_another_mac_is_pinned_here_as_one_hidden_here_is() {
        let (mut h, _dir) = history();
        let mut theirs = remote("sha-r");
        (theirs.pinned, theirs.pin_alias, theirs.label) = (false, None, None);
        h.apply(&Apply::UpsertClip(Box::new(theirs.clone()))).expect("applies");
        assert!(!clips::find_by_hash(&h.store, "sha-r").expect("reads").expect("a row").pinned, "the premise");
        theirs.secret = true;
        theirs.preview_text = String::new();
        h.apply(&Apply::UpsertClip(Box::new(theirs))).expect("applies");
        let row = clips::find_by_hash(&h.store, "sha-r").expect("reads").expect("a row");
        assert!(clips::is_secret(&row), "the premise: hidden");
        assert!(row.pinned, "hidden on another Mac, and left unpinned here for eviction to take");
        assert!(h.take_untold_hides().is_empty(), "a hide from the Nest told back to it");
    }

    #[test]
    fn a_clip_from_another_mac_becomes_a_row_with_its_pin_name_letter_counts_and_text() {
        let (mut h, _dir) = history();
        h.apply(&Apply::UpsertClip(Box::new(remote("sha-r")))).expect("applies");
        let row = clips::find_by_hash(&h.store, "sha-r").expect("reads").expect("a row");
        assert!(row.pinned);
        assert_eq!(row.pin_alias.as_deref(), Some("t"));
        assert_eq!(row.copy_count, 5);
        assert_eq!(row.first_copied_at, "2026-10-01T09:00:00Z");
        assert_eq!(clips::plain_text(&h.store, &row.id).expect("reads").as_deref(), Some("copied on the other Mac"));
        assert_eq!(row.meta.get(clips::META_LABEL_KEY).and_then(Value::as_str), Some("deploy"));
        // Applied twice: one row, unchanged.
        h.apply(&Apply::UpsertClip(Box::new(remote("sha-r")))).expect("applies");
        assert_eq!(clips::count(&h.store).expect("counts"), 1);
    }

    #[test]
    fn hiding_from_another_mac_hides_the_row_here_and_a_delete_holds_it() {
        let (mut h, _dir) = history();
        h.apply(&Apply::UpsertClip(Box::new(remote("sha-r")))).expect("applies");
        let mut hidden = remote("sha-r");
        hidden.secret = true;
        hidden.preview_text = "deploy".into();
        h.apply(&Apply::UpsertClip(Box::new(hidden))).expect("applies");
        let row = clips::find_by_hash(&h.store, "sha-r").expect("reads").expect("a row");
        assert!(clips::is_secret(&row));
        assert!(!row.preview_text.contains("other Mac"), "a hidden clip shows its name, not its text");
        h.apply(&Apply::RemoveClip { hash: "sha-r".into() }).expect("applies");
        assert!(clips::find_by_hash(&h.store, "sha-r").expect("reads").is_none());
    }

    /// Another Mac copied a clip again after this Mac deleted it: the row held in this Mac's delete
    /// window comes back, rather than a second row the `UNIQUE` hash refuses on every round.
    #[test]
    fn a_clip_another_mac_brought_back_revives_the_row_held_here() {
        let (mut h, _dir) = history();
        h.apply(&Apply::UpsertClip(Box::new(remote("sha-r")))).expect("applies");
        let id = clips::find_by_hash(&h.store, "sha-r").expect("reads").expect("a row").id;
        h.apply(&Apply::RemoveClip { hash: "sha-r".into() }).expect("held");
        assert!(clips::find_by_hash(&h.store, "sha-r").expect("reads").is_none());
        let mut again = remote("sha-r");
        again.copy_count = 6;
        h.apply(&Apply::UpsertClip(Box::new(again))).expect("the held row comes back");
        let row = clips::find_by_hash(&h.store, "sha-r").expect("reads").expect("live again");
        assert_eq!((row.id.as_str(), row.copy_count), (id.as_str(), 6));
    }

    /// A clip id from another Mac becomes a directory name under `blobs/`, so one that is not an
    /// id — `../../x` from a buggy or hostile peer that holds the key — is replaced with one minted
    /// here, and its files stay under `blobs/`.
    #[test]
    fn a_clip_id_that_is_not_an_id_is_replaced_and_its_files_stay_under_blobs() {
        let (mut h, dir) = history();
        let mut odd = remote("sha-odd");
        odd.id = "../../outside".into();
        h.apply(&Apply::UpsertClip(Box::new(odd))).expect("applies");
        let row = clips::find_by_hash(&h.store, "sha-odd").expect("reads").expect("a row");
        assert_ne!(row.id, "../../outside");
        assert!(uuid::Uuid::parse_str(&row.id).is_ok(), "{}", row.id);
        h.apply(&Apply::AttachFlavor { hash: "sha-odd".into(), uti: "public.png".into(), bytes: vec![1u8; 200_000] }).expect("attaches");
        let path: String = h.store.conn().query_row("SELECT file_path FROM clip_flavors WHERE uti = 'public.png'", [], |r| r.get(0)).expect("a file");
        let path = Path::new(&path);
        assert!(path.starts_with(dir.path().join("blobs")), "{path:?}");
        assert!(!path.components().any(|c| c == std::path::Component::ParentDir), "{path:?}");
    }

    #[test]
    fn a_large_flavour_attaches_once_on_disk_and_raises_the_cost() {
        let (mut h, _dir) = history();
        h.apply(&Apply::UpsertClip(Box::new(remote("sha-r")))).expect("applies");
        let cost = |h: &StoreHistory| -> i64 {
            h.store.conn().query_row("SELECT cost FROM clips WHERE hash = 'sha-r'", [], |r| r.get(0)).expect("cost")
        };
        let before = cost(&h);
        let png = vec![9u8; 200_000];
        for _ in 0..2 {
            h.apply(&Apply::AttachFlavor { hash: "sha-r".into(), uti: "public.png".into(), bytes: png.clone() }).expect("attaches");
        }
        let flavors: i64 = h.store.conn().query_row("SELECT COUNT(*) FROM clip_flavors WHERE uti = 'public.png'", [], |r| r.get(0)).expect("count");
        assert_eq!(flavors, 1, "attached once");
        assert!(cost(&h) > before, "and the byte budget sees it");
    }

    #[test]
    fn a_note_keeps_its_id_from_the_other_mac_and_a_setting_is_validated() {
        let (mut h, _dir) = history();
        h.apply(&Apply::UpsertNote { id: "0192-note".into(), title: "groceries".into(), body: "milk".into(), pinned: true }).expect("applies");
        let note = notes::get(&h.store, "0192-note").expect("reads").expect("the same id");
        assert_eq!((note.title.as_str(), note.body.as_str(), note.pinned), ("groceries", "milk", true));
        h.apply(&Apply::UpsertNote { id: "0192-note".into(), title: "shopping".into(), body: "milk".into(), pinned: false }).expect("applies");
        assert_eq!(notes::get(&h.store, "0192-note").expect("reads").expect("present").title, "shopping");
        h.apply(&Apply::RemoveNote { id: "0192-note".into() }).expect("applies");
        assert!(notes::get(&h.store, "0192-note").expect("reads").is_none());

        h.apply(&Apply::SetSetting { key: "appearance.showFooter".into(), value_json: "false".into() }).expect("a valid value");
        assert_eq!(h.settings.get_bool("appearance.showFooter"), Some(false));
        assert!(h.apply(&Apply::SetSetting { key: "appearance.showFooter".into(), value_json: "\"loud\"".into() }).is_err(), "the schema refuses it");
    }

    /// A pin from another Mac is not a change to a note's words, so it must not move `updated_at`
    /// — the token an open sticky's guarded save compares (`notes::update_if_unchanged`): moved, the
    /// sticky's next save would be refused as having lost a race nobody ran (st040).
    #[test]
    fn a_pin_from_another_mac_leaves_an_open_editors_copy_current() {
        let (mut h, _dir) = history();
        h.apply(&Apply::UpsertNote { id: "0192-note".into(), title: "groceries".into(), body: "milk".into(), pinned: false }).expect("applies");
        let opened = notes::get(&h.store, "0192-note").expect("reads").expect("present");
        h.apply(&Apply::UpsertNote { id: "0192-note".into(), title: "groceries".into(), body: "milk".into(), pinned: true }).expect("applies");
        let now = notes::get(&h.store, "0192-note").expect("reads").expect("present");
        assert!(now.pinned);
        assert_eq!(now.updated_at, opened.updated_at, "only the pin changed");
        let saved = notes::update_if_unchanged(&h.store, "0192-note", "groceries", "milk and eggs", &opened.updated_at).expect("saves");
        assert!(matches!(saved, notes::Saved::Written { .. }), "{saved:?}");
        // New words from the other Mac do move it, and the open copy is then stale.
        h.apply(&Apply::UpsertNote { id: "0192-note".into(), title: "groceries".into(), body: "bread".into(), pinned: true }).expect("applies");
        let stale = notes::update_if_unchanged(&h.store, "0192-note", "groceries", "mine", &opened.updated_at).expect("answers");
        assert!(matches!(stale, notes::Saved::Changed { ref note } if note.body == "bread"), "{stale:?}");
    }

    /// The time a history is made reads as the store's own: the same form, never later, so the
    /// first round's "written since" compares like every later round's.
    #[test]
    fn the_time_a_history_is_made_reads_like_the_stores() {
        let dir = tempfile::tempdir().expect("scratch");
        let store = Arc::new(Store::open_in_memory().expect("a store"));
        let settings = Arc::new(Settings::load(dir.path()));
        let h = StoreHistory::new(store.clone(), settings, dir.path().to_path_buf());
        let made = h.rounds_since.clone().expect("the clock says the time");
        let stores = store_now(&store).expect("the store says the time");
        assert_eq!(made.len(), stores.len(), "{made} against {stores}");
        assert!(made.ends_with('Z') && made.as_bytes()[19] == b'.', "{made}");
        assert!(made <= stores, "made {made}, after the store's {stores}");
    }

    /// The final re-check's #18: the wait's line moves on only past a round that left nothing of this
    /// Mac's unstamped — a round that stamped nothing it had to says nothing of a note written since.
    #[test]
    fn the_wait_line_moves_on_only_past_a_round_that_stamped_everything() {
        let (mut h, _dir) = history();
        h.rounds_since = Some("2000-01-01T00:00:00.000Z".into());
        h.finished();
        h.all_stamped(false);
        assert_eq!(h.rounds_since.as_deref(), Some("2000-01-01T00:00:00.000Z"), "a round that left words unstamped moved the line");
        h.all_stamped(true);
        assert!(h.rounds_since.as_deref() > Some("2000-01-01T00:00:00.000Z"), "a round that stamped everything left the line");
    }

    /// Re-check #8: an autosave here that lands after a round stamped what was queued is newer than
    /// what the round resolved. Not written over: the apply waits, and once a round has ended after
    /// it — its words stamped — the resolved value is written. The note's id stays its own, and a
    /// note written before the round began is applied at once (the control).
    #[test]
    fn a_note_written_here_during_a_round_waits_rather_than_being_written_over() {
        let (mut h, _dir) = history();
        h.apply(&Apply::UpsertNote { id: "0192-n".into(), title: "plan".into(), body: "from the other Mac".into(), pinned: false }).expect("applies");
        h.finished();
        // Backdated: ended before this test's own writes, by a clock that does not depend on speed.
        h.rounds_since = Some("2000-01-01T00:00:00.000Z".into());
        notes::update(&h.store, "0192-n", "plan", "typed here, not yet sent").unwrap();
        let waited = h.apply(&Apply::UpsertNote { id: "0192-n".into(), title: "plan".into(), body: "an older resolve".into(), pinned: false });
        assert!(waited.is_err() && h.take_wait(), "{waited:?}");
        assert_eq!(notes::get(&h.store, "0192-n").unwrap().unwrap().body, "typed here, not yet sent");
        h.rounds_since = Some("2999-01-01T00:00:00.000Z".into());
        h.apply(&Apply::UpsertNote { id: "0192-n".into(), title: "plan".into(), body: "resolved after it was sent".into(), pinned: false }).expect("applies");
        assert_eq!(notes::get(&h.store, "0192-n").unwrap().unwrap().body, "resolved after it was sent");
    }

    /// The final re-check #16: a note stamped AHEAD of the clock — written while it ran fast, and
    /// `updated_at` never goes back (`notes::NEXT`) — stayed "written since the last round" after
    /// the clock was corrected, and waited for ever: no change from another Mac was applied to it
    /// again. Now a note waits while its `updated_at` moves from round to round, and at most
    /// `NOTE_WAIT_ROUNDS` rounds at one — rounds that stamped everything (#18), since one that did
    /// not may not have sent the words; a second try within a round is the same round.
    #[test]
    fn a_note_stamped_ahead_of_the_clock_waits_a_bounded_number_of_rounds_and_one_still_being_written_waits_on() {
        let (mut h, _dir) = history();
        let resolve = |h: &mut StoreHistory, body: &str| h.apply(&Apply::UpsertNote { id: "0192-f".into(), title: "plan".into(), body: body.into(), pinned: false });
        resolve(&mut h, "from the other Mac").expect("applies");
        let ahead = |h: &StoreHistory| {
            h.store.conn().execute("UPDATE notes SET updated_at = '2999-01-01T00:00:00.000Z' WHERE id = '0192-f'", []).unwrap();
        };
        ahead(&h);
        let mut waited = 0;
        for _ in 0..=NOTE_WAIT_ROUNDS + 1 {
            h.rounds_since = Some("2000-01-01T00:00:00.000Z".into());
            let first = resolve(&mut h, "an edit from the other Mac");
            if first.is_ok() {
                break;
            }
            assert!(h.take_wait(), "{first:?}");
            assert!(resolve(&mut h, "an edit from the other Mac").is_err() && h.take_wait(), "the retry in the same round did not wait");
            waited += 1;
            // Rounds that left this Mac's words unstamped (#18) count for nothing: the words may not be sent.
            for _ in 0..NOTE_WAIT_ROUNDS + 1 {
                h.finished();
                h.all_stamped(false);
                h.rounds_since = Some("2000-01-01T00:00:00.000Z".into());
                assert!(resolve(&mut h, "an edit from the other Mac").is_err() && h.take_wait(), "a round that stamped nothing ended the wait");
            }
            h.finished();
            h.all_stamped(true);
        }
        assert_eq!(waited, NOTE_WAIT_ROUNDS, "a note stamped ahead of the clock waited {waited} rounds");
        assert_eq!(notes::get(&h.store, "0192-f").unwrap().unwrap().body, "an edit from the other Mac", "it waited for ever");

        // Still being written here, round after round: it waits on, past the bound.
        ahead(&h);
        for n in 0..NOTE_WAIT_ROUNDS + 2 {
            notes::update(&h.store, "0192-f", "plan", &format!("typing, round {n}")).unwrap();
            h.rounds_since = Some("2000-01-01T00:00:00.000Z".into());
            assert!(resolve(&mut h, "an older resolve").is_err() && h.take_wait(), "round {n}: written over while still being written");
            h.finished();
            h.all_stamped(true);
        }
    }

    /// An open sticky must hear when sync rewrites or removes its note (st040, the re-check's open
    /// item 2): the round says which notes it wrote and which it removed, once, when it ends — and
    /// a removal of a note this Mac never had says nothing.
    #[test]
    fn a_round_tells_which_notes_it_wrote_and_removed_when_it_ends() {
        let heard: Arc<std::sync::Mutex<Vec<Vec<NoteApplied>>>> = Arc::default();
        let (h, _dir) = history();
        let mut h = h.with_notes_changed(Some({
            let heard = heard.clone();
            Arc::new(move |applied: &[NoteApplied]| heard.lock().unwrap().push(applied.to_vec()))
        }));
        h.apply(&Apply::UpsertNote { id: "0192-a".into(), title: "a".into(), body: "one".into(), pinned: false }).expect("applies");
        h.apply(&Apply::UpsertNote { id: "0192-b".into(), title: "b".into(), body: "two".into(), pinned: false }).expect("applies");
        h.apply(&Apply::RemoveNote { id: "0192-b".into() }).expect("applies");
        h.apply(&Apply::RemoveNote { id: "0192-never-here".into() }).expect("applies");
        assert!(heard.lock().unwrap().is_empty(), "nothing until the round ends");
        h.finished();
        assert_eq!(
            *heard.lock().unwrap(),
            [vec![
                NoteApplied::Written("0192-a".into()),
                NoteApplied::Written("0192-b".into()),
                NoteApplied::Removed("0192-b".into()),
            ]]
        );
        // A round that touched no note says nothing.
        h.finished();
        assert_eq!(heard.lock().unwrap().len(), 1);
    }

    /// The ignored-apps pair is applied whole even when the disk refuses to save it: the first half
    /// is in effect the moment `Settings::set` returns `NotSaved`, so the second must follow, or the
    /// list changes polarity. The error is still reported, so the apply is tried again.
    #[cfg(unix)]
    #[test]
    fn the_ignored_apps_pair_is_applied_whole_even_when_the_disk_refuses_the_save() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("scratch");
        let store = Arc::new(Store::open_in_memory().expect("a store"));
        let settings = Arc::new(Settings::load(dir.path()));
        settings.set(crate::sync::local::IGNORED_APPS, serde_json::json!(["com.old.app"])).expect("set");
        let mut h = StoreHistory::new(store, settings.clone(), dir.path().to_path_buf());
        // A folder Dibs cannot write: every save from here is refused.
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).expect("read-only");
        let refused = std::fs::write(dir.path().join("probe"), b"x").is_err();
        let pair = crate::sync::local::ignored_apps_pair(r#"["com.work.vpn"]"#, "true").expect("whole");
        let crate::sync::local::LocalChange::SettingChanged { key, value_json } = pair else { panic!("a setting") };
        let applied = h.apply(&Apply::SetSetting { key, value_json });
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("writable again");
        assert!(refused, "the folder must refuse writes for this test to mean anything (running as root?)");
        assert!(applied.is_err(), "an unsaved pair is reported, so the apply is tried again");
        assert_eq!(settings.get_string_list(crate::sync::local::IGNORED_APPS), Some(vec!["com.work.vpn".to_owned()]));
        assert_eq!(settings.get_bool(crate::sync::local::IGNORED_APPS_INVERTED), Some(true), "the polarity followed its list");
    }

    // ─── Boards and snippets, and an erase, from another Mac (phase 2) ───

    fn board(id: &str, name: &str, members: &[(&str, &str)]) -> Apply {
        Apply::UpsertBoard(Box::new(ResolvedBoard {
            id: id.into(),
            name: name.into(),
            position: "M".into(),
            members: members.iter().map(|(h, k)| ((*h).to_owned(), (*k).to_owned())).collect(),
            mentioned: members.iter().map(|(h, _)| (*h).to_owned()).collect(),
        }))
    }

    fn local_text(h: &StoreHistory, hash: &str, text: &str) -> String {
        clips::insert(
            &h.store,
            &clips::NewClip {
                id: clips::new_id(),
                kind: crate::contracts::ClipKind::Text,
                hash: hash.into(),
                preview_text: text.into(),
                source: ClipSource { bundle_id: None, app_name: None },
                meta: serde_json::json!({}),
                flavors: vec![clips::NewFlavor { uti: TEXT_UTI.into(), bytes: clips::FlavorBytes::Inline(text.as_bytes().to_vec()) }],
                copied_at: "2026-10-29T09:00:00Z".into(),
            },
        )
        .expect("inserts")
        .id
    }

    /// MAX_BOARDS holds on apply: a 65th board from another Mac waits, said, until one is
    /// deleted here; a board already here is applied whatever the count.
    #[test]
    fn a_board_from_another_mac_waits_while_this_mac_holds_the_most_boards() {
        let (mut h, _dir) = history();
        let mine: Vec<String> = (0..boards::MAX_BOARDS).map(|n| boards::create(&h.store, &format!("Board {n}")).expect("made").id).collect();
        let refused = h.apply(&board("0192ffff-0000-7000-8000-000000000001", "From the laptop", &[]));
        assert!(refused.as_ref().is_err_and(|e| e.contains("at most 64 boards")), "{refused:?}");
        assert_eq!(boards::list(&h.store).expect("lists").len(), boards::MAX_BOARDS);
        h.apply(&board(&mine[0], "Board 0, renamed there", &[])).expect("a board already here is applied");
        boards::delete(&h.store, &mine[1], SystemTime::now()).expect("deleted");
        h.apply(&board("0192ffff-0000-7000-8000-000000000001", "From the laptop", &[])).expect("room now");
    }

    /// MAX_CLIPS_PER_BOARD holds on apply, counting what is this Mac's alone: a hidden clip's
    /// membership, kept here, does not let the board pass 1,000.
    #[test]
    fn hidden_members_do_not_push_a_board_past_its_cap() {
        let (mut h, _dir) = history();
        let made = boards::create(&h.store, "Acme").expect("made");
        let hidden = local_text(&h, "sha-hidden", "a hidden one");
        boards::add(&h.store, &made.id, std::slice::from_ref(&hidden)).expect("added");
        clips::set_secret(&h.store, &hidden, true).expect("hidden");
        let keys: Vec<(String, String)> =
            crate::boards::order::spread(boards::MAX_CLIPS_PER_BOARD).into_iter().enumerate().map(|(n, key)| (format!("sha-{n:04}"), key)).collect();
        let members: Vec<(&str, &str)> = keys.iter().map(|(h, k)| (h.as_str(), k.as_str())).collect();
        h.apply(&board(&made.id, "Acme", &members)).expect("applies");
        let view = boards::synced_view(&h.store, &made.id).expect("reads").expect("live");
        assert_eq!(view.members.len(), boards::MAX_CLIPS_PER_BOARD, "the board passed its cap");
        assert!(view.members.iter().any(|(hash, _)| hash == "sha-hidden"), "the hidden clip's membership went");
        assert!(!view.members.iter().any(|(hash, _)| hash == "sha-0999"), "the cut was not the last in board order");
    }

    /// MAX_SNIPPETS holds on apply.
    #[test]
    fn a_snippet_from_another_mac_waits_while_this_mac_holds_the_most_snippets() {
        let (mut h, _dir) = history();
        for n in 0..snippets::MAX_SNIPPETS {
            snippets::create(&h.store, &format!("s{n}"), "body").expect("made");
        }
        let snippet = |id: &str| {
            Apply::UpsertSnippet(Box::new(ResolvedSnippet { id: id.into(), name: "laptop".into(), body: "b".into(), secret: false, shown_again: false }))
        };
        let refused = h.apply(&snippet("0192ffff-0000-7000-8000-000000000002"));
        assert!(refused.as_ref().is_err_and(|e| e.contains("at most 1000 snippets")), "{refused:?}");
        h.finished();
        assert_eq!(snippets::list(&h.store).expect("lists").len(), snippets::MAX_SNIPPETS);
    }

    /// The suffix rule's plan is kept: a board here that holds the name until its own change is
    /// applied makes the board from another Mac wait a round, rather than keep a name the store
    /// chose for it.
    #[test]
    fn a_name_another_board_here_holds_is_taken_once_it_is_given_up() {
        let (mut h, _dir) = history();
        let here = boards::create(&h.store, "Acme").expect("made");
        let there = "0192ffff-0000-7000-8000-000000000003";
        assert!(h.apply(&board(there, "Acme", &[])).is_err(), "applied under a name the store chose");
        h.apply(&board(&here.id, "Acme (2)", &[])).expect("gives the name up");
        h.apply(&board(there, "Acme", &[])).expect("takes it");
        let mut names: Vec<String> = boards::list(&h.store).expect("lists").into_iter().map(|b| b.name).collect();
        names.sort();
        assert_eq!(names, vec!["Acme".to_owned(), "Acme (2)".to_owned()]);
    }

    /// A membership this Mac keeps for ⌘Z — its clip deleted here and held — survives a board
    /// applied from another Mac, where the delete took it off.
    #[test]
    fn a_membership_held_for_undo_survives_a_board_from_another_mac() {
        let (mut h, _dir) = history();
        let made = boards::create(&h.store, "Acme").expect("made");
        let clip = local_text(&h, "sha-x", "kept on a board");
        boards::add(&h.store, &made.id, std::slice::from_ref(&clip)).expect("added");
        clips::delete(&h.store, &clip).expect("held");
        let mut gone = ResolvedBoard { id: made.id.clone(), name: "Acme".into(), position: "M".into(), members: Vec::new(), mentioned: vec!["sha-x".into()] };
        h.apply(&Apply::UpsertBoard(Box::new(gone.clone()))).expect("applies");
        assert_eq!(boards::synced_view(&h.store, &made.id).expect("reads").expect("live").members.len(), 1, "⌘Z here has no board to put it back on");
        // Once it is gone for good here too, so is its membership — the trigger's, not sync's.
        crate::store::trash::erase_window(&h.store).expect("erased");
        gone.name = "Acme".into();
        h.apply(&Apply::UpsertBoard(Box::new(gone))).expect("applies");
        assert!(boards::synced_view(&h.store, &made.id).expect("reads").expect("live").members.is_empty());
    }

    /// Phase 2, item 6: a membership synced in for a clip that never arrived does not outlive
    /// either erase of the history here — Erase everything, and an erase on quit the next launch
    /// finishes — while a clip copied since the quit keeps its place, as before.
    #[test]
    fn a_membership_of_a_clip_that_never_arrived_goes_with_both_erases() {
        for finish_of_a_quit in [false, true] {
            let (mut h, _dir) = history();
            let made = boards::create(&h.store, "Acme").expect("made");
            let key = crate::boards::order::spread(1).remove(0);
            h.apply(&board(&made.id, "Acme", &[("sha-never-arrived", key.as_str())])).expect("applies");
            let since = local_text(&h, "sha-copied-since", "copied after the quit");
            boards::add(&h.store, &made.id, std::slice::from_ref(&since)).expect("added");
            let members = |h: &StoreHistory| -> Vec<String> {
                boards::synced_view(&h.store, &made.id).expect("reads").map(|b| b.members.into_iter().map(|(hash, _)| hash).collect()).unwrap_or_default()
            };
            assert!(members(&h).contains(&"sha-never-arrived".to_owned()));
            if finish_of_a_quit {
                crate::store::boards::forget_with_history_up_to_the_quit(&h.store).expect("erases");
                assert_eq!(members(&h), vec!["sha-copied-since".to_owned()], "the finish of a quit kept a membership of a clip that never arrived");
            } else {
                trash::forget_everything(&h.store).expect("erases");
                assert!(members(&h).is_empty(), "Erase everything kept a membership");
            }
        }
    }

    /// Recheck: a snippet hidden here stays hidden under a show from another Mac — that may be a
    /// hide made here and not yet told — unless the plan says the hide was the Nest's and the
    /// show came after it (`ResolvedSnippet::shown_again`): then it is shown, with its body.
    #[test]
    fn a_snippet_hidden_here_is_shown_by_another_mac_only_after_a_hide_this_mac_applied() {
        let (mut h, _dir) = history();
        let made = snippets::create(&h.store, "sig", "Best, Sam").expect("made");
        snippets::set_secret(&h.store, &made.id, true).expect("hidden");
        let shown = |shown_again: bool| {
            Apply::UpsertSnippet(Box::new(ResolvedSnippet { id: made.id.clone(), name: "sig".into(), body: "Regards".into(), secret: false, shown_again }))
        };
        h.apply(&shown(false)).expect("applies");
        assert!(snippets::get(&h.store, &made.id).expect("reads").expect("there").secret, "a hide made here was undone by another Mac's show");
        h.apply(&shown(true)).expect("applies");
        let got = snippets::get(&h.store, &made.id).expect("reads").expect("there");
        assert!(!got.secret, "shown again on another Mac, still hidden here");
        assert_eq!(got.body.as_deref(), Some("Regards"));
    }

    /// Recheck: another Mac's "Erase everything" reaches this one as an erase per clip, and each
    /// emptied the write-ahead log — a checkpoint per clip, holding the store, for an erase of a
    /// history that has no size limit by default. The log is emptied once, when the round ends,
    /// and then holds none of the erased text.
    #[test]
    fn an_erase_from_another_mac_empties_the_log_once_when_the_round_ends() {
        let dir = tempfile::tempdir().expect("scratch");
        let path = dir.path().join("dibs.db");
        let store = Arc::new(Store::open(&path).expect("a store on disk"));
        let settings = Arc::new(Settings::load(dir.path()));
        let mut h = StoreHistory::new(store, settings, dir.path().to_path_buf());
        for n in 0..3 {
            local_text(&h, &format!("sha-{n}"), &format!("PROBE-ERASED-{n}"));
        }
        h.store.scrub().expect("a clean log to start from");
        let wal = |p: &std::path::Path| std::fs::metadata(p.with_extension("db-wal")).map(|m| m.len()).unwrap_or(0);
        for n in 0..3 {
            h.apply(&Apply::EraseClip { hash: format!("sha-{n}") }).expect("erases");
        }
        assert!(wal(&path) > 0, "the log was emptied after every clip");
        h.finished();
        assert_eq!(wal(&path), 0, "the round ended with the erased clips' frames still in the log");
        let left: i64 = h.store.conn().query_row("SELECT COUNT(*) FROM clips", [], |r| r.get(0)).expect("counts");
        assert_eq!(left, 0);
    }

    /// The owner's ruling 3: another Mac's "Erase everything" removes the boards and snippets too
    /// — and what it removed is erased here when the round ends, not held for ⌘Z, as an erased clip
    /// is not (where the constant says the erase takes them).
    #[test]
    fn an_erase_from_another_mac_erases_the_boards_and_snippets_it_removed() {
        let (mut h, _dir) = history();
        let made = boards::create(&h.store, "Acme").expect("made");
        let snippet = snippets::create(&h.store, "sig", "Best, Sam").expect("made");
        h.apply(&Apply::RemoveBoard { id: made.id.clone() }).expect("removes");
        h.apply(&Apply::RemoveSnippet { id: snippet.id.clone() }).expect("removes");
        h.apply(&Apply::Notice { device_name: "Studio".into(), erased_at: "2026-10-30T09:00:00Z".into() }).expect("notes");
        h.finished();
        let rows: i64 = h.store.conn().query_row("SELECT (SELECT COUNT(*) FROM boards) + (SELECT COUNT(*) FROM snippets)", [], |r| r.get(0)).expect("counts");
        if boards::ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS {
            assert_eq!(rows, 2, "held for ⌘Z, as a removal is");
        } else {
            assert_eq!(rows, 0, "another Mac's erase left a board or a snippet for ⌘Z here");
        }
    }

    /// Item 3: an erase from another Mac takes the clip at once — live, or held in the window,
    /// where ⌘Z would have read it.
    #[test]
    fn an_erase_from_another_mac_takes_a_live_clip_and_a_held_one_at_once() {
        let (mut h, _dir) = history();
        local_text(&h, "sha-live", "live here");
        let held = local_text(&h, "sha-held", "deleted here, held for undo");
        clips::delete(&h.store, &held).expect("held");
        for hash in ["sha-live", "sha-held"] {
            h.apply(&Apply::EraseClip { hash: hash.into() }).expect("erases");
        }
        let left: i64 = h.store.conn().query_row("SELECT COUNT(*) FROM clips", [], |r| r.get(0)).expect("counts");
        assert_eq!(left, 0, "an erased clip is still in the history or its delete window");
    }

    /// Owner decision (2026-11-05): a hide made on another Mac and applied here takes what this
    /// Mac's commands printed from the clip, as a hide made here does — the apply hides through
    /// `clips::set_secret`, which is where the shell is told. With no shell running, as at launch,
    /// in `commands.db` beside the history. A run given another clip is the control.
    #[test]
    fn a_hide_applied_from_another_mac_takes_what_this_macs_commands_printed_from_the_clip() {
        use crate::shell::store::{RunRecord, ShellStore, HIDDEN_OUTPUT};
        let dir = tempfile::tempdir().expect("scratch");
        let store = Arc::new(Store::open(&dir.path().join("dibs.db")).expect("a store"));
        let settings = Arc::new(Settings::load(dir.path()));
        let mut h = StoreHistory::new(store, settings, dir.path().to_path_buf());
        h.rounds_since = Some("9999-12-31T23:59:59.999Z".into());
        let mut theirs = remote("sha-r");
        h.apply(&Apply::UpsertClip(Box::new(theirs.clone()))).expect("applies");
        let id = clips::find_by_hash(&h.store, "sha-r").expect("reads").expect("a row").id;
        let other = local_text(&h, "sha-o", "an ordinary line");
        let shell = ShellStore::open(dir.path()).expect("commands.db");
        for (run, given, out) in [("r1", format!("clip:{id}"), "copied on the other Mac\n"), ("r2", format!("clip:{other}"), "an ordinary line\n")] {
            let record = RunRecord {
                id: run.into(),
                command: "cat".into(),
                cwd: "/tmp".into(),
                started_at_ms: crate::shell::store::now_ms(),
                exit: Default::default(),
                stdout: out.into(),
                stderr: String::new(),
                output_bytes: out.len() as u64,
                output_cut: false,
                provenance: crate::shell::classify::ShellProvenance::Typed,
                stdin_kind: Some(given),
                parent_run_id: None,
            };
            shell.record(&record, shell.epoch()).expect("recorded");
        }
        drop(shell);

        theirs.secret = true;
        theirs.preview_text = String::new();
        h.apply(&Apply::UpsertClip(Box::new(theirs))).expect("applies");
        assert!(clips::is_secret(&clips::find_by_hash(&h.store, "sha-r").expect("reads").expect("a row")), "the premise: hidden");
        let shell = ShellStore::open(dir.path()).expect("commands.db");
        assert_eq!(shell.run("r1").expect("reads").expect("r1").stdout, HIDDEN_OUTPUT, "the other Mac's hide left the output here");
        assert_eq!(shell.run("r2").expect("reads").expect("r2").stdout, "an ordinary line\n", "the control");
    }
}
