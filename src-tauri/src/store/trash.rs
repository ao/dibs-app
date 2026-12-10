//! The delete window — `DIBS-M55`: a deleted clip is held for a number of days the user
//! chose and can be put back; past the window it leaves no row and no file.
//!
//! "I cleared my clipboard, which had important info that I needed to save. Is there any way
//! to recover the deleted clipboard history?" (DL-04). In every rival the answer is no, or is
//! `sqlite3` against the write-ahead log by hand. And the one rival that *appears* to have a
//! recovery story has it by accident — Maccy's `Clear` nulls one column and leaves the rows
//! behind (DL-07, PV-43) — so a user who clears before handing over a laptop has cleared
//! nothing. **A window has to be a window**: a declared interval, after which the bytes are
//! gone. Both halves are this module.
//!
//! ## Why the row stays
//!
//! A held clip is the same row with `deleted_at` set (its own migration), not a row moved somewhere
//! else. [`clips::sweep_at_launch`] moves aside, and a week later deletes, every file under the
//! blob root that no `clip_flavors.file_path` names; a window that removed the row and kept the
//! file would be emptied by that sweep on a schedule nobody controls. Keeping the row keeps its flavours,
//! which keeps its files referenced. Every reader of the list — `clips::get`, `find_by_hash`,
//! the eviction budgets' walks and every statement in `store::search` — asks for
//! `deleted_at IS NULL`, and `count` and `total_bytes` leave the window out through the census
//! (migration 9), which keeps the held clips' costs (`store::cost`) in a sum of their own. Each
//! one is a silent bug if it does not: an unfiltered `count` would let a deleted clip consume
//! the item ceiling, so deleting one clip would evict another the user still wanted, and a byte
//! total that kept the window's clips would evict the copies made after a Clear to pay for them.
//!
//! ## Which removals are held, and which erase at once
//!
//! | Removal | Held? | Why |
//! |---|---|---|
//! | ⌥⌫ on a row ([`clips::delete`]) | **yes** | the mistake this exists for |
//! | Clear, either button ([`clips::clear`]) | **yes** | DL-04 is a *clear* the user regretted |
//! | either of those, on a **hidden** clip | no | marking a clip hidden is the user saying its contents should stop existing; a window would keep a credential on disk for a week after they asked for it to go (criterion 7) |
//! | eviction — age, count, bytes | no | a budget exists to free the space *now*: a held row still occupies the disk, so holding would make `clipboard.maxTotalBytes` a lie for a week. And no user did anything, so there is nothing to undo |
//! | the window expiring ([`purge_trash_at`]) | no | it is the erasure |
//! | forgetting on quit ([`forget_on_quit`]) | no | `clipboard.clearHistoryOnQuit` promises that quitting forgets; holding would leave a full history on disk behind a label that says otherwise (criterion 8) |
//! | the Clear sheet's "Erase everything now" ([`forget_everything`]) | no | the one way to make a history gone *now* — handing over a laptop is the case — and it says it cannot be undone; Ask's kept conversations go with it (the owner, 2026-11-05) |
//! | Settings' "Erase deleted items now" ([`erase_window`]) | no | it empties the window itself — deleted boards and snippets too |
//!
//! The first three are decided by [`held_in_window`]; eviction never reaches it, because the
//! budgets call `delete_ids` directly — which is the whole of how "eviction is not a delete"
//! is enforced, and `eviction_erases_at_once_rather_than_filling_the_window` holds it.
//!
//! ## Undo order
//!
//! **Last deleted, first restored.** One delete or one clear is one *batch*, and every row in a
//! batch carries the same `deleted_at`. [`unused_stamp`] makes a batch's stamp distinct from
//! every stamp already in the window, so ⌘Z after a clear puts back that clear's 900 rows and
//! not also the single clip deleted in the same millisecond. [`restore_latest`] takes the
//! largest stamp. Because the stack *is* the table, it survives the panel closing and the app
//! restarting, and repeated ⌘Z walks back through the whole window — which is what makes every
//! held clip reachable without a second surface.
//!
//! **A ⌘Z puts back what the history would have kept had the delete never happened**
//! ([`fitting`], by rank among the live clips, not by the room left): the rest of the batch
//! stays held under its stamp and the toast says so, a batch with nothing that fits is passed
//! over so it cannot wall off older deletes, and the eviction the restore implies — exactly the
//! live clips the rank pushes past a limit ([`Ranked::displaced`]) — is made at once, by id, and
//! named. The rank is the merged eviction's: the same order, the same age cutoff and count, and
//! the byte budget's own charges, each clip's stored cost (`store::cost`). A restored clip keeps
//! its old timestamps, so restoring what ranks below the limit would have the next copy's
//! eviction erase it for good.
//!
//! **Exact, because the costs add.** A hold and a restore change no clip's cost, so a Clear
//! undone at the byte budget puts the whole history back and erases nothing, and one clip
//! deleted and put back leaves the history the one it would have been without the delete. It
//! was not while the budget measured pages, which a hold and a restore write themselves: the
//! history measured over its budget after a ⌘Z, and holding restored clips again to pay for it
//! left a tenth of a Clear in the window and, in 38 rounds of 200, put back nothing at all for
//! one deleted clip (the verifier, round 3).
//!
//! ## Erased means the bytes
//!
//! Every erasure that tells the user something is gone — the purge, a hidden clip's delete,
//! "Erase everything now" (Ask's kept conversations too), "Erase deleted items now", quitting with
//! `clearHistoryOnQuit` — ends in [`Store::scrub`]. `secure_delete` (set on every connection) overwrites what the
//! deletes freed; the index's terms go with the row — row by row through FTS5's own
//! `secure-delete` for a small erase, and for one past `clips::bulk_erase_threshold` (64 rows,
//! more on a big history) by one `optimize` instead, because per-row cost a millisecond a clip and more as the index grew
//! (`clips::erase`); and the checkpoint empties the write-ahead log that still held the old
//! pages. Without them the
//! text was readable with `strings` from `dibs.db-wal` while Dibs ran and from
//! `dibs.db` after it closed. Blob files are unlinked, not overwritten: on APFS a
//! copy-on-write filesystem cannot promise more, and the copy says "deleted", not
//! "overwritten", for files.
//!
//! ## What this is not
//!
//! Not encryption at rest, exactly as `clips::set_secret` is not: a held clip's flavours are in
//! the database and its blobs on disk, in the clear, until the purge, as they were while it was
//! live. The window lengthens how long a non-hidden clip's bytes exist after the user removed
//! it from view — that is the bargain, and it is why hidden clips and the quit path are outside
//! it.

use super::clips::{self, EvictionPolicy, EvictionReport};
use super::{migrations, Result, Store, StoreError};
use crate::contracts::{Clip, ClipSource};
use crate::settings::{SettingKind, Settings, SCHEMA};
use rusqlite::{params, OptionalExtension};
use std::io;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The preference that names the window, in days.
pub const KEEP_DAYS_KEY: &str = "clipboard.keepDeletedForDays";

/// How many days a deleted clip is held, read from the settings and clamped to the schema's own
/// bounds.
///
/// The bounds come from the schema entry rather than from a second pair of literals here (§1.7):
/// `Settings::set` already refuses an out-of-range write, but a hand-edited `settings.json` is
/// read back unvalidated, and a `0` from it must not become "erase on the next purge" any more
/// than the schema's `min: 1` lets the control express it. A schema entry that has somehow gone
/// missing resolves to the floor of one day, which is the direction that keeps the promise that
/// bytes leave.
pub fn keep_days(settings: &Settings) -> u32 {
    let (min, max) = keep_days_bounds();
    settings
        .get_i64(KEEP_DAYS_KEY)
        .unwrap_or(min)
        .clamp(min, max)
        .try_into()
        .unwrap_or(1)
}

fn keep_days_bounds() -> (i64, i64) {
    match SCHEMA.iter().find(|def| def.key == KEEP_DAYS_KEY).map(|def| &def.kind) {
        Some(SettingKind::Int { min, max }) => ((*min).max(1), (*max).max(1)),
        _ => (1, 1),
    }
}

/// Whether a clip the user removed is held in the window or erased at once.
///
/// `hidden` is "the user marked this clip secret, or its metadata cannot be read". The second
/// half is [`clips::may_index_contents`]' rule — *"I cannot tell" must not resolve to "publish
/// it"* — applied to keeping rather than to indexing: a clip whose flag cannot be read is
/// treated as hidden, and so costs its undo rather than possibly holding a credential.
pub fn held_in_window(hidden: bool) -> bool {
    !hidden
}

/// What a user's delete or clear did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Discarded {
    /// Moved into the window: off the list, row and files intact, restorable with ⌘Z.
    pub held: Vec<String>,
    /// Erased at once — the hidden clips, which never enter the window. `blobs_removed` here is
    /// the only unlinking a delete does inside its own call.
    pub erased: EvictionReport,
}

impl Discarded {
    /// Every clip that left the list, held or erased.
    pub fn removed_ids(&self) -> impl Iterator<Item = &String> {
        self.held.iter().chain(self.erased.removed_ids.iter())
    }

    pub fn removed(&self) -> usize {
        self.held.len() + self.erased.removed_ids.len()
    }
}

/// A batch stamp: `YYYY-MM-DDTHH:MM:SS.mmmZ`, UTC.
///
/// **Its own shape, deliberately not `clips::iso8601`'s.** Every comparison against
/// `deleted_at` is a string comparison, which is chronological only while every value has one
/// shape — so this column is only ever compared with itself and with [`expiry_cutoff`], which
/// this same function writes, and never with the second-resolution copy timestamps. The
/// milliseconds are what keep two quick ⌥⌫ presses in two batches without [`unused_stamp`]
/// having to walk forward.
pub fn stamp(t: SystemTime) -> String {
    let since = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let whole = clips::iso8601(UNIX_EPOCH + Duration::from_secs(since.as_secs()));
    // `iso8601` ends in `Z`; the fraction goes before it.
    format!("{}.{:03}Z", whole.trim_end_matches('Z'), since.subsec_millis())
}

/// The first stamp at or after `now` that no batch in the window already carries.
///
/// Walking forward a millisecond at a time rather than appending a counter, so the result is
/// still a [`stamp`] — fixed-width, comparable — and a collision costs at most a few
/// milliseconds of window, never a second shape in the column.
pub fn unused_stamp(
    now: SystemTime,
    mut taken: impl FnMut(&str) -> Result<bool>,
) -> Result<String> {
    let mut t = now;
    loop {
        let candidate = stamp(t);
        if !taken(&candidate)? {
            return Ok(candidate);
        }
        t += Duration::from_millis(1);
    }
}

/// The stamp below which a held clip has outlived a window of `keep_days`.
pub fn expiry_cutoff(now: SystemTime, keep_days: u32) -> String {
    let window = Duration::from_secs(u64::from(keep_days) * 86_400);
    stamp(now.checked_sub(window).unwrap_or(UNIX_EPOCH))
}

/// How many rows one transaction of a Clear or a ⌘Z holds or puts back.
///
/// A Clear of 100,000 clips held the store's one connection for 3.9 s, and its ⌘Z for 5.2 s
/// (the verifier, at the merge): every read of the panel and every capture waited behind it.
/// In transactions of this many the connection is free between them, and a chunk is ~70 ms
/// there. The batch stays one batch — one stamp, chosen once — and the window lock
/// ([`Store::window_lock`]) keeps another change to the window from landing in a gap.
pub const WINDOW_CHUNK: usize = 2_000;

/// Between two chunks of a window change: release the connection for long enough that a
/// waiting reader or capture takes it. A mutex is not fair — the thread that just unlocked it
/// takes it straight back, and the panel's read measured 3.5 s waiting through every chunk of
/// a Clear at 100,000 clips — so the gap has to be a real one. A millisecond a chunk is 50 ms
/// over a 100,000-clip Clear.
fn let_others_in() {
    std::thread::sleep(std::time::Duration::from_millis(1));
}

/// Remove clips from the list on the user's behalf: hold what [`held_in_window`] allows, erase
/// the rest. One batch stamp for the whole call.
///
/// Classified and stamped in the same transaction, clip by clip, so a clip cannot be marked
/// hidden between being judged holdable and being held — the store is one connection behind a
/// mutex, and `set_secret` takes the same lock. In [`WINDOW_CHUNK`]s, so a Clear of a long
/// history does not hold the connection for seconds; a capture between two chunks is not in
/// the list the Clear read, so it is not cleared. The erasure runs after the commits because
/// `delete_ids` takes the lock itself.
pub(super) fn discard(store: &Store, ids: &[String], now: SystemTime) -> Result<Discarded> {
    discard_in_chunks(store, ids, now, WINDOW_CHUNK, |_| Ok(()))
}

struct DiscardPlan<'a> {
    fixed: Option<&'a str>,
    pending: Option<ClearList>,
    hidden_confirmed: bool,
}

impl<'a> DiscardPlan<'a> {
    fn delete(hidden_confirmed: bool) -> Self {
        Self { fixed: None, pending: None, hidden_confirmed }
    }

    fn clear(pending: ClearList) -> Self {
        Self { fixed: None, pending: Some(pending), hidden_confirmed: true }
    }

    fn finish(fixed: &'a str) -> Self {
        Self { fixed: Some(fixed), pending: None, hidden_confirmed: true }
    }
}

/// One row's delete with the hidden-state confirmation checked in the same transaction that
/// classifies it as recoverable or immediate. A sync hide cannot land between those decisions.
pub(super) fn discard_checked(
    store: &Store,
    id: &str,
    now: SystemTime,
    hidden_confirmed: bool,
) -> Result<Discarded> {
    let id = id.to_owned();
    discard_batch(
        store,
        std::slice::from_ref(&id),
        now,
        WINDOW_CHUNK,
        |_| Ok(()),
        DiscardPlan::delete(hidden_confirmed),
    )
}

/// [`discard`] with the chunk size and a call between chunks, so a test can stop a Clear part
/// way (an `Err` there is a process killed between two commits) or hold it open while
/// something else tries to change the window.
fn discard_in_chunks(
    store: &Store,
    ids: &[String],
    now: SystemTime,
    chunk: usize,
    between: impl FnMut(usize) -> Result<()>,
) -> Result<Discarded> {
    discard_batch(store, ids, now, chunk, between, DiscardPlan::delete(true))
}

/// The Clear a [`ClearPending`] marker records: which clips it took, under which stamp.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ClearPending {
    /// The batch's stamp, chosen before its first chunk.
    stamp: String,
    /// The newest row the Clear's list held: a clip inserted after it — copied while the Clear
    /// ran — has a larger rowid, because SQLite gives a new row the largest rowid plus one.
    max_rowid: i64,
    /// Whether it was the Clear that keeps pins.
    keep_pinned: bool,
    /// When it began, in the copy timestamps' shape: no clip first copied after it was in its
    /// list. The second bound beside `max_rowid`, because a rowid is not forever: erasing the
    /// clip that held the largest one — a hidden clip, which a Clear erases rather than holds —
    /// gives the next insert that same rowid back.
    started: String,
}

impl ClearPending {
    fn encode(&self) -> String {
        format!(
            "{}\n{}\n{}\n{}\n",
            self.stamp,
            self.max_rowid,
            u8::from(self.keep_pinned),
            self.started
        )
    }

    fn decode(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        let stamp = lines.next()?.trim().to_owned();
        let max_rowid = lines.next()?.trim().parse().ok()?;
        let keep_pinned = match lines.next()?.trim() {
            "1" => true,
            "0" => false,
            _ => return None,
        };
        let started = lines.next()?.trim().to_owned();
        // Each in its own shape, or this is not a marker this module wrote.
        let shapes = stamp.len() == stamp_len()
            && stamp.ends_with('Z')
            && started.len() == clips::iso8601(UNIX_EPOCH).len()
            && started.ends_with('Z');
        shapes.then_some(Self { stamp, max_rowid, keep_pinned, started })
    }
}

fn stamp_len() -> usize {
    stamp(UNIX_EPOCH).len()
}

/// The marker a Clear leaves beside the database while it is part-done — [`ClearPending`],
/// four lines, no clip content.
pub const CLEAR_PENDING: &str = "clear-pending";

/// [`discard_in_chunks`]'s body. `plan` keeps the ordinary delete, consent-checked delete,
/// in-progress Clear and launch-time Clear completion from becoming eight positional arguments;
/// those four paths differ only in the stamp/marker they carry and whether hidden consent is
/// required.
fn discard_batch(
    store: &Store,
    ids: &[String],
    now: SystemTime,
    chunk: usize,
    mut between: impl FnMut(usize) -> Result<()>,
    plan: DiscardPlan<'_>,
) -> Result<Discarded> {
    let DiscardPlan { fixed, pending, hidden_confirmed } = plan;
    let _window = store.window_lock();
    let mut held = Vec::new();
    let mut erase = Vec::new();
    let mut batch: Option<String> = fixed.map(str::to_owned);
    // A Clear is recorded before its first transaction: killed between two, it would leave the
    // history half-cleared on the next launch with nothing to say so — and killed after its
    // last, the hidden clips it found not yet erased. The launch finishes it
    // (`finish_pending_clear`).
    let marker = match pending {
        Some(ClearList { max_rowid, keep_pinned, started }) if !ids.is_empty() => {
            let stamp = match &batch {
                Some(stamp) => stamp.clone(),
                None => {
                    let conn = store.conn();
                    let mut taken =
                        conn.prepare("SELECT EXISTS(SELECT 1 FROM clips WHERE deleted_at = ?1)")?;
                    unused_stamp(now, |s| Ok(taken.query_row([s], |r| r.get::<_, bool>(0))?))?
                }
            };
            batch = Some(stamp.clone());
            store.dir().map(|dir| {
                let path = dir.join(CLEAR_PENDING);
                let record = ClearPending { stamp, max_rowid, keep_pinned, started };
                if let Err(e) = crate::private_files::write(&path, record.encode().as_bytes()) {
                    // Not fatal: the Clear still runs; it is the cut-short case that loses its
                    // finish, and the log says so.
                    tracing::warn!("could not mark the Clear as under way: {e}");
                }
                path
            })
        }
        _ => None,
    };
    for (n, ids) in ids.chunks(chunk.max(1)).enumerate() {
        if n > 0 {
            let_others_in();
            between(n)?;
        }
        let mut guard = store.conn();
        let tx = guard.transaction()?;
        {
            let mut read =
                tx.prepare("SELECT meta_json FROM clips WHERE id = ?1 AND deleted_at IS NULL")?;
            let mut taken = tx.prepare("SELECT EXISTS(SELECT 1 FROM clips WHERE deleted_at = ?1)")?;
            let mut hold =
                tx.prepare("UPDATE clips SET deleted_at = ?2 WHERE id = ?1 AND deleted_at IS NULL")?;

            for id in ids {
                let meta: Option<String> = read.query_row([id], |r| r.get(0)).optional()?;
                // Not there, or already in the window: nothing to remove.
                let Some(meta) = meta else { continue };
                if !held_in_window(!clips::may_index_contents(&meta)) {
                    if !hidden_confirmed {
                        return Err(StoreError::HiddenDeleteConfirmationRequired);
                    }
                    erase.push(id.clone());
                    continue;
                }
                let at = match &batch {
                    Some(at) => at.clone(),
                    None => {
                        let at = unused_stamp(now, |s| {
                            Ok(taken.query_row([s], |r| r.get::<_, bool>(0))?)
                        })?;
                        batch = Some(at.clone());
                        at
                    }
                };
                if hold.execute(params![id, at])? > 0 {
                    held.push(id.clone());
                }
            }
        }
        tx.commit()?;
    }

    let erased = clips::delete_ids(store, &erase)?;
    // The Clear is done once its rows are: held, and the hidden ones erased. The marker goes
    // now, before the scrub, which is the step most likely to fail — busy, while a reader holds
    // a snapshot — and a marker that outlived a failure the running app reported would have
    // the next launch hold, silently, everything the user had restored since (the verifier,
    // round 4: 3,001 re-held, the live history from 3,010 to 9). Not before the hidden erase,
    // though: an app killed between the last chunk and it would leave a hidden clip on the
    // list, and nothing can be restored in that gap, because nothing is running.
    if let Some(marker) = marker {
        let _ = std::fs::remove_file(marker);
    }
    // A hidden clip's delete says "deleted for good"; under WAL that is only true of the file
    // once the log is emptied. Only here, not on every discard: a held clip's bytes are
    // meant to stay.
    if !erased.is_empty() {
        store.scrub()?;
    }
    Ok(Discarded { held, erased })
}

/// The Clear `discard_batch` records: what [`ClearPending`] needs besides the stamp.
struct ClearList {
    max_rowid: i64,
    keep_pinned: bool,
    started: String,
}

/// Clear the history: every live clip into the window as one batch, or every live unpinned one
/// — `clips::clear`'s body.
///
/// **A Clear killed between its chunks is finished at the next launch**, not abandoned and not
/// announced: the user asked for the history to be cleared, and the finish makes it the Clear
/// they would have had — one batch, one stamp, so one ⌘Z still puts all of it back. Abandoning
/// it would bring back clips the user had cleared, perhaps before handing the screen to someone;
/// leaving it half-done is a history half there, which nothing on screen explains. A copy made
/// while the Clear ran was not in its list, and the finish does not take it either.
///
/// **A Clear that fails in a running app leaves no marker:** the error reaches the user, who
/// carries on — restores, copies — and a marker left behind would have the next launch finish
/// the Clear over all of it.
pub(super) fn clear_history(store: &Store, keep_pinned: bool, now: SystemTime) -> Result<Discarded> {
    let cleared = clear_in_chunks(store, keep_pinned, now, WINDOW_CHUNK, |_| Ok(()));
    if cleared.is_err() {
        abandon_pending_clear(store);
    }
    cleared
}

/// Remove the [`CLEAR_PENDING`] marker of a Clear that failed in a running app.
fn abandon_pending_clear(store: &Store) {
    if let Some(dir) = store.dir() {
        match std::fs::remove_file(dir.join(CLEAR_PENDING)) {
            Ok(()) => tracing::info!("a failed Clear's marker was removed"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::error!("could not remove a failed Clear's marker: {e}"),
        }
    }
}

/// [`clear_history`] with the chunk size and a call between chunks, for the test that kills it.
fn clear_in_chunks(
    store: &Store,
    keep_pinned: bool,
    now: SystemTime,
    chunk: usize,
    between: impl FnMut(usize) -> Result<()>,
) -> Result<Discarded> {
    let started = clips::iso8601(now);
    let (ids, max_rowid) = clear_list(store, keep_pinned, i64::MAX, "~")?;
    let list = ClearList { max_rowid, keep_pinned, started };
    discard_batch(store, &ids, now, chunk, between, DiscardPlan::clear(list))
}

/// The live clips a Clear takes — unpinned only if it keeps pins — at or below `max_rowid` and
/// first copied at or before `started` (`"~"` is after every timestamp), and the largest rowid
/// among them.
fn clear_list(
    store: &Store,
    keep_pinned: bool,
    max_rowid: i64,
    started: &str,
) -> Result<(Vec<String>, i64)> {
    let conn = store.conn();
    let mut stmt = conn.prepare(
        // "Keep pinned" keeps the clips on boards too (`store::boards`, boards design §3.4).
        concat!(
            "SELECT id, rowid FROM clips
          WHERE deleted_at IS NULL AND rowid <= ?1 AND ((pinned = 0 AND NOT ", super::boards::on_a_board!("clips"), ") OR NOT ?2)
            AND first_copied_at <= ?3"
        ),
    )?;
    let rows = stmt.query_map(params![max_rowid, keep_pinned, started], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
    })?;
    let mut ids = Vec::new();
    let mut max = 0;
    for row in rows {
        let (id, rowid) = row?;
        max = max.max(rowid);
        ids.push(id);
    }
    Ok((ids, max))
}

/// At launch, before capture starts: finish a Clear the [`CLEAR_PENDING`] marker says was cut
/// short ([`clear_history`]), under its own stamp — `Ok(None)` on every ordinary launch, and the
/// rest of the batch otherwise, which the panel then says once ([`take_clear_notice`]).
///
/// Only clips that were in the Clear's list: at or below its largest rowid, and first copied by
/// the time it began. A marker that does not read as one is removed and nothing is cleared: a
/// Clear is undoable, and guessing which clips to take is not.
pub fn finish_pending_clear(store: &Store) -> Result<Option<Discarded>> {
    let Some(path) = store.dir().map(|dir| dir.join(CLEAR_PENDING)) else {
        return Ok(None);
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(None);
    };
    let Some(record) = ClearPending::decode(&text) else {
        tracing::warn!("a Clear's marker could not be read; left the history as it is");
        let _ = std::fs::remove_file(&path);
        return Ok(None);
    };
    let (ids, _) = clear_list(store, record.keep_pinned, record.max_rowid, &record.started)?;
    let finished = discard_batch(
        store,
        &ids,
        SystemTime::now(),
        WINDOW_CHUNK,
        |_| Ok(()),
        DiscardPlan::finish(&record.stamp),
    )?;
    let _ = std::fs::remove_file(&path);
    tracing::info!(
        "finished a Clear that was cut short: {} more held, {} hidden clips erased",
        finished.held.len(),
        finished.erased.removed_ids.len()
    );
    if finished.removed() > 0 {
        *store.finished_clear() = Some(finished.removed() as u64);
    }
    Ok(Some(finished))
}

/// How many clips the launch cleared to finish a Clear that was cut short, once; `None` after
/// that, and on every ordinary launch.
pub fn take_clear_notice(store: &Store) -> Option<u64> {
    store.finished_clear().take()
}

/// A clip as the budgets judge it: one a ⌘Z might put back, or a live one it would stand among.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub id: String,
    /// Kept by every budget: pinned, or on a board (`store::boards`).
    pub pinned: bool,
    /// In the copy timestamps' shape (`clips::iso8601`), which is what the budgets order by.
    pub last_copied_at: String,
    /// Its cost (`store::cost`): exactly what putting it back adds to the byte budget's total,
    /// and what evicting it takes off — the number the eviction walk charges, so this rank and
    /// the eviction that follows cannot disagree about whether a clip fits.
    pub cost: u64,
}

/// The three budgets as `evict_at` enforces them, read from the same policy. `None` is
/// unlimited.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Limits {
    pub max_items: Option<u64>,
    pub max_bytes: Option<u64>,
    /// In the copy timestamps' shape: an unpinned clip last copied before it is evicted.
    pub age_cutoff: Option<String>,
}

impl Limits {
    pub fn of(policy: &EvictionPolicy, now: SystemTime) -> Self {
        Self {
            max_items: (policy.max_items > 0).then_some(policy.max_items),
            max_bytes: (policy.max_total_bytes > 0).then_some(policy.max_total_bytes),
            age_cutoff: (policy.purge_after_days > 0).then(|| {
                let window = Duration::from_secs(u64::from(policy.purge_after_days) * 86_400);
                clips::iso8601(now.checked_sub(window).unwrap_or(UNIX_EPOCH))
            }),
        }
    }

    fn unlimited(&self) -> bool {
        self.max_items.is_none() && self.max_bytes.is_none() && self.age_cutoff.is_none()
    }

    /// Not older than the age budget's cutoff, so the age phase would keep it.
    fn fresh(&self, c: &Candidate) -> bool {
        self.age_cutoff
            .as_deref()
            .is_none_or(|cutoff| c.last_copied_at.as_str() >= cutoff)
    }
}

/// Whether the whole of `batch` fits without ranking it: the history as it stands (`total`,
/// `live_unpinned`) with the batch put back is inside the byte and the count budget, so the
/// rank walk in [`fitting`] would reach neither and keeps every clip the age budget would —
/// the same answer, without reading every live clip. `total` and `live_unpinned` count clips
/// the age budget would take too, which `fitting` leaves out, so this errs only towards
/// ranking.
fn fits_whole(batch: &[Candidate], total: u64, live_unpinned: u64, limits: &Limits) -> bool {
    let bytes = batch.iter().fold(total, |sum, c| sum.saturating_add(c.cost));
    let unpinned = live_unpinned + batch.iter().filter(|c| !c.pinned).count() as u64;
    limits.max_bytes.is_none_or(|max| bytes <= max)
        && limits.max_items.is_none_or(|max| unpinned <= max)
}

/// Which clips of a batch would still be in the history after the next eviction pass if
/// they were put back now, among the `live` clips — the decision behind one ⌘Z.
///
/// **By rank, not by free room**, and the difference is the whole of why this exists. A
/// history in use sits at its limit, so measuring the room left (`limit − live`) refused
/// the clip a user most often wants back: they delete the newest clip by mistake, copy one
/// thing, press ⌘Z — and nothing came back. A clip is restorable when, put back, it ranks
/// among what eviction keeps: the newest `max_items` unpinned clips, the newest that fit
/// the byte budget beside the pinned ones, and nothing older than the age cutoff. That is
/// exactly the history the user would have had without the delete — so the undo is what it
/// says it is, and the clips that do not fit are the ones eviction would have erased anyway,
/// which the window keeps for a while longer instead.
///
/// Pinned clips always go back: they are outside the count and age budgets, and the byte
/// budget makes room for them by evicting unpinned clips, which is also what would have
/// happened without the delete. The order is the eviction walks' read backwards —
/// `last_copied_at`, then `id`, both descending, where `OVERFLOW_SQL`, `AGE_SQL` and
/// `BYTE_WALK_SQL` take the oldest first — so this and the eviction that follows can never
/// disagree about a tie. Bytes are the walk's own charges ([`Candidate::cost`]), and they add:
/// what this keeps is exactly what the byte walk would keep.
pub fn fitting(batch: &[Candidate], live: &[Candidate], limits: &Limits) -> Vec<String> {
    rank(batch, live, limits).fits
}

/// [`fitting`]'s walk, and what else it decides: the live clips the restore pushes past a limit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ranked {
    /// The batch's clips that go back.
    pub fits: Vec<String>,
    /// Live clips that rank below the cut once the batch is back — the eviction the history
    /// would have made had the delete never happened, by id. `undo` erases exactly these, and
    /// with costs that add they are exactly what the history is over by.
    pub displaced: Vec<String>,
}

/// See [`fitting`] and [`Ranked`].
pub fn rank(batch: &[Candidate], live: &[Candidate], limits: &Limits) -> Ranked {
    let mut fits: Vec<String> = batch.iter().filter(|c| c.pinned).map(|c| c.id.clone()).collect();
    let fresh = |c: &Candidate| limits.fresh(c);

    let mut standing: Vec<(&Candidate, bool)> = live
        .iter()
        .filter(|c| !c.pinned && fresh(c))
        .map(|c| (c, false))
        .chain(batch.iter().filter(|c| !c.pinned && fresh(c)).map(|c| (c, true)))
        .collect();
    standing.sort_by(|(a, _), (b, _)| {
        b.last_copied_at
            .cmp(&a.last_copied_at)
            .then_with(|| b.id.cmp(&a.id))
    });

    let mut bytes: u64 = live
        .iter()
        .chain(batch.iter())
        .filter(|c| c.pinned)
        .map(|c| c.cost)
        .sum();
    let mut cut = standing.len();
    for (rank, (clip, from_batch)) in standing.iter().enumerate() {
        if limits.max_items.is_some_and(|max| rank as u64 >= max) {
            cut = rank;
            break;
        }
        bytes = bytes.saturating_add(clip.cost);
        if limits.max_bytes.is_some_and(|max| bytes > max) {
            cut = rank;
            break;
        }
        if *from_batch {
            fits.push(clip.id.clone());
        }
    }
    let displaced = standing[cut..]
        .iter()
        .filter(|(_, from_batch)| !from_batch)
        .map(|(clip, _)| clip.id.clone())
        .collect();
    Ranked { fits, displaced }
}

/// The live clips [`fitting`] has to rank a batch among, read on the caller's connection.
///
/// Only what the limits can see: nothing at all when there are none; with an item budget,
/// only the newest `max_items` unpinned clips, because nothing ranked below them can be kept
/// whatever is put back; bytes and pinned clips only when there is a byte budget.
fn live_for(conn: &rusqlite::Connection, limits: &Limits) -> Result<Vec<Candidate>> {
    if limits.unlimited() {
        return Ok(Vec::new());
    }
    let take = limits.max_items.map_or(-1, |n| i64::try_from(n).unwrap_or(i64::MAX));
    let read = |sql: &str| -> Result<Vec<Candidate>> {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([take], |r| {
            Ok(Candidate {
                id: r.get(0)?,
                pinned: r.get::<_, i64>(1)? != 0,
                last_copied_at: r.get(2)?,
                cost: r.get::<_, i64>(3)?.max(0) as u64,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    };
    if limits.max_bytes.is_none() {
        return read(concat!(
            "SELECT id, 0, last_copied_at, 0 FROM clips
              WHERE pinned = 0 AND NOT ", super::boards::on_a_board!("clips"), " AND deleted_at IS NULL
              ORDER BY last_copied_at DESC, id DESC
              LIMIT ?1",
        ));
    }
    // The byte budget's charges (`store::cost`): each clip its cost, and what no eviction can
    // free — the pins — as one pinned candidate.
    let mut live = read(concat!(
        "SELECT c.id, 0, c.last_copied_at, c.cost
           FROM clips c
          WHERE c.pinned = 0 AND NOT ", super::boards::on_a_board!("c"), " AND c.deleted_at IS NULL
          ORDER BY c.last_copied_at DESC, c.id DESC
          LIMIT ?1",
    ))?;
    live.push(Candidate {
        id: String::new(),
        pinned: true,
        last_copied_at: String::new(),
        cost: clips::pinned_cost_on(conn)?,
    });
    Ok(live)
}

/// What one ⌘Z put back, and what of the window it could not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Restored {
    pub ids: Vec<String>,
    /// Held clips this press passed over because the history's limits would evict them at
    /// once ([`fitting`]): the rest of the batch it restored from, and every clip of a newer
    /// batch that had nothing that fits. Still held, so raising a limit brings them back.
    pub still_held: usize,
    /// When this press passed over a newer batch and restored an older one, that older
    /// batch's stamp — so the toast can say *which* delete came back. A days-old "Clear
    /// everything" returning when the user meant their last ⌥⌫ must not look like the
    /// latest delete. `None` when the newest batch is the one restored.
    pub earlier: Option<String>,
    /// [`Ranked::displaced`] for the batch put back: the live clips its return pushes past a
    /// limit, for `undo` to erase.
    pub displaced: Vec<String>,
}

/// Put back the newest batch that has anything the history has room for — one ⌘Z.
///
/// Newest first, as the stack says. **A batch with nothing that fits is passed over rather
/// than answered forever**: otherwise one stuck clear would wall off every older delete
/// behind a toast saying "nothing put back", and a clip deleted the day before — copied
/// recently, so it *would* fit — could never be reached.
pub fn restore_latest(
    store: &Store,
    policy: &EvictionPolicy,
    now: SystemTime,
) -> Result<Restored> {
    let _window = store.window_lock();
    restore_latest_in_window(store, policy, now, WINDOW_CHUNK, &mut |_| Ok(()))
}

/// [`restore_latest`] for a caller that holds [`Store::window_lock`].
///
/// The decision is one read; the putting back is in [`WINDOW_CHUNK`]s, each its own
/// transaction, so a ⌘Z of a Clear of a long history does not hold the connection for
/// seconds. A row is put back only if it still carries the batch's stamp.
fn restore_latest_in_window(
    store: &Store,
    policy: &EvictionPolicy,
    now: SystemTime,
    chunk: usize,
    between: &mut dyn FnMut(usize) -> Result<()>,
) -> Result<Restored> {
    let decided = {
        let mut guard = store.conn();
        let tx = guard.transaction()?;
        let decided = decide_restore(&tx, policy, now)?;
        tx.commit()?;
        decided
    };
    let Some(Decided { stamp, mut ids, left, passed_over, displaced }) = decided.chosen else {
        return Ok(Restored {
            still_held: decided.held,
            ..Restored::default()
        });
    };
    ids.sort();
    for (n, chunk) in ids.chunks(chunk.max(1)).enumerate() {
        if n > 0 {
            let_others_in();
            between(n)?;
        }
        let mut guard = store.conn();
        let tx = guard.transaction()?;
        {
            let mut put_back =
                tx.prepare("UPDATE clips SET deleted_at = NULL WHERE id = ?1 AND deleted_at = ?2")?;
            for id in chunk {
                put_back.execute(params![id, stamp])?;
            }
        }
        tx.commit()?;
    }
    Ok(Restored {
        ids,
        still_held: passed_over + left,
        earlier: (passed_over > 0).then_some(stamp),
        displaced,
    })
}

/// The batch one ⌘Z would put back, and what of it.
struct Decided {
    stamp: String,
    ids: Vec<String>,
    left: usize,
    passed_over: usize,
    displaced: Vec<String>,
}

struct Decision {
    chosen: Option<Decided>,
    /// Every held row, for the answer when nothing is chosen.
    held: usize,
}

fn decide_restore(
    tx: &rusqlite::Transaction<'_>,
    policy: &EvictionPolicy,
    now: SystemTime,
) -> Result<Decision> {
    // Every held clip, newest batch first. The window is the few rows the partial index
    // answers, so reading all of it is cheaper than asking batch by batch.
    let held: Vec<(String, Candidate)> = {
        let mut stmt = tx.prepare(
            // Kept — pinned, or on a board — goes back as a pin does (`store::boards`).
            concat!(
                "SELECT c.deleted_at, c.id, (c.pinned <> 0 OR ", super::boards::on_a_board!("c"), "), c.last_copied_at, c.cost
               FROM clips c
              WHERE c.deleted_at IS NOT NULL
              ORDER BY c.deleted_at DESC"
            ),
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                Candidate {
                    id: r.get(1)?,
                    pinned: r.get::<_, i64>(2)? != 0,
                    last_copied_at: r.get(3)?,
                    cost: r.get::<_, i64>(4)?.max(0) as u64,
                },
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    if held.is_empty() {
        return Ok(Decision { chosen: None, held: 0 });
    }

    let limits = Limits::of(policy, now);
    // Read only when a batch does not fit whole: under the byte budget, which is on by
    // default, the live clips `fitting` ranks against are the whole history.
    let mut live: Option<Vec<Candidate>> = None;
    let total = clips::census_on(tx)?.live_cost;
    let live_unpinned = clips::live_unpinned_on(tx)?;
    let mut passed_over = 0;
    let mut chosen: Option<Decided> = None;
    let mut i = 0;
    while i < held.len() {
        let stamp = held[i].0.clone();
        let batch: Vec<Candidate> = held[i..]
            .iter()
            .take_while(|(s, _)| *s == stamp)
            .map(|(_, c)| c.clone())
            .collect();
        i += batch.len();
        let ranked = if fits_whole(&batch, total, live_unpinned, &limits) {
            Ranked {
                fits: batch
                    .iter()
                    .filter(|c| c.pinned || limits.fresh(c))
                    .map(|c| c.id.clone())
                    .collect(),
                displaced: Vec::new(),
            }
        } else {
            if live.is_none() {
                live = Some(live_for(tx, &limits)?);
            }
            rank(&batch, live.as_deref().unwrap_or_default(), &limits)
        };
        if ranked.fits.is_empty() {
            passed_over += batch.len();
            continue;
        }
        let left = batch.len() - ranked.fits.len();
        chosen = Some(Decided {
            stamp,
            ids: ranked.fits,
            left,
            passed_over,
            displaced: ranked.displaced,
        });
        break;
    }
    Ok(Decision { chosen, held: held.len() })
}

/// The most clips a ⌘Z answers with — one page of the panel's list (`useClips.ts`'s `PAGE`).
///
/// A ⌘Z of a Clear of 100,000 clips answered with every one of them: 54.6 MB of JSON, built
/// from 100,000 reads, which the panel then merged into its list one by one (the verifier).
/// More than a page back and the answer is the count alone, and the panel reloads its first
/// page, which is what it would draw anyway.
pub const UNDO_PAGE: usize = 200;

/// What the `undo_delete` command answers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Undone {
    /// The clips put back, as the list draws them — all of them when they are at most
    /// [`UNDO_PAGE`], and none when they are more: the panel reloads then.
    pub restored: Vec<Clip>,
    /// How many clips were put back, of which `restored` is at most a page.
    pub restored_count: usize,
    /// Every clip put back, by id — all of them, whatever the page: what sync tells the other Macs
    /// were copied again (`sync::service::undone_changes`). A ⌘Z of a Clear of more than a page
    /// put back nothing there, because only the page was named.
    pub restored_ids: Vec<String>,
    /// See [`Restored::still_held`].
    pub still_held: usize,
    /// Live clips the history's limits evicted to make room for the restored ones — exactly
    /// [`Ranked::displaced`], the clips the user would have lost anyway had they never deleted
    /// anything. The panel drops their rows and the toast names how many.
    pub evicted: Vec<String>,
    /// See [`Restored::earlier`].
    pub earlier: Option<String>,
}

/// [`restore_latest`] against the budgets the settings name, then the eviction the restore
/// implies, then the clips as the list draws them — under one [`Store::window_lock`], so a ⌘Z
/// pressed during a Clear waits for it and puts all of it back.
///
/// Expired rows are purged first, so the window the user set is the window they get: without
/// it, a clip a few minutes past its last day could be brought back between two hourly purges.
///
/// **The eviction is the rank's, by id, and nothing else.** Putting back the newest clip of a
/// full history leaves it one over its limit, and leaving that to the next copy would have that
/// copy evict two clips at once, unannounced — so the live clips the rank pushed past a limit
/// ([`Ranked::displaced`]) are erased here, and the history is what it would have been without
/// the delete. Costs add (`store::cost`), so that is exact: the history ends at or under its
/// byte budget, having erased only clips the history without the delete would not have had.
/// While its costs were pages it was not: a hold and a restore themselves wrote pages, the
/// history measured over its budget after the ⌘Z, and the patches for that — a measured pass,
/// then holding restored clips again — erased clips the user never lost, or left a tenth of a
/// Clear in the window (the verifier, rounds 2 and 3).
pub fn undo(
    store: &Store,
    keep_days: u32,
    policy: &EvictionPolicy,
    now: SystemTime,
) -> Result<Undone> {
    undo_in_chunks(store, keep_days, policy, now, WINDOW_CHUNK, &mut |_| Ok(()))
}

/// [`undo`] with the restore's chunk size and a call between its chunks, so a test can make
/// something happen in a gap — a capture's eviction pass, which is what the gap must not let in.
fn undo_in_chunks(
    store: &Store,
    keep_days: u32,
    policy: &EvictionPolicy,
    now: SystemTime,
    chunk: usize,
    between: &mut dyn FnMut(usize) -> Result<()>,
) -> Result<Undone> {
    let _window = store.window_lock();
    // And no eviction pass while it runs. The restore releases the connection between chunks,
    // and until the displaced clips are erased at the end the history is over its budget by
    // what they cost: a pass landing in a gap would decide on a history that is neither the one
    // before the ⌘Z nor the one after. A capture's pass gives way and wakes the drain, which
    // waits for this.
    let _no_eviction = store.eviction_lock();
    purge_trash_in_window(store, keep_days, now)?;
    let back = restore_latest_in_window(store, policy, now, chunk, between)?;
    let evicted = if back.ids.is_empty() {
        Vec::new()
    } else {
        clips::delete_ids(store, &back.displaced)?.removed_ids
    };
    let restored = first_page(store, &back.ids)?;
    Ok(Undone {
        restored,
        restored_count: back.ids.len(),
        restored_ids: back.ids.clone(),
        still_held: back.still_held,
        evicted,
        earlier: back.earlier,
    })
}

/// `ids` as the list draws them, when they are at most [`UNDO_PAGE`]; none when they are more,
/// because the panel reloads its first page then and would throw them away.
fn first_page(store: &Store, ids: &[String]) -> Result<Vec<Clip>> {
    if ids.len() > UNDO_PAGE {
        return Ok(Vec::new());
    }
    let mut clips = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(clip) = clips::get(store, id)? {
            clips.push(clip);
        }
    }
    Ok(clips)
}

/// The clip in the window that a copy of `hash` would bring back ([`revive`]), as the byte
/// budget's room is judged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldCopy {
    /// Its flavours' bytes — the copy's size, as a refusal names it.
    pub bytes: u64,
    /// Its cost (`store::cost`): what bringing it back adds to the byte budget's total.
    pub cost: u64,
}

/// [`HeldCopy`] for the clip a copy of `hash` would bring back — `None` when there is none, or
/// when it has outlived its window and would be erased rather than brought back.
///
/// Its own cost and not the copy's plan, because a revived clip comes back with the flavours it
/// was stored with, not the ones the copy's plan keeps: the plan may shed an image to fit the
/// room the budget leaves now, and a clip brought back whole over that room would have its own
/// sparing eviction take every other unpinned clip and still not fit (`TKT-057`). The pipeline
/// refuses it instead.
pub fn held_copy(
    store: &Store,
    hash: &str,
    keep_days: u32,
    now: SystemTime,
) -> Result<Option<HeldCopy>> {
    let cutoff = expiry_cutoff(now, keep_days);
    let conn = store.conn();
    let found: Option<(i64, i64)> = conn
        .query_row(
            "SELECT (SELECT COALESCE(SUM(f.byte_size), 0) FROM clip_flavors f WHERE f.clip_id = c.id),
                    c.cost
               FROM clips c
              WHERE c.hash = ?1 AND c.deleted_at IS NOT NULL AND c.deleted_at >= ?2",
            params![hash, cutoff],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(found.map(|(bytes, cost)| HeldCopy {
        bytes: bytes.max(0) as u64,
        cost: cost.max(0) as u64,
    }))
}

/// A copy of bytes whose clip is in the window brings that clip back, rather than failing on
/// `hash`'s `UNIQUE` or inserting a second row for one content.
///
/// The same row, bumped exactly as a dedupe bumps a live one — so a clip the user deleted by
/// mistake and then copied again comes back with its name and its pin rather than as a stranger.
/// "Exactly" includes the app: this is a revival that names none (sync's, applying another Mac's
/// copy — the source is a per-Mac fact, not merged); a copy made here names its app through
/// [`revive_as_copied`], with the decision a dedupe takes (`capture::provenance`).
/// `Ok(None)` when no held clip has this hash, **or when the one that does has outlived its
/// window**: that clip is gone in every sense the user was promised, so it is erased here,
/// ahead of the hourly purge, and the copy is recorded as new content. Reviving it would hand
/// back a name and a pin the window had already promised to forget.
///
/// The caller runs this only for a copy that has passed every capture filter: a re-copy is new
/// content to the user, and must not slip past a pattern they added after deleting it.
///
/// **On no board** (the boards design §5.2, as ruled for re-check h): "a re-copy after a delete is
/// not on the board, as a re-copy is not pinned" — the board kept the membership while the clip was
/// held, for ⌘Z, which puts it back with the clip (`restore_latest`). A copy is not a ⌘Z: its
/// memberships go, here as on every other Mac, where sync applies the copy above the delete.
pub fn revive(
    store: &Store,
    hash: &str,
    at: &str,
    keep_days: u32,
    now: SystemTime,
) -> Result<Option<Clip>> {
    revive_as_copied(
        store,
        hash,
        at,
        keep_days,
        now,
        |_| None,
        None,
    )
}

/// [`revive`], for a copy made in an app on this Mac: `source` is told the app the held clip
/// names and answers what the copy makes it name — `None` keeps it — as a dedupe's bump is
/// (`clips::bump_copy`, `capture::provenance::recopied_source`), in the same `UPDATE`. Before, a
/// clip copied in Safari, deleted, and copied again in Notes came back saying Safari. When
/// `annotate` is present, the copy is a generated production with ancestry of its own. The same
/// same update replaces the held row's old ancestry with this production's and refreshes its
/// charged metadata cost. A revived result is the new production, even though it keeps the row id
/// and user-owned name/pin.
pub(crate) type RevivedAnnotation<'a> = Box<dyn FnOnce(&mut serde_json::Value) + 'a>;

pub(crate) fn revive_as_copied(
    store: &Store,
    hash: &str,
    at: &str,
    keep_days: u32,
    now: SystemTime,
    source: impl FnOnce(&ClipSource) -> Option<ClipSource>,
    annotate: Option<RevivedAnnotation<'_>>,
) -> Result<Option<Clip>> {
    let cutoff = expiry_cutoff(now, keep_days);
    let revived = {
        let conn = store.conn();
        let held: Option<(String, String, ClipSource, String)> = conn
            .query_row(
                "SELECT id, deleted_at, source_bundle_id, source_name, meta_json
                   FROM clips WHERE hash = ?1 AND deleted_at IS NOT NULL",
                [hash],
                |r| Ok((r.get(0)?, r.get(1)?, ClipSource { bundle_id: r.get(2)?, app_name: r.get(3)? }, r.get(4)?)),
            )
            .optional()?;
        match held {
            None => return Ok(None),
            Some((id, deleted_at, _, _)) if deleted_at < cutoff => Err(id),
            Some((id, _, stored, old_meta)) => {
                let copied = source(&stored);
                let mut next_meta = annotate
                    .map(|annotate| -> Result<String> {
                        let mut meta = serde_json::from_str::<serde_json::Value>(&old_meta)
                            .map_err(|_| StoreError::Sqlite(rusqlite::Error::InvalidQuery))?;
                        annotate(&mut meta);
                        Ok(meta.to_string())
                    })
                    .transpose()?;
                let (replace_source, copied_bundle, copied_name) = match copied {
                    Some(copied) => (true, copied.bundle_id, copied.app_name),
                    None => (false, None, None),
                };
                let refresh_cost = next_meta.is_some();
                conn.execute(
                    "UPDATE clips
                        SET deleted_at = NULL, copy_count = copy_count + 1, last_copied_at = ?2,
                            source_bundle_id = CASE WHEN ?3 THEN ?4 ELSE source_bundle_id END,
                            source_name = CASE WHEN ?3 THEN ?5 ELSE source_name END,
                            meta_json = COALESCE(?6, meta_json)
                      WHERE id = ?1 AND deleted_at IS NOT NULL",
                    params![id, at, replace_source, copied_bundle, copied_name, next_meta.take()],
                )?;
                if refresh_cost {
                    super::cost::refresh(&conn, &id)?;
                }
                conn.execute("DELETE FROM board_clips WHERE clip_hash = ?1", [hash])?;
                Ok(id)
            }
        }
    };
    match revived {
        Ok(id) => clips::get(store, &id),
        Err(expired) => {
            clips::erase_held_before(store, &[expired], &cutoff)?;
            Ok(None)
        }
    }
}

/// Erase every held clip whose window has run out: row, flavours, files and directory.
///
/// **Its own function, deliberately not a fourth phase of `evict`.** `EvictionReport` attributes
/// a removal to exactly three budgets — `by_age`, `by_count`, `by_bytes` — and `DIBS-M05` is
/// where that list is asserted closed. An expiry is not a budget: it runs over rows the user has
/// already deleted, on wall-clock time, and a budget runs over live rows to free space. So the
/// report this returns carries the ids and the unlink count and leaves all three at zero.
///
/// Through `erase_held_before`, the same rows-then-files body every other erasure uses, with
/// the expiry re-checked on the `DELETE` itself: a ⌘Z or a re-copy between choosing the ids and
/// erasing them must not have its clip erased.
pub fn purge_trash_at(store: &Store, keep_days: u32, now: SystemTime) -> Result<EvictionReport> {
    let _window = store.window_lock();
    purge_trash_in_window(store, keep_days, now)
}

/// [`purge_trash_at`] for a caller that holds [`Store::window_lock`].
fn purge_trash_in_window(store: &Store, keep_days: u32, now: SystemTime) -> Result<EvictionReport> {
    let cutoff = expiry_cutoff(now, keep_days);
    // Deleted boards and snippets end their window here too (`store::boards`, `store::snippets`).
    super::boards::purge_deleted(store, &cutoff)?;
    super::snippets::purge_deleted(store, &cutoff)?;
    let ids = {
        let conn = store.conn();
        let mut stmt = conn
            .prepare("SELECT id FROM clips WHERE deleted_at IS NOT NULL AND deleted_at < ?1")?;
        let rows = stmt.query_map([&cutoff], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let report = clips::erase_held_before(store, &ids, &cutoff)?;
    if !report.is_empty() {
        // The window's promise is that its clips are erased from disk at its end, and
        // under WAL that is only true once the log is emptied ([`Store::scrub`]).
        store.scrub()?;
        tracing::info!(
            "erased {} deleted clips past their {keep_days}-day window, {} blobs unlinked",
            report.removed_ids.len(),
            report.blobs_removed
        );
    }
    Ok(report)
}

/// [`purge_trash_at`] at the window the settings name, now. What the hourly task runs.
///
/// **Nothing at all while `settings.json` could not be read** (`Settings::unreadable`): the
/// window would be the 7-day default, and the first tick runs at launch — so a user who keeps
/// deleted clips for a month lost three weeks of them, for good, before the alert saying their
/// settings were unreadable had been read. What is held stays held until the settings are back.
pub fn purge_trash(store: &Store, settings: &Settings) -> Result<EvictionReport> {
    if settings.unreadable().is_some() {
        tracing::debug!("settings could not be read, so the delete window's purge waits");
        return Ok(EvictionReport::default());
    }
    let keep = keep_days(settings);
    let now = SystemTime::now();
    // The copies taken before a migration hold the history as it was, deleted clips included,
    // so they go when the window does: none outlives a clip deleted after it was taken by more
    // than that clip's own window (`migrations::back_up_before_migrating`).
    if let Some(db) = store.path() {
        migrations::forget_backups(db, now.checked_sub(Duration::from_secs(u64::from(keep) * 86_400)));
    }
    purge_trash_at(store, keep, now)
}

/// How much the window holds: what the Settings row and the footer's ⌘Z hint name.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Held {
    pub count: u64,
    /// What the held clips cost, as the byte budget costs a clip (`store::cost`) — about the
    /// disk a delete has not yet given back, which `total_bytes` deliberately leaves out.
    pub bytes: u64,
    /// Deleted boards the window holds — ⌘Z in `@boards` puts them back.
    pub boards: u64,
    /// Deleted snippets the window holds, bodies and all — ⌘Z in `;` puts them back.
    pub snippets: u64,
}

/// Only clips still inside their window — `cutoff` is [`expiry_cutoff`] — because one past
/// it is gone in every sense the user was told, whether or not the hourly purge has reached
/// it, and a count that included it would advertise a ⌘Z that cannot answer. `""` counts
/// every held row, for an erase reporting what it removed, and reads the census.
///
/// The bytes are the clips' costs, the byte budget's own measure, so what this row says erasing
/// frees is what the history's total would be charged for them — the same number from the same
/// model. Summing the flavours instead named a fourteenth of it for a window of text.
pub fn held(store: &Store, cutoff: &str) -> Result<Held> {
    let conn = store.conn();
    // The deleted boards and snippets the window holds, counted by the same stamp as its clips
    // (final hunt 040 #5): Storage said "Nothing deleted is being kept" over a deleted snippet's
    // body. Two counts over small tables: at most 64 live boards and 1,000 live snippets, and what
    // the window holds of them.
    let (boards, snippets): (i64, i64) = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM boards WHERE deleted_at IS NOT NULL AND deleted_at >= ?1),
                (SELECT COUNT(*) FROM snippets WHERE deleted_at IS NOT NULL AND deleted_at >= ?1)",
        [cutoff],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let boards = boards.max(0) as u64;
    let snippets = snippets.max(0) as u64;
    if cutoff.is_empty() {
        let census = clips::census_on(&conn)?;
        return Ok(Held {
            count: census.held,
            bytes: census.held_cost,
            boards,
            snippets,
        });
    }
    let (count, bytes): (i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(cost), 0) FROM clips
          WHERE deleted_at IS NOT NULL AND deleted_at >= ?1",
        [cutoff],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(Held {
        count: count.max(0) as u64,
        bytes: bytes.max(0) as u64,
        boards,
        snippets,
    })
}

/// What "Erase deleted items now" erased: the clips' report, and how many deleted boards and
/// snippets went with them.
#[derive(Debug, Default)]
pub struct Erased {
    pub clips: EvictionReport,
    pub boards: usize,
    pub snippets: usize,
}

/// Erase everything in the window now, rows and files — Settings' "Erase deleted items now".
pub fn erase_window(store: &Store) -> Result<EvictionReport> {
    Ok(erase_window_counted(store)?.clips)
}

/// [`erase_window`], saying what went.
///
/// **The deleted boards and snippets too** (final hunt 040 #5): they wait in the same window
/// (`boards::delete`, `snippets::delete`), a snippet with its body, and the verb's promise is that
/// nothing deleted is kept. As the window's end takes them (`purge_trash_in_window`), at a cutoff no
/// stamp reaches.
///
/// Only rows still held when the `DELETE` runs: a clip put back a moment earlier is live and is
/// not this verb's to take.
pub fn erase_window_counted(store: &Store) -> Result<Erased> {
    let _window = store.window_lock();
    // A cutoff no stamp reaches: "still held", whatever its age.
    let ids = {
        let conn = store.conn();
        let mut stmt = conn.prepare("SELECT id FROM clips WHERE deleted_at IS NOT NULL")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    // Write-ahead: once the rows are gone, these ids cannot be reconstructed. If the durable
    // marker cannot be written, nothing promised by this destructive control is deleted.
    remember_shell_scrub(store, &ids)?;
    let boards = super::boards::purge_deleted(store, "~")?;
    let snippets = super::snippets::purge_deleted(store, "~")?;
    let clips = clips::erase_held_before(store, &ids, "~")?;
    let shell = finish_shell_scrub(store, &clips.removed_ids);
    // After the boards and snippets as well: a deleted snippet's body is overwritten in the file
    // (`secure_delete`) and the log that still held it is emptied. This runs even when command
    // output could not be cleaned; the retry marker keeps that separate work honest.
    finish_shell_and_store_scrubs(store, shell)?;
    Ok(Erased { clips, boards, snippets })
}

/// Erase the clip with these bytes at once — live, or held in the delete window — as an erase is:
/// no window, no ⌘Z, its files gone and its rows overwritten (`secure_delete`). Sync's door for an
/// "Erase everything" made on another Mac, which must not leave its clips readable here. Returns
/// how many rows went.
///
/// **The caller empties the write-ahead log** ([`Store::scrub`]) once it has erased what it will:
/// an erase from another Mac arrives as one of these per clip, of a history with no size limit by
/// default, and a checkpoint per clip held the store for each (`sync::store_history`'s `finished`).
pub(crate) struct EraseNow {
    erased: usize,
    shell: Result<()>,
}

impl EraseNow {
    pub(crate) fn erased(&self) -> usize {
        self.erased
    }

    pub(crate) fn finish(self) -> Result<usize> {
        self.shell?;
        Ok(self.erased)
    }
}

pub(crate) fn erase_now_counted(store: &Store, hash: &str) -> Result<EraseNow> {
    let _window = store.window_lock();
    let ids = {
        let conn = store.conn();
        let mut stmt = conn.prepare("SELECT id FROM clips WHERE hash = ?1")?;
        let rows = stmt.query_map([hash], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    remember_shell_scrub(store, &ids)?;
    let report = if ids.is_empty() {
        EvictionReport::default()
    } else {
        clips::delete_ids(store, &ids)?
    };
    let erased = report.removed_ids.len();
    let shell = finish_shell_scrub(store, &report.removed_ids);
    Ok(EraseNow { erased, shell })
}

pub fn erase_now(store: &Store, hash: &str) -> Result<usize> {
    erase_now_counted(store, hash)?.finish()
}

/// A durable list of clip ids whose shell-derived output still needs hiding. It contains ids,
/// never clip bytes, and stays beside the two databases until the redaction succeeds.
const SHELL_SCRUB_PENDING: &str = "shell-scrub-pending";

fn shell_scrub_marker(store: &Store) -> Option<PathBuf> {
    store.dir().map(|dir| dir.join(SHELL_SCRUB_PENDING))
}

fn pending_shell_scrub_ids(store: &Store) -> Result<Vec<String>> {
    let Some(marker) = shell_scrub_marker(store) else { return Ok(Vec::new()) };
    let bytes = match std::fs::read(&marker) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(StoreError::DerivedEraseIncomplete(format!(
            "the remembered clip ids could not be read ({error})"
        ))),
    };
    let text = String::from_utf8(bytes).map_err(|_| {
        StoreError::DerivedEraseIncomplete("the remembered clip ids are damaged".into())
    })?;
    let mut ids = Vec::new();
    for id in text.lines() {
        let valid = !id.is_empty()
            && id.len() <= 64
            && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        if !valid {
            return Err(StoreError::DerivedEraseIncomplete(
                "the remembered clip ids are damaged".into(),
            ));
        }
        ids.push(id.to_owned());
    }
    ids.sort();
    ids.dedup();
    Ok(ids)
}

fn remember_shell_scrub(store: &Store, removed: &[String]) -> Result<()> {
    if removed.is_empty() {
        return Ok(());
    }
    let Some(marker) = shell_scrub_marker(store) else { return Ok(()) };
    let mut ids = pending_shell_scrub_ids(store)?;
    ids.extend_from_slice(removed);
    ids.sort();
    ids.dedup();
    let mut bytes = ids.join("\n").into_bytes();
    bytes.push(b'\n');
    crate::private_files::write(&marker, &bytes).map_err(|error| {
        StoreError::DerivedEraseIncomplete(format!(
            "the clip ids still owed command-output cleanup could not be remembered ({error})"
        ))
    })
}

/// Complete command-output cleanup left by an explicit erase. Safe at a retry and at launch:
/// success removes the durable id list; failure leaves it for the next attempt.
pub fn finish_pending_shell_scrub(store: &Store) -> Result<()> {
    let ids = pending_shell_scrub_ids(store)?;
    if ids.is_empty() {
        return Ok(());
    }
    forget_shell_output_of(store, &ids)?;
    remove_shell_scrub_marker(store)
}

/// The Clear sheet's explicit recovery for a shell history that cannot be opened. It erases every
/// saved command and output, then retires the clip-id retry list because no derived output remains.
pub fn reset_shell_history(store: &Store) -> Result<()> {
    let Some(dir) = store.dir() else { return Ok(()) };
    crate::shell::erase_with_history(dir)
        .map_err(|error| StoreError::DerivedEraseIncomplete(error.to_string()))?;
    remove_shell_scrub_marker(store)
}

fn remove_shell_scrub_marker(store: &Store) -> Result<()> {
    let Some(marker) = shell_scrub_marker(store) else { return Ok(()) };
    match std::fs::remove_file(&marker) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(StoreError::DerivedEraseIncomplete(format!(
            "command output was cleaned, but its retry marker could not be removed ({error})"
        ))),
    }
}

fn finish_shell_scrub(store: &Store, removed: &[String]) -> Result<()> {
    if shell_scrub_marker(store).is_some() {
        finish_pending_shell_scrub(store)
    } else {
        forget_shell_output_of(store, removed)
    }
}

fn finish_shell_and_store_scrubs(store: &Store, shell: Result<()>) -> Result<()> {
    let scrub = store.scrub();
    match (shell, scrub) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(shell), Ok(())) => Err(shell),
        (Ok(()), Err(store)) => Err(store),
        (Err(shell), Err(store)) => Err(StoreError::DerivedEraseIncomplete(format!(
            "{shell}; {} also could not be scrubbed ({store})",
            super::HISTORY_FILE
        ))),
    }
}

/// Remove what commands printed from clips an explicit erase actually removed.
///
/// A shell run is a second durable copy of its input: deleting the clip row and its flavor while
/// leaving `commands.db` untouched makes an erase look complete while the same bytes remain
/// pasteable from the shell card. Eviction does not call this helper because it is retention, not
/// an erase the user requested. Once the primary rows are gone, a shell failure is partial progress,
/// not success: the error names the residue so the destructive control cannot silently lie.
fn forget_shell_output_of(store: &Store, ids: &[String]) -> Result<()> {
    let Some(dir) = store.dir() else {
        return Ok(());
    };
    crate::shell::forget_output_given_many(dir, ids)
        .map(|_| ())
        .map_err(|error| {
            StoreError::DerivedEraseIncomplete(format!(
                "{error}. Open Clear in Dibs and choose “Reset shell history…” to permanently remove every saved command and output without removing your clips"
            ))
        })
}

/// Erase the whole history, held clips included, pins included — nothing is kept and nothing is
/// put in the window — and Ask's kept conversations with it. The Clear sheet's "Erase everything
/// now"; the quit path's `clipboard.clearHistoryOnQuit` is [`forget_history_on_quit`], which
/// differs in what it does to the boards and the snippets (`store::boards`'s two constants) and
/// keeps the conversations.
///
/// A door that does not route through [`clips::clear`], which holds what it removes and would
/// leave a full history on disk for a week behind a label promising the opposite.
///
/// **Ask's conversations** (`conversations::forget_with_history`, the owner's decision of
/// 2026-11-05): every one and every message, saved prompts kept. Its caller first makes sure no
/// turn still streaming writes its thread back (`ipc::commands::erase_history`).
///
/// Ends with [`Store::scrub`], so "erased" is true of the files and not only of the rows:
/// `secure_delete` overwrites what the deletes freed and the checkpoint empties the log that
/// still held the old pages.
pub fn forget_everything(store: &Store) -> Result<EvictionReport> {
    forget_all(store, super::boards::forget_with_history, super::conversations::forget_with_history)
}

/// What "Clear history when Dibs quits" erases: [`forget_everything`]'s history, every board
/// emptied — and the boards' names and the snippets kept (`boards::CLEAR_ON_QUIT_KEEPS_BOARDS_AND_SNIPPETS`):
/// owner ruling 3 is Erase everything's alone. **Ask's conversations are kept**, as the setting's
/// tooltip says (`boards::CLEAR_ON_QUIT_TOOLTIP`): the owner's decision of 2026-11-05 to erase them
/// is the Clear sheet's button's alone.
pub fn forget_history_on_quit(store: &Store) -> Result<EvictionReport> {
    forget_all(store, super::boards::forget_with_history_on_quit, keep_conversations)
}

/// [`forget_history_on_quit`]'s conversations' half: nothing.
fn keep_conversations(_: &Store) -> Result<()> {
    Ok(())
}

fn forget_all(
    store: &Store,
    boards_half: fn(&Store) -> Result<()>,
    conversations_half: fn(&Store) -> Result<()>,
) -> Result<EvictionReport> {
    // Decision 9's order is secrecy → history/blob locks. Holding the secrecy transition through
    // the row erase, scrub and unnamed-blob walk makes a generated insert linearize wholly before
    // this erase (and be removed) or wholly after it (and find its named sources missing).
    let _secrecy = crate::self_write::erasing_history(store);
    let _window = store.window_lock();
    let ids = {
        let conn = store.conn();
        let mut stmt = conn.prepare("SELECT id FROM clips")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let report = clips::delete_ids(store, &ids)?;
    // Every board emptied; board names and snippets kept or not by each door's constant
    // (`store::boards`).
    boards_half(store)?;
    // Ask's kept conversations, or not, by door — before the scrub, so it overwrites them too.
    conversations_half(store)?;
    store.scrub()?;
    forget_what_outlives_the_rows(store);
    Ok(report)
}

/// The files that still hold a history once its rows are gone — the last step of an erase of
/// everything, here and in the launch that finishes one ([`finish_pending_forget`]). Each is
/// logged and none is fatal: the rows are erased whatever these do.
///
/// - The copies taken before a migration, or the bytes are not gone.
/// - The files the launch sweep is holding for a week (`clips::ORPHANS_DIR`), for the same
///   reason: each is a clip's bytes whose row an erase took and whose file it did not — an erase
///   on quit that a logout cut short is the usual one.
/// - Recall's sidecar, `semantic.db` (`recall::erase_sidecar`): its vectors are of the clips the
///   rows held.
/// - The vault index, `vault-index.db` in the caches folder (`vault::forget_index_with_history`):
///   a copy of the user's notes Dibs made, which "everything" includes. Indexed again from the
///   vault at the next launch.
/// - The commands run from the field, `commands.db` (`shell::erase_with_history`): the running
///   ones stopped first, so none can write itself back.
/// - The folders gone to from the field, `places.db` (`files::places_db::erase_with_history`).
/// - Every blob file no row names (`clips::forget_unnamed_blobs`), and then every quarantined
///   history (`recovery::forget_quarantined`). A history moved aside outlived both erases: neither
///   ever looked beside the store, and the sweep that would reclaim its files stands down for as
///   long as one is there. So "Clear history when Dibs quits" that met damage — the erase failed,
///   the next launch moved the whole history aside and "finished" on the empty one — kept every
///   clip. The files first: a quarantine is the only record that names them, and an erase stopped
///   between the two leaves that record rather than files nothing names. Not the quarantines at
///   all if the files could not be read for.
fn forget_what_outlives_the_rows(store: &Store) {
    if let Some(db) = store.path() {
        migrations::forget_backups(db, None);
    }
    let Some(dir) = store.dir() else {
        return;
    };
    // Recall's vectors are a map of what was copied (`recall::erase_sidecar`): in place if this
    // process has the sidecar open, its files if it has not.
    crate::recall::erase_sidecar(dir);
    crate::vault::forget_index_with_history();
    // The commands run from the field: what runs is stopped, and `commands.db` (and any damaged
    // copy of it) goes — in place when the shell is up, as files when it is not.
    if let Err(e) = crate::shell::erase_with_history(dir) {
        tracing::error!("the shell's history was not erased with the clips: {e}");
    }
    // The folders gone to from the field, `places.db` (`files::places_db`): a map of where the
    // user has been, which "everything" includes.
    crate::files::places_db::erase_with_history(dir);
    clips::forget_orphans(dir);
    match clips::forget_unnamed_blobs(store, dir) {
        Ok(removed) => {
            if removed > 0 {
                tracing::info!("removed {removed} blob files no clip in the history names");
            }
            if let Some(db) = store.path() {
                super::recovery::forget_quarantined(db);
            }
        }
        Err(e) => tracing::error!(
            "could not read which blob files the history names, so the files it does not name, \
             and any history moved aside, were left: {e}"
        ),
    }
}

/// What a quit the **user** asked for did to the history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuitErase {
    /// `clipboard.clearHistoryOnQuit` is off: nothing was touched, and capture was not paused.
    Off,
    /// Everything was erased, the window included.
    Erased(EvictionReport),
    /// A capture was still running when the settle gave up, so nothing was erased: erasing
    /// then would leave that capture's clip behind, written after the erase. The quit must be
    /// refused, with this as the reason.
    CaptureStillRunning,
}

/// What a quit the **user** asked for does to the history: `clipboard.clearHistoryOnQuit`
/// ("Clear history when Dibs quits — pinned items are removed too") forgets everything,
/// the window included.
///
/// `settle` stops capture and says whether the erase may go ahead. It runs only when the
/// setting is on. The Quit button's says no when capture has not stopped within two seconds —
/// a capture still running would write its clip after the erase, the one thing to outlive
/// "clear on quit" — and then nothing is erased and the quit is refused, saying so; pressing
/// Quit again retries. The exit arm's (`lib.rs::on_exit`) always says yes, because an exit
/// cannot be refused and keeping the whole history for one copy mid-write would break the
/// setting's promise worse.
///
/// Called from the user's quit doors, and from the exit arm only when the exit is not a
/// handover. Dibs also quits itself to hand over to another build, and the updater restarts
/// it through that handover; a history wiped by either would be a user's whole clipboard lost
/// to an event they never chose. `tests/architecture.rs` holds the list of callers, and the
/// exit arm's guard before its call.
///
/// **An erase cut short is finished at the next launch.** At logout the exit arm runs inside
/// `applicationWillTerminate:`, and macOS may end the process part-way through an erase that
/// takes seconds on a long history; the transaction rolls back and the next launch would show
/// everything, with nothing to say why. So a marker ([`FORGET_PENDING`]) is written beside
/// the database before the erase begins, holding the quit's time and the newest clip's rowid,
/// and removed once it has finished, and a launch that finds it finishes the erase before
/// capture starts and says so once ([`finish_pending_forget`]).
///
/// **A quit that did not happen leaves no marker.** An erase that fails returns its error with
/// the marker still there — right for the exit arm, whose process is ending either way — and
/// the user's quit door, which is refused and keeps running, removes it
/// ([`abandon_pending_forget`]): left, it would have the next launch erase a history the user
/// went on using, perhaps with the setting switched off. The rowid is the second line of that:
/// the finish erases only clips that were in the history when the quit began.
///
/// **Safe to call twice**, and meant to be: the in-app quit runs it before exiting, and the
/// exit arm, which also covers logout, shutdown, Activity Monitor and `osascript quit`, runs it
/// again. A second call finds nothing to erase and succeeds, scrub included.
pub fn forget_on_quit(
    store: &Store,
    settings: &Settings,
    settle: impl FnOnce() -> bool,
) -> Result<QuitErase> {
    forget_on_quit_with(store, settings, settle, forget_history_on_quit)
}

/// The marker [`forget_on_quit`] leaves beside the database while its erase is under way.
pub const FORGET_PENDING: &str = "forget-pending";

/// The second line of a [`FORGET_PENDING`] marker: `rowid <n>`, the newest clip at the quit.
const ROWID_PREFIX: &str = "rowid ";

/// [`forget_on_quit`] with the erase passed in, so a test can cut it short where macOS would.
fn forget_on_quit_with(
    store: &Store,
    settings: &Settings,
    settle: impl FnOnce() -> bool,
    erase: impl FnOnce(&Store) -> Result<EvictionReport>,
) -> Result<QuitErase> {
    if !settings.get_bool("clipboard.clearHistoryOnQuit").unwrap_or(false) {
        return Ok(QuitErase::Off);
    }
    if !settle() {
        return Ok(QuitErase::CaptureStillRunning);
    }
    let marker = store.dir().map(|dir| dir.join(FORGET_PENDING));
    if let Some(marker) = &marker {
        // Not fatal: without the marker the erase still runs; it is the cut-short case that
        // loses its second chance, and the log says so. The quit's time, in the copy
        // timestamps' shape, and then the newest clip's rowid — what the finish erases up to
        // ([`ForgetUpTo::Rowid`] says why the time alone was not enough).
        let newest = store
            .conn()
            .query_row("SELECT COALESCE(MAX(rowid), 0) FROM clips", [], |r| r.get::<_, i64>(0));
        let quit_at = match newest {
            Ok(newest) => format!("{}\n{ROWID_PREFIX}{newest}\n", clips::now_iso8601()),
            Err(e) => {
                tracing::warn!("could not read the newest clip for the erase on quit's marker: {e}");
                format!("{}\n", clips::now_iso8601())
            }
        };
        if let Err(e) = crate::private_files::write(marker, quit_at.as_bytes()) {
            tracing::warn!("could not mark the erase on quit as under way: {e}");
        }
    }
    let report = erase(store)?;
    if let Some(marker) = &marker {
        let _ = std::fs::remove_file(marker);
    }
    Ok(QuitErase::Erased(report))
}

/// The user's quit was refused after [`forget_on_quit`] had begun — its erase failed, or capture
/// would not settle — so Dibs keeps running, and the marker that would have the next launch
/// finish the erase must go. `quit_by_user` calls this on every `Err`.
pub fn abandon_pending_forget(store: &Store) {
    if let Some(dir) = store.dir() {
        match std::fs::remove_file(dir.join(FORGET_PENDING)) {
            Ok(()) => tracing::info!("a refused quit's erase marker was removed"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::error!("could not remove a refused quit's erase marker: {e}"),
        }
    }
}

/// At launch, before capture starts: finish an erase on quit that was cut short — the marker
/// [`forget_on_quit`] leaves is still there — and remember how many clips it erased, for the
/// panel to say once ([`take_forget_notice`]). `Ok(None)` on every ordinary launch.
///
/// Only clips that were in the history when the quit began: the erase was asked for of the
/// history as it was then, and anything copied since — a marker some failure left behind, a
/// launch after it — is not its to take. The marker records that as the newest rowid at the
/// quit ([`ForgetUpTo::Rowid`]); one written before it did is dated by the quit's time, or by
/// its file's. The setting is not read again: the marker is the record that the user's quit
/// asked for the erase.
///
/// **One try.** The marker goes whether the finish succeeds or fails, and a failure is the
/// caller's to tell the user (`startup::finish_interrupted_erasures`). Left for a later launch to
/// retry, it outlived a session that went on capturing — and rowids are reused (the table has no
/// `AUTOINCREMENT`): an erase that committed and then failed its scrub had freed the top rowids,
/// so the next copies took numbers at or under the marker's and the retry erased them with the
/// history they were copied after. A clip from before the quit that is copied again after it
/// keeps its row, and is erased with the rest: it was in the history the user asked to forget.
///
/// **And the files the erase would have taken after its rows** ([`forget_what_outlives_the_rows`]):
/// the copies before a migration, the held orphans, the blob files no row names, and every
/// history moved aside. Those are all from before this launch, which the marker's quit asked to
/// forget — with one exception it accepts: a session run in the settings safe mode, which holds
/// the marker back, and in which the user resumed capture, can leave a quarantine made after it
/// that holds copies from after the quit too.
pub fn finish_pending_forget(store: &Store) -> Result<Option<EvictionReport>> {
    let Some(marker) = store.dir().map(|dir| dir.join(FORGET_PENDING)) else {
        return Ok(None);
    };
    if !marker.exists() {
        return Ok(None);
    }
    let Some(up_to) = forget_stamp(&marker) else {
        tracing::warn!("an erase on quit's marker had no date; left the history as it is");
        let _ = std::fs::remove_file(&marker);
        return Ok(None);
    };
    let erased = forget_up_to(store, &up_to);
    if let Err(e) = std::fs::remove_file(&marker) {
        tracing::error!("could not remove the erase on quit's marker after one try: {e}");
    }
    let report = erased?;
    // And what the quit's `forget_history_on_quit` would have removed after its rows had it finished —
    // above all a history this launch moved aside: an erase on quit that met damage failed with
    // the damage marked, so this launch's `open_or_recover` quarantined the very history the user
    // asked to forget, and the rows above were the empty replacement's. Before capture starts, as
    // this whole function runs, so no file of a copy made since is in flight.
    forget_what_outlives_the_rows(store);
    *store.finished_forget() = Some(report.removed_ids.len() as u64);
    tracing::info!(
        "finished an erase on quit that was cut short: {} clips, {} blobs",
        report.removed_ids.len(),
        report.blobs_removed
    );
    Ok(Some(report))
}

/// Where the history a [`FORGET_PENDING`] marker asked to forget ends.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ForgetUpTo {
    /// Every clip whose rowid is at most this: the newest clip when the quit began.
    ///
    /// A rowid, not the quit's time, because `first_copied_at` is the wall clock's. A clip
    /// copied while the clock ran fast — and was then stepped back before the quit — carries a
    /// stamp after the quit's, and the finish that compared stamps left it in a history
    /// "Clear history when Dibs quits" had promised to empty. SQLite gives a new row a rowid
    /// past every one in the table, so rowids order the clips by when they were captured,
    /// whatever the clock said, and a finish that runs before capture starts sees no row past
    /// the marker's that was there at the quit.
    Rowid(i64),
    /// A marker that predates the rowid: every clip first copied at or before the quit's time.
    CopiedBy(String),
}

/// Where the history a [`FORGET_PENDING`] marker records ends: its rowid line, else its
/// stamp, else the file's own modification time — it was written at the quit.
fn forget_stamp(marker: &std::path::Path) -> Option<ForgetUpTo> {
    let written = std::fs::read_to_string(marker).unwrap_or_default();
    let mut lines = written.lines().map(str::trim);
    let stamp = lines.next().map(str::to_owned);
    if let Some(rowid) = lines.find_map(|line| line.strip_prefix(ROWID_PREFIX)?.parse::<i64>().ok()) {
        return Some(ForgetUpTo::Rowid(rowid));
    }
    let shape = clips::iso8601(UNIX_EPOCH).len();
    stamp
        .filter(|t| t.len() == shape && t.ends_with('Z') && t.as_bytes()[4] == b'-')
        .or_else(|| std::fs::metadata(marker).and_then(|m| m.modified()).ok().map(clips::iso8601))
        .map(ForgetUpTo::CopiedBy)
}

/// [`forget_history_on_quit`]'s interrupted-launch finish for the clips the marker's quit asked
/// to forget, held ones included. It keeps the same secrecy → history order as the live erase,
/// even though startup calls it before capture, so no second whole-history path can drift loose.
fn forget_up_to(store: &Store, up_to: &ForgetUpTo) -> Result<EvictionReport> {
    let _secrecy = crate::self_write::erasing_history(store);
    let _window = store.window_lock();
    let ids = {
        let conn = store.conn();
        let (sql, bound) = match up_to {
            ForgetUpTo::Rowid(newest) => {
                ("SELECT id FROM clips WHERE rowid <= ?1", rusqlite::types::Value::Integer(*newest))
            }
            ForgetUpTo::CopiedBy(quit_at) => (
                "SELECT id FROM clips WHERE first_copied_at <= ?1",
                rusqlite::types::Value::Text(quit_at.clone()),
            ),
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([bound], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let report = clips::delete_ids(store, &ids)?;
    // What the quit's `forget_history_on_quit` erases beside the rows: the boards and snippets kept
    // for ⌘Z (`boards::forget_with_history_up_to_the_quit`). Before the scrub, so it overwrites them.
    super::boards::forget_with_history_up_to_the_quit(store)?;
    store.scrub()?;
    Ok(report)
}

/// How many clips the launch erased to finish a quit's erase, once; `None` after that, and on
/// every ordinary launch.
pub fn take_forget_notice(store: &Store) -> Option<u64> {
    store.finished_forget().take()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ClipKind, ClipSource};
    use crate::store::clips::{
        blob_dir_for, blob_root, count, evict_at, find_by_hash, insert, set_alias, set_secret,
        sweep_orphaned_blobs, total_bytes, EvictionPolicy, FlavorBytes, NewClip, NewFlavor,
    };
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};

    const DAY: Duration = Duration::from_secs(86_400);

    fn store() -> Store {
        Store::open_in_memory().unwrap()
    }

    /// A fixed instant, so a window of days is testable in milliseconds — the pattern `evict_at`
    /// already uses.
    fn now() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_790_000_000)
    }

    fn text(hash: &str, body: &str) -> NewClip {
        NewClip {
            id: clips::new_id(),
            kind: ClipKind::Text,
            hash: hash.into(),
            preview_text: body.into(),
            source: ClipSource {
                bundle_id: None,
                app_name: None,
            },
            meta: serde_json::json!({}),
            flavors: vec![NewFlavor {
                uti: "public.utf8-plain-text".into(),
                bytes: FlavorBytes::Inline(body.as_bytes().to_vec()),
            }],
            copied_at: "2026-09-14T10:00:00Z".into(),
        }
    }

    /// Criterion 1's fixture: one inline flavour and one on disk.
    fn two_flavours(s: &Store, root: &Path, hash: &str, at: &str) -> (String, PathBuf) {
        let id = clips::new_id();
        let path = blob_dir_for(root, &id).join("0.bin");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, vec![7u8; 4096]).unwrap();
        insert(
            s,
            &NewClip {
                id: id.clone(),
                kind: ClipKind::Image,
                hash: hash.into(),
                preview_text: "PNG image 64×64".into(),
                source: ClipSource {
                bundle_id: None,
                app_name: None,
            },
                meta: serde_json::json!({}),
                flavors: vec![
                    NewFlavor {
                        uti: "public.utf8-plain-text".into(),
                        bytes: FlavorBytes::Inline(b"caption".to_vec()),
                    },
                    NewFlavor {
                        uti: "public.png".into(),
                        bytes: FlavorBytes::OnDisk {
                            path: path.clone(),
                            byte_size: 4096,
                        },
                    },
                ],
                copied_at: at.into(),
            },
        )
        .unwrap();
        (id, path)
    }

    fn rows_for(s: &Store, id: &str) -> (i64, i64) {
        let conn = s.conn();
        let clips: i64 = conn
            .query_row("SELECT COUNT(*) FROM clips WHERE id = ?1", [id], |r| r.get(0))
            .unwrap();
        let flavors: i64 = conn
            .query_row("SELECT COUNT(*) FROM clip_flavors WHERE clip_id = ?1", [id], |r| r.get(0))
            .unwrap();
        (clips, flavors)
    }

    fn deleted_at(s: &Store, id: &str) -> Option<String> {
        s.conn()
            .query_row("SELECT deleted_at FROM clips WHERE id = ?1", [id], |r| r.get(0))
            .unwrap()
    }

    /// Hold `id` as if it had been deleted `ago` before [`now`].
    fn deleted_ago(s: &Store, id: &str, ago: Duration) {
        let d = discard(s, &[id.to_string()], now() - ago).unwrap();
        assert_eq!(d.held, vec![id.to_string()], "the fixture clip was not held");
    }

    /// What one stored clip costs the byte budget (`store::cost`), read off its row.
    fn cost_of(s: &Store, id: &str) -> u64 {
        let cost: i64 = s
            .conn()
            .query_row("SELECT cost FROM clips WHERE id = ?1", [id], |r| r.get(0))
            .unwrap();
        cost as u64
    }

    /// One ⌘Z with no limits in the way: the ids it put back.
    fn back(s: &Store) -> Vec<String> {
        restore_latest(s, &EvictionPolicy::UNLIMITED, now()).unwrap().ids
    }

    /// Every live clip's id, at any depth — `listed` stops at a page of the list.
    fn live_ids(s: &Store) -> Vec<String> {
        let conn = s.conn();
        let mut stmt = conn.prepare("SELECT id FROM clips WHERE deleted_at IS NULL ORDER BY id").unwrap();
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
        rows.map(|r| r.unwrap()).collect()
    }

    fn listed(s: &Store) -> Vec<String> {
        crate::store::search::search(
            s,
            crate::store::search::SearchMode::Exact,
            "",
            crate::store::search::SortBy::FirstCopiedAt,
            1000,
        )
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect()
    }

    // ── criterion 1: the delete holds ──────────────────────────────────────────

    #[test]
    fn a_deleted_clip_leaves_the_list_and_keeps_its_row_and_its_files() {
        // DIBS-M55 criterion 1, and the exact negation of DIBS-098 criterion 3 inside the
        // window. The cheap version of this feature — stop unlinking — is Maccy's 10 GB bug;
        // this one keeps the bytes *and* says when they go (criterion 2).
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (id, path) = two_flavours(&s, dir.path(), "h1", "2026-09-14T10:00:00Z");

        let report = clips::delete(&s, &id).unwrap();

        assert!(!listed(&s).contains(&id), "a deleted clip is still in the list");
        assert!(clips::get(&s, &id).unwrap().is_none(), "get still answers for it");
        assert_eq!(rows_for(&s, &id), (1, 2), "the row and both flavours stay");
        assert!(deleted_at(&s, &id).is_some(), "deleted_at was not written");
        assert!(path.exists(), "the on-disk flavour was unlinked inside the window");
        assert!(path.parent().unwrap().exists(), "the per-clip directory went");
        assert_eq!(report.erased.blobs_removed, 0);
        assert_eq!(report.held, vec![id]);
    }

    // ── criterion 2: past the window, nothing survives ─────────────────────────

    #[test]
    fn past_the_window_the_purge_leaves_no_row_no_flavour_no_file_and_no_directory() {
        // DIBS-M55's primary proof. Four zeroes, because a rival that sets a column to null
        // passes a test that only counts visible rows (DL-07). The sweep afterwards is the
        // oracle DIBS-068 criterion 3 uses: it finding anything would mean the purge leaked.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (id, path) = two_flavours(&s, dir.path(), "h1", "2026-09-14T10:00:00Z");
        let clip_dir = path.parent().unwrap().to_path_buf();
        deleted_ago(&s, &id, 8 * DAY);

        let report = purge_trash_at(&s, 7, now()).unwrap();

        assert_eq!(rows_for(&s, &id), (0, 0));
        let files_left = std::fs::read_dir(&clip_dir).map(|d| d.count()).unwrap_or(0);
        assert_eq!(files_left, 0);
        assert!(!clip_dir.exists(), "the per-clip directory survived its clip");
        assert_eq!(sweep_orphaned_blobs(&s, dir.path()).unwrap(), 0);
        assert_eq!(report.removed_ids, vec![id]);
        assert_eq!(report.blobs_removed, 1, "the purge is the call that unlinks");
        // Not a budget: DIBS-M55 criterion 10's other half.
        assert_eq!((report.by_age, report.by_count, report.by_bytes), (0, 0, 0));
    }

    #[test]
    fn a_purge_whose_file_is_already_gone_still_erases_the_row() {
        // DIBS-098 criterion 4, on the side of the window it moved to: "already gone is
        // success". The window makes "removed by something else" more likely, not less —
        // the file sits unreferenced by any list for days.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (id, path) = two_flavours(&s, dir.path(), "h1", "2026-09-14T10:00:00Z");
        deleted_ago(&s, &id, 8 * DAY);
        std::fs::remove_file(&path).unwrap();

        let report = purge_trash_at(&s, 7, now()).unwrap();

        assert_eq!(report.blobs_removed, 0);
        assert_eq!(rows_for(&s, &id), (0, 0));
    }

    // ── criterion 3: inside the window, the same clip comes back ───────────────

    #[test]
    fn inside_the_window_the_purge_keeps_the_clip_and_restore_brings_back_the_same_one() {
        // Same id, same hash, same name: a restore that re-inserted would break the dedupe on
        // `hash` and lose a pin slot, and would pass a test that only checked visibility.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (id, path) = two_flavours(&s, dir.path(), "h1", "2026-09-14T10:00:00Z");
        set_alias(&s, &id, Some("k")).unwrap();
        let before = clips::get(&s, &id).unwrap().unwrap();
        deleted_ago(&s, &id, 6 * DAY);

        purge_trash_at(&s, 7, now()).unwrap();

        assert_eq!(rows_for(&s, &id).0, 1, "the purge took a clip inside its window");
        assert!(path.exists());
        assert_eq!(back(&s), vec![id.clone()], "one ⌘Z did not bring it back");
        let after = clips::get(&s, &id).unwrap().expect("restored clip is readable");
        assert!(listed(&s).contains(&id));
        assert_eq!(after.id, before.id);
        assert_eq!(after.hash, before.hash);
        assert_eq!(after.pin_alias, before.pin_alias);
        assert_eq!(after.pinned, before.pinned);
        assert!(deleted_at(&s, &id).is_none());
    }

    // ── undo order ─────────────────────────────────────────────────────────────

    #[test]
    fn undo_puts_back_the_last_batch_first_and_a_clear_comes_back_as_one_batch() {
        // Last deleted, first restored; one clear is one ⌘Z. Three batches inside the same
        // second, which is the case a second-resolution stamp would have merged.
        let s = store();
        let a = insert(&s, &text("ha", "a")).unwrap().id;
        let b = insert(&s, &text("hb", "b")).unwrap().id;
        let c = insert(&s, &text("hc", "c")).unwrap().id;
        let d = insert(&s, &text("hd", "d")).unwrap().id;

        discard(&s, std::slice::from_ref(&a), now()).unwrap();
        discard(&s, &[b.clone(), c.clone()], now()).unwrap();
        discard(&s, std::slice::from_ref(&d), now()).unwrap();

        assert_eq!(back(&s), vec![d.clone()]);
        let mut second = back(&s);
        second.sort();
        let mut bc = vec![b, c];
        bc.sort();
        assert_eq!(second, bc, "a two-clip batch came back split or mixed");
        assert_eq!(back(&s), vec![a]);
        assert!(back(&s).is_empty(), "an empty window restored something");
    }

    #[test]
    fn a_batch_stamp_never_reuses_one_already_in_the_window() {
        // The decision behind batch identity, without a database: two deletes stamped in the
        // same millisecond must still be two batches.
        let mut taken: HashSet<String> = HashSet::new();
        taken.insert(stamp(now()));
        taken.insert(stamp(now() + Duration::from_millis(1)));

        let got = unused_stamp(now(), |s| Ok(taken.contains(s))).unwrap();

        assert_eq!(got, stamp(now() + Duration::from_millis(2)));
        assert_eq!(got.len(), "2026-09-21T13:46:40.000Z".len(), "the stamp changed shape");
    }

    #[test]
    fn a_stamp_and_its_cutoff_compare_chronologically_as_strings() {
        // Every comparison on `deleted_at` is a string comparison, so the shape is the
        // invariant: a cutoff a day older must sort below, a stamp a millisecond newer above.
        let at = stamp(now());
        assert!(expiry_cutoff(now(), 1) < at);
        assert!(stamp(now() + Duration::from_millis(1)) > at);
        assert!(expiry_cutoff(now(), 1) == stamp(now() - DAY));
        assert!(at.ends_with('Z') && at.contains('.'));
    }

    #[test]
    fn undo_will_not_bring_back_a_clip_whose_window_has_already_run_out() {
        // Between two hourly purges a clip can be past its last day and still in the table.
        // The window the user set has to be the window they get.
        let s = store();
        let old = insert(&s, &text("h1", "old")).unwrap().id;
        deleted_ago(&s, &old, 8 * DAY);

        let restored = undo(&s, 7, &EvictionPolicy::UNLIMITED, now()).unwrap().restored;

        assert!(restored.is_empty(), "an expired clip came back: {restored:?}");
        assert_eq!(rows_for(&s, &old), (0, 0));
    }

    #[test]
    fn undo_returns_the_restored_clips_as_the_list_draws_them() {
        let s = store();
        let id = insert(&s, &text("h1", "marmalade")).unwrap().id;
        clips::delete(&s, &id).unwrap();

        let restored = undo(&s, 7, &EvictionPolicy::UNLIMITED, now()).unwrap().restored;

        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].id, id);
        assert_eq!(restored[0].flavors.len(), 1, "flavours are loaded, as `get` loads them");
    }

    // ── criterion 6: a held clip counts against nothing ────────────────────────

    #[test]
    fn a_clear_costs_no_copy_after_it_its_place_under_the_byte_budget() {
        // Criterion 6 on the merged byte budget. A held clip still occupies the disk, and every
        // eviction walk skips held rows — so a total that still counted them left the walk only
        // the live clips to take. A history at its budget, cleared, then copied into: each copy
        // after the clear evicted the one before it, to pay for clips the user had just put in
        // the window. Through `evict_sparing`, the pass a capture runs. Clips of a few KB of
        // text, before the Clear and after it, so each costs several KiB and five copies are
        // more than any slack a budget set to the total could leave.
        let s = store();
        for i in 0..400 {
            let clip = NewClip {
                copied_at: format!("2026-09-14T10:{:02}:{:02}Z", i / 60, i % 60),
                ..text(
                    &format!("old{i}"),
                    &format!("{i} {}", "an ordinary clip from before the clear. ".repeat(80)),
                )
            };
            insert(&s, &clip).unwrap();
        }
        let policy = EvictionPolicy {
            max_total_bytes: total_bytes(&s).unwrap(),
            ..EvictionPolicy::UNLIMITED
        };
        clips::clear(&s, true).unwrap();

        let mut copied = Vec::new();
        for i in 0..5 {
            let clip = NewClip {
                copied_at: format!("2026-10-13T10:00:0{i}Z"),
                ..text(&format!("new{i}"), &format!("{i} {}", "copied after the clear. ".repeat(140)))
            };
            let id = insert(&s, &clip).unwrap().id;
            let report = clips::evict_sparing(&s, &policy, &id).unwrap();
            assert!(report.removed_ids.is_empty(), "copy {i} evicted {:?}", report.removed_ids);
            copied.push(id);
        }

        for id in &copied {
            assert!(clips::get(&s, id).unwrap().is_some(), "a copy made after the clear is gone");
        }
        assert_eq!(held(&s, "").unwrap().count, 400, "and the clear is still there to undo");
    }

    #[test]
    fn holding_clips_takes_exactly_their_costs_out_of_the_byte_total() {
        // The merged cost model (DIBS-M55 criterion 6): the total is the live clips' costs, so a
        // held clip leaves it by exactly what the byte walk would have charged it, and the walk
        // and the total cannot disagree about it. Exactly, and both ways: putting them back
        // returns it to the byte.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let mut images = Vec::new();
        for i in 0..10 {
            insert(&s, &text(&format!("t{i}"), &format!("a text clip, number {i}"))).unwrap();
            images.push(two_flavours(&s, dir.path(), &format!("img{i}"), "2026-09-14T10:00:00Z").0);
        }
        let before = total_bytes(&s).unwrap();
        let charged: u64 = images[..4].iter().map(|id| cost_of(&s, id)).sum();

        discard(&s, &images[..4], now()).unwrap();

        assert_eq!(before - total_bytes(&s).unwrap(), charged);
        assert_eq!(held(&s, "").unwrap().bytes, charged);
        assert_eq!(count(&s).unwrap(), 16);
        back(&s);
        assert_eq!(total_bytes(&s).unwrap(), before, "a hold and a restore cost nothing");
    }

    #[test]
    fn the_census_the_budget_reads_is_the_table_after_every_kind_of_write() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // `clip_census` (migration 9) is how the byte budget knows how many rows there are, how
        // many are held, and what each side costs, without a `COUNT(*)` and a `SUM` on every
        // capture — 33 ms at a million clips (s-forever). Kept by triggers, so it is one
        // transaction with the write that moved it; this walks every kind of write the store
        // makes and compares it with the table each time — and every clip's stored cost with
        // the cost recomputed from what it now stores (`store::cost::COST_SQL`), so a write that
        // changes what a clip stores and forgets to re-cost it fails here.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let check = |what: &str| {
            let conn = s.conn();
            let census: (i64, i64, i64, i64) = conn
                .query_row("SELECT rows, held, live_cost, held_cost FROM clip_census", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .unwrap();
            let table: (i64, i64, i64, i64) = conn
                .query_row(
                    "SELECT COUNT(*), COUNT(deleted_at),
                            COALESCE(SUM(CASE WHEN deleted_at IS NULL THEN cost END), 0),
                            COALESCE(SUM(CASE WHEN deleted_at IS NULL THEN 0 ELSE cost END), 0)
                       FROM clips",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .unwrap();
            assert_eq!(census, table, "after {what}: the census (rows, held, live, held cost) is not the table");
            let stale: i64 = conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM clips WHERE cost <> ({})", crate::store::cost::COST_SQL),
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(stale, 0, "after {what}: a clip's stored cost is not what it stores");
        };
        check("opening an empty store");

        let mut ids = Vec::new();
        for i in 0..80 {
            ids.push(insert(&s, &text(&format!("h{i}"), &format!("clip {i}"))).unwrap().id);
        }
        let (image, _) = two_flavours(&s, dir.path(), "image", "2026-09-14T10:00:00Z");
        check("inserting");
        clips::set_label(&s, &ids[75], Some("a name the index carries")).unwrap();
        check("naming a clip");
        clips::set_alias(&s, &ids[76], Some("an alias long enough to be a name")).unwrap();
        check("an alias");
        set_secret(&s, &ids[77], true).unwrap();
        check("hiding a clip");
        set_secret(&s, &ids[77], false).unwrap();
        check("showing it again");
        clips::delete(&s, &ids[0]).unwrap();
        check("a delete that holds");
        set_secret(&s, &ids[1], true).unwrap();
        clips::delete(&s, &ids[1]).unwrap();
        check("a delete that erases a hidden clip");
        back(&s);
        check("an undo");
        discard(&s, &ids[2..70], now() - 8 * DAY).unwrap();
        check("a bulk discard");
        purge_trash_at(&s, 7, now()).unwrap();
        check("a purge past the bulk threshold");
        clips::clear(&s, true).unwrap();
        check("a clear, with a file in it");
        back(&s);
        check("undoing it");
        clips::clear(&s, true).unwrap();
        check("clearing again");
        let clipboard = crate::platform::fake::FakeClipboard::new();
        let app = crate::platform::fake::FakeFocusedApp::with_app("com.apple.Safari", "Safari");
        let settings = Settings::load(dir.path());
        let capture = || {
            crate::capture::capture_once(&clipboard, &app, &s, &settings, dir.path())
                .unwrap()
                .expect("the copy was recorded")
                .clip()
                .expect("a recorded copy has a clip")
                .id
                .clone()
        };
        clipboard.set_text("copied, deleted, and copied again");
        let captured = capture();
        check("a capture");
        clips::delete(&s, &captured).unwrap();
        assert_eq!(capture(), captured, "the premise: the second copy revived the first");
        check("a revive");
        erase_window(&s).unwrap();
        check("erasing the window");
        insert(&s, &text("later", "a clip after the window was erased")).unwrap();
        clips::evict_at(&s, &EvictionPolicy { max_items: 1, ..EvictionPolicy::UNLIMITED }, now()).unwrap();
        check("an eviction");
        // The screenshot rebuild's writes to a stored clip (`capture::rebuild`, `store::reclaim`):
        // a capture that stores a screenshot's PNG alone, a paste that marks its rebuild stale,
        // and a reclaim that drops one old screenshot's TIFF and keeps another's — each changes
        // what a clip stores, and each must leave its cost the formula's.
        {
            use crate::capture::rebuild::fixtures::{png, samples, tiff, tiff_of, Spec};
            let shot = Spec::screenshot();
            let (shot_png, shot_tiff) = (png(&shot), tiff(&shot));
            clipboard.rebuilds_tiff(&shot_png, &shot_tiff);
            clipboard.set_contents(&[("public.tiff", shot_tiff.clone()), ("public.png", shot_png.clone())]);
            let rebuilt = capture();
            check("a capture that stores a screenshot's PNG alone");
            let other_dpi = tiff_of(&Spec { dpi: Some((72, 1)), ..shot.clone() }, &samples(&shot));
            clipboard.rebuilds_tiff(&shot_png, &other_dpi);
            crate::capture::rebuild::paste_flavors(&s, &clipboard, &rebuilt, false).unwrap();
            check("a paste that marks a rebuild stale");

            let old_way = |spec: &Spec, hash: &str| {
                let id = clips::new_id();
                let dir = blob_dir_for(dir.path(), &id);
                std::fs::create_dir_all(&dir).unwrap();
                let mut flavors = Vec::new();
                for (i, (uti, bytes)) in [("public.tiff", tiff(spec)), ("public.png", png(spec))].into_iter().enumerate() {
                    let path = dir.join(format!("{i}.bin"));
                    std::fs::write(&path, &bytes).unwrap();
                    flavors.push(NewFlavor {
                        uti: uti.into(),
                        bytes: FlavorBytes::OnDisk { path, byte_size: bytes.len() as u64 },
                    });
                }
                insert(
                    &s,
                    &NewClip {
                        id: id.clone(),
                        kind: ClipKind::Image,
                        hash: hash.into(),
                        preview_text: "TIFF image".into(),
                        source: ClipSource { bundle_id: None, app_name: None },
                        meta: serde_json::json!({ "format": "public.tiff" }),
                        flavors,
                        copied_at: "2026-09-14T10:00:00Z".into(),
                    },
                )
                .unwrap();
                id
            };
            let exact = Spec { width: 180, ..Spec::screenshot() };
            let differs = Spec { width: 190, ..Spec::screenshot() };
            old_way(&exact, "old way, rebuilt exactly");
            old_way(&differs, "old way, rebuilt otherwise");
            clipboard.rebuilds_tiff(&png(&exact), &tiff(&exact));
            let mut off = samples(&differs);
            off[3] ^= 1;
            clipboard.rebuilds_tiff(&png(&differs), &tiff_of(&differs, &off));
            check("two screenshots stored the old way");
            let done = crate::store::reclaim::reclaim(&s, &clipboard).unwrap().reclaimed;
            assert_eq!((done.clips, done.kept), (1, 1), "the premise: one reclaimed and one kept");
            check("a reclaim that drops one TIFF and keeps another");
        }
        let _ = image;
        forget_everything(&s).unwrap();
        check("forgetting everything");
    }


    #[test]
    fn a_held_clip_is_in_no_count_no_byte_total_and_no_eviction_and_costs_no_live_clip() {
        // The cheapest version of this row — add the column, leave the aggregates — makes
        // deleting a clip evict a different one the user still wanted.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (held, _) = two_flavours(&s, dir.path(), "held", "2026-09-01T10:00:00Z");
        let mut live = Vec::new();
        for i in 0..3 {
            live.push(insert(&s, &text(&format!("h{i}"), "live")).unwrap().id);
        }
        clips::delete(&s, &held).unwrap();
        let live_bytes = total_bytes(&s).unwrap();

        assert_eq!(count(&s).unwrap(), 3);
        // The total is the three live clips' costs and nothing of the held one's, whose file
        // alone is 4 KiB; the window holds its cost instead.
        let live_cost: u64 = live.iter().map(|id| cost_of(&s, id)).sum();
        assert_eq!(live_bytes, live_cost, "the held clip is still in the total");
        assert_eq!(super::held(&s, "").unwrap().bytes, cost_of(&s, &held));

        // At the item ceiling, at the byte ceiling, and with every live clip older than the
        // age budget's cutoff would be in a year — the held clip must be in none of the three.
        let policy = EvictionPolicy {
            max_items: 3,
            max_total_bytes: live_bytes,
            purge_after_days: 0,
        };
        let report = evict_at(&s, &policy, now()).unwrap();
        assert!(report.removed_ids.is_empty(), "a live clip was evicted: {report:?}");
        assert!(!report.removed_ids.contains(&held));
        for id in &live {
            assert!(clips::get(&s, id).unwrap().is_some());
        }

        let aged = evict_at(
            &s,
            &EvictionPolicy {
                purge_after_days: 1,
                ..EvictionPolicy::UNLIMITED
            },
            now(),
        )
        .unwrap();
        assert!(
            !aged.removed_ids.contains(&held),
            "the age budget re-deleted a held clip and called it by_age"
        );
        assert_eq!(rows_for(&s, &held).0, 1);
    }

    #[test]
    fn over_its_ceilings_eviction_takes_the_oldest_live_clip_and_never_a_held_one() {
        // The test above sits *at* both ceilings, where neither budget runs a pass, so the
        // window filter inside each pass is never read there. One clip over, it is: the held
        // clip is the oldest row in the table, which is exactly what the count budget's OFFSET
        // and the byte budget's oldest-first walk reach first. Unfiltered, either would erase
        // the user's undo, report it as a budget, and leave the live history over its ceiling.
        let dir = tempfile::tempdir().unwrap();
        for budget in ["count", "bytes"] {
            let s = store();
            let (held, _) =
                two_flavours(&s, dir.path(), &format!("held-{budget}"), "2026-09-01T10:00:00Z");
            // Live clips of one shape, so each costs the same and the budget below is about one
            // of them.
            let live: Vec<String> = (0..4)
                .map(|i| {
                    two_flavours(&s, dir.path(), &format!("{budget}{i}"), &format!("2026-09-1{i}T10:00:00Z")).0
                })
                .collect();
            clips::delete(&s, &held).unwrap();
            let policy = match budget {
                "count" => EvictionPolicy {
                    max_items: 3,
                    ..EvictionPolicy::UNLIMITED
                },
                // Half a file under what the four live clips cost, so one must go — the oldest,
                // whose cost (a 4 KiB file and its rows) is more than the 2 KiB it is over.
                _ => EvictionPolicy {
                    max_total_bytes: total_bytes(&s).unwrap() - 2048,
                    ..EvictionPolicy::UNLIMITED
                },
            };

            let report = evict_at(&s, &policy, now()).unwrap();

            assert_eq!(report.removed_ids, vec![live[0].clone()], "{budget}: {report:?}");
            assert_eq!(rows_for(&s, &held).0, 1, "the {budget} budget erased a held clip");
            assert_eq!(count(&s).unwrap(), 3);
        }
    }

    #[test]
    fn a_held_pin_takes_no_place_from_the_count_budget() {
        // A pinned clip keeps `pinned = 1` in the window. The count phase sizes its overflow
        // as the live unpinned clips — the census's live rows less the live pins — so a held
        // pin counted among the pins took a place the budget had to give back: one over the
        // ceiling, and nothing was evicted.
        let s = store();
        let pin = insert(&s, &text("pin", "a pinned clip, then deleted")).unwrap().id;
        clips::set_pinned(&s, &pin, true).unwrap();
        let mut live = Vec::new();
        for i in 0..4 {
            let clip = NewClip {
                copied_at: format!("2026-09-1{i}T10:00:00Z"),
                ..text(&format!("live{i}"), "live")
            };
            live.push(insert(&s, &clip).unwrap().id);
        }
        clips::delete(&s, &pin).unwrap();

        let report = evict_at(
            &s,
            &EvictionPolicy {
                max_items: 3,
                ..EvictionPolicy::UNLIMITED
            },
            now(),
        )
        .unwrap();

        assert_eq!(report.removed_ids, vec![live[0].clone()]);
        assert_eq!(rows_for(&s, &pin).0, 1, "the held pin is still there to undo");
    }

    #[test]
    fn a_held_clip_is_no_reason_to_read_an_oversized_copy() {
        // `has_flavor_of_size` is the guard on the one read capture makes past the per-type
        // ceiling: it reads an oversized primary only to hash it against a stored clip of
        // that size, and a held clip is no dedupe target (`find_by_hash` is live-only), so
        // reading for it is a copy made to be thrown away.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (image, _) = two_flavours(&s, dir.path(), "img", "2026-09-14T10:00:00Z");
        assert!(clips::has_flavor_of_size(&s, "public.png", 4096).unwrap(), "the premise");

        clips::delete(&s, &image).unwrap();

        assert!(!clips::has_flavor_of_size(&s, "public.png", 4096).unwrap());
    }

    #[test]
    fn eviction_erases_at_once_rather_than_filling_the_window() {
        // A budget frees space now. A held row still occupies the disk, so an eviction that
        // held would make `clipboard.maxTotalBytes` a lie for a week.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (old, path) = two_flavours(&s, dir.path(), "old", "2026-09-01T10:00:00Z");
        insert(&s, &text("new", "new")).unwrap();

        let report = evict_at(
            &s,
            &EvictionPolicy {
                max_items: 1,
                ..EvictionPolicy::UNLIMITED
            },
            now(),
        )
        .unwrap();

        assert_eq!(report.removed_ids, vec![old.clone()]);
        assert_eq!(rows_for(&s, &old), (0, 0), "eviction put the clip in the window");
        assert!(!path.exists());
    }

    // ── criterion 7: a hidden clip is never held ───────────────────────────────

    #[test]
    fn deleting_a_hidden_clip_erases_its_row_and_its_file_at_once() {
        // Hidden is the user saying the contents should stop existing. A window over it would
        // hold a credential for a week after they asked for it to go.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (id, path) = two_flavours(&s, dir.path(), "h1", "2026-09-14T10:00:00Z");
        set_secret(&s, &id, true).unwrap();

        let report = clips::delete(&s, &id).unwrap();

        assert_eq!(rows_for(&s, &id), (0, 0), "the hidden clip's row is still there");
        assert!(!path.exists(), "the hidden clip's blob outlived the delete");
        assert!(report.held.is_empty(), "deleted_at was written for a hidden clip");
        assert_eq!(report.erased.removed_ids, vec![id]);
        assert_eq!(report.erased.blobs_removed, 1);
    }

    #[test]
    fn a_hidden_clip_is_unchanged_until_its_irreversible_delete_is_confirmed() {
        // R8G-8: a sync hide can commit after the visible row was drawn. The decision and the
        // delete must share the store transaction, so stale UI state cannot erase a credential.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (id, path) = two_flavours(&s, dir.path(), "h1", "2026-09-14T10:00:00Z");
        set_secret(&s, &id, true).unwrap();

        let refused = clips::delete_checked(&s, &id, false).unwrap_err();

        assert!(matches!(refused, StoreError::HiddenDeleteConfirmationRequired));
        assert_eq!(rows_for(&s, &id), (1, 2), "the refused delete changed the row");
        assert!(path.exists(), "the refused delete removed the hidden clip's blob");

        let report = clips::delete_checked(&s, &id, true).unwrap();
        assert_eq!(report.erased.removed_ids, vec![id.clone()]);
        assert_eq!(rows_for(&s, &id), (0, 0));
        assert!(!path.exists());
    }

    #[test]
    fn a_clip_whose_hidden_flag_cannot_be_read_is_treated_as_hidden() {
        // "I cannot tell" must not resolve to "keep a possible credential for a week".
        let s = store();
        let id = insert(&s, &text("h1", "x")).unwrap().id;
        s.conn()
            .execute("UPDATE clips SET meta_json = 'not json' WHERE id = ?1", [&id])
            .unwrap();

        let report = clips::delete(&s, &id).unwrap();

        assert!(report.held.is_empty());
        assert_eq!(rows_for(&s, &id), (0, 0));
    }

    #[test]
    fn a_clear_holds_the_ordinary_clips_and_erases_the_hidden_ones() {
        // Clear everything, pins included, reaches the hidden clips (hiding pins). They go at
        // once; everything else can be put back.
        let s = store();
        let plain = insert(&s, &text("h1", "plain")).unwrap().id;
        let hidden = insert(&s, &text("h2", "token")).unwrap().id;
        set_secret(&s, &hidden, true).unwrap();

        let report = clips::clear(&s, false).unwrap();

        assert_eq!(report.held, vec![plain.clone()]);
        assert_eq!(report.erased.removed_ids, vec![hidden.clone()]);
        assert_eq!(report.removed(), 2);
        assert_eq!(count(&s).unwrap(), 0);
        assert_eq!(rows_for(&s, &hidden).0, 0);
        assert_eq!(back(&s), vec![plain]);
    }

    #[test]
    fn a_second_clear_does_not_sweep_up_the_first_clears_window() {
        // `clear` selects the ids it removes; unfiltered, it would re-stamp the window's rows
        // and one ⌘Z would bring back two clears' worth.
        let s = store();
        let first = insert(&s, &text("h1", "first")).unwrap().id;
        clips::clear(&s, true).unwrap();
        let second = insert(&s, &text("h2", "second")).unwrap().id;

        let report = clips::clear(&s, true).unwrap();

        assert_eq!(report.held, vec![second.clone()]);
        assert_eq!(back(&s), vec![second]);
        assert_eq!(back(&s), vec![first]);
    }

    // ── criterion 8: forgetting on quit forgets the window too ────────────────

    #[test]
    fn forgetting_everything_leaves_no_held_row_and_no_file() {
        // DIBS-115's door. Routed through `clear`, it would hold the history for a week behind
        // a setting whose label promises the opposite.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (held, _) = two_flavours(&s, dir.path(), "h1", "2026-09-14T10:00:00Z");
        let (pinned, _) = two_flavours(&s, dir.path(), "h2", "2026-09-14T10:00:01Z");
        clips::set_pinned(&s, &pinned, true).unwrap();
        two_flavours(&s, dir.path(), "h3", "2026-09-14T10:00:02Z");
        clips::delete(&s, &held).unwrap();

        let report = forget_everything(&s).unwrap();

        assert_eq!(report.removed_ids.len(), 3);
        let held_rows: i64 = s
            .conn()
            .query_row("SELECT COUNT(*) FROM clips WHERE deleted_at IS NOT NULL", [], |r| r.get(0))
            .unwrap();
        assert_eq!(held_rows, 0);
        let mut files = 0;
        if let Ok(dirs) = std::fs::read_dir(blob_root(dir.path())) {
            for d in dirs.flatten() {
                files += std::fs::read_dir(d.path()).map(|f| f.count()).unwrap_or(0);
            }
        }
        assert_eq!(files, 0, "the blob root still holds files");
    }

    // ── DIBS-068: the sweep is what forbids removing the row ───────────────────

    #[test]
    fn the_orphan_sweep_leaves_a_held_clips_files_alone() {
        // The reason the window is a column: a held clip's flavours still name its files, so
        // the sweep — which unlinks whatever no flavour names — cannot empty the window.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (id, path) = two_flavours(&s, dir.path(), "h1", "2026-09-14T10:00:00Z");
        clips::delete(&s, &id).unwrap();

        assert_eq!(sweep_orphaned_blobs(&s, dir.path()).unwrap(), 0);
        assert!(path.exists(), "the sweep emptied the window");
    }

    // ── re-copying a held clip ─────────────────────────────────────────────────

    #[test]
    fn copying_a_held_clips_bytes_again_brings_back_that_clip_and_not_a_second_one() {
        // `hash` is UNIQUE, so the alternatives were a failed insert or a second row for one
        // content. The same row comes back, named as it was, and bumped as a dedupe bumps.
        let s = store();
        let id = insert(&s, &text("h1", "x")).unwrap().id;
        set_alias(&s, &id, Some("k")).unwrap();
        clips::delete(&s, &id).unwrap();
        assert!(find_by_hash(&s, "h1").unwrap().is_none(), "dedupe found a deleted clip");

        let back = revive(&s, "h1", "2026-10-01T10:00:00Z", 7, now()).unwrap().expect("revived");

        assert_eq!(back.id, id);
        assert_eq!(back.pin_alias.as_deref(), Some("k"));
        assert_eq!(back.copy_count, 2);
        assert_eq!(back.last_copied_at, "2026-10-01T10:00:00Z");
        assert!(deleted_at(&s, &id).is_none());
        assert!(revive(&s, "h1", "2026-10-01T10:00:00Z", 7, now()).unwrap().is_none(), "revived a live clip");
    }

    #[test]
    fn a_held_clip_copied_again_in_another_app_comes_back_naming_the_app_it_is_given() {
        // Review M1: a revival bumps as a dedupe does, the app included, in the same UPDATE. What
        // the app is, is the caller's decision (`capture::provenance`); `None` keeps the one held.
        let s = store();
        let id = insert(&s, &text("h1", "x")).unwrap().id;
        let held = clips::get(&s, &id).unwrap().unwrap().source;
        clips::delete(&s, &id).unwrap();
        let notes = ClipSource { bundle_id: Some("com.apple.Notes".into()), app_name: Some("Notes".into()) };

        let mut asked = None;
        let back = revive_as_copied(&s, "h1", "2026-10-01T10:00:00Z", 7, now(), |stored| {
            asked = Some(stored.clone());
            Some(notes.clone())
        }, None)
        .unwrap()
        .expect("revived");

        assert_eq!(asked, Some(held.clone()), "asked about the app the held row names");
        assert_eq!(back.id, id);
        assert_eq!(back.source, notes);
        assert_eq!(back.copy_count, 2);
        assert_eq!(clips::get(&s, &id).unwrap().unwrap().source, notes, "read back, not just returned");

        clips::delete(&s, &id).unwrap();
        let again = revive_as_copied(&s, "h1", "2026-10-01T11:00:00Z", 7, now(), |_| None, None).unwrap().expect("revived");
        assert_eq!(again.source, notes, "None keeps the app held");
        clips::delete(&s, &id).unwrap();
        assert_eq!(revive(&s, "h1", "2026-10-01T12:00:00Z", 7, now()).unwrap().expect("revived").source, notes);
    }

    // ── a held clip is not there to a writer or to a reader of its text ────────

    /// Everything a write could change about a row, read without `get`'s filter.
    fn raw(s: &Store, id: &str) -> (String, String, i64, i64, Option<String>, String) {
        s.conn()
            .query_row(
                "SELECT meta_json, preview_text, pinned, copy_count, pin_alias, last_copied_at
                   FROM clips WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .unwrap()
    }

    #[test]
    fn a_stale_id_cannot_rename_pin_hide_or_bump_a_held_clip() {
        // A stack or the ⌘K overlay can outlive the row it was opened on. Through a bare
        // `WHERE id = ?1`, each of these changed a clip the user cannot see and then reported
        // it gone — and `set_secret` put a hidden clip in the window, which criterion 7 exists
        // to forbid. The row comparison is what catches a write whose read-back said `None`.
        let s = store();
        let id = insert(&s, &text("h1", "marmalade")).unwrap().id;
        clips::delete(&s, &id).unwrap();
        let before = raw(&s, &id);

        assert!(clips::set_label(&s, &id, Some("jar")).unwrap().is_none());
        assert!(set_alias(&s, &id, Some("j")).unwrap().is_none());
        assert!(!clips::set_pinned(&s, &id, true).unwrap(), "a held clip was pinned");
        assert!(set_secret(&s, &id, true).unwrap().is_none());
        assert!(clips::bump_copy(&s, &id, "2026-10-01T10:00:00Z", None).unwrap().is_none());

        assert_eq!(raw(&s, &id), before, "a write reached a clip in the window");
        assert!(deleted_at(&s, &id).is_some());
    }

    #[test]
    fn a_held_clip_has_no_text_for_a_stack_or_a_verb_to_use() {
        // A stack keeps ids. Its Join reads each one's text, and a held clip's would be pasted
        // although the user deleted it — before the window, a deleted clip had no flavours and
        // was skipped. The first assertion is the control: the same read sees a live clip.
        let s = store();
        let id = insert(&s, &text("h1", "marmalade")).unwrap().id;
        assert_eq!(clips::plain_text(&s, &id).unwrap().as_deref(), Some("marmalade"));

        clips::delete(&s, &id).unwrap();
        assert_eq!(clips::plain_text(&s, &id).unwrap(), None, "a held clip's text was read");

        assert_eq!(back(&s), vec![id.clone()]);
        assert_eq!(clips::plain_text(&s, &id).unwrap().as_deref(), Some("marmalade"));
    }

    // ── paste is a read of a held clip too ─────────────────────────────────────

    #[test]
    fn a_held_clip_cannot_be_pasted_by_a_stale_id() {
        // `paste_clip` read `clip_flavors` by bare id, so an id a surface still held typed a
        // deleted clip into the user's document. The live read is the control.
        let s = store();
        let id = insert(&s, &text("h1", "marmalade")).unwrap().id;
        let live = clips::paste_sources(&s, &id).unwrap().expect("a live clip pastes");
        assert_eq!(live[0].1.as_deref(), Some(&b"marmalade"[..]));

        clips::delete(&s, &id).unwrap();

        assert!(clips::paste_sources(&s, &id).unwrap().is_none(), "a held clip was pasteable");
    }

    // ── a ⌘Z puts back what the history would have kept ───────────────────────

    fn candidate(id: &str, pinned: bool, at: &str, cost: u64) -> Candidate {
        Candidate {
            id: id.into(),
            pinned,
            last_copied_at: at.into(),
            cost,
        }
    }

    fn items(n: u64) -> Limits {
        Limits {
            max_items: Some(n),
            ..Limits::default()
        }
    }

    #[test]
    fn with_no_limits_the_whole_batch_goes_back() {
        let batch = [candidate("a", false, "2026-01-01T00:00:00Z", 10), candidate("b", true, "2020-01-01T00:00:00Z", 10)];
        let mut got = fitting(&batch, &[], &Limits::default());
        got.sort();
        assert_eq!(got, ["a", "b"]);
    }

    #[test]
    fn a_full_history_still_gets_back_the_newest_clip_it_lost() {
        // The verifier's probe: a history at its limit of 3, ⌥⌫ on the newest row by
        // mistake, one copy elsewhere, ⌘Z. Measured as free room (3 − 3 = 0) that refused
        // the very clip the user wanted. By rank it is the second newest of four, inside
        // the three eviction keeps — so it goes back, and the oldest is what makes room.
        let live = [
            candidate("c0", false, "2026-10-10T10:00:00Z", 1),
            candidate("c1", false, "2026-10-11T10:00:00Z", 1),
            candidate("new", false, "2026-10-13T10:00:00Z", 1),
        ];
        let batch = [candidate("c2", false, "2026-10-12T10:00:00Z", 1)];
        assert_eq!(fitting(&batch, &live, &items(3)), ["c2"]);
    }

    #[test]
    fn a_clip_older_than_everything_eviction_keeps_stays_deleted() {
        // The other half of the rank: put back, it would be the first thing the next
        // eviction takes. The window keeps it instead, for a ⌘Z after the limit is raised.
        let live = [
            candidate("n0", false, "2026-10-10T10:00:00Z", 1),
            candidate("n1", false, "2026-10-11T10:00:00Z", 1),
            candidate("n2", false, "2026-10-12T10:00:00Z", 1),
        ];
        let batch = [candidate("old", false, "2026-09-01T10:00:00Z", 1)];
        assert!(fitting(&batch, &live, &items(3)).is_empty());
        assert_eq!(fitting(&batch, &live, &items(4)), ["old"]);
    }

    #[test]
    fn a_pinned_clip_always_goes_back_and_its_bytes_push_the_rank_down() {
        // Pinned clips are outside the count and age budgets, so they always fit. Their bytes
        // count in the byte budget beside every pinned clip, and the byte pass evicts the
        // oldest unpinned clips to make up for them — so the unpinned clip below no longer fits.
        let live = [candidate("live", false, "2026-10-12T10:00:00Z", 10)];
        let batch = [
            candidate("pin", true, "2020-01-01T00:00:00Z", 40),
            candidate("plain", false, "2026-10-01T10:00:00Z", 10),
        ];
        let budget = Limits {
            max_bytes: Some(55),
            ..Limits::default()
        };
        assert_eq!(fitting(&batch, &live, &budget), ["pin"], "pinned 40 + live 10 leaves 5, not 10");
        let roomier = Limits {
            max_bytes: Some(60),
            ..Limits::default()
        };
        let mut got = fitting(&batch, &live, &roomier);
        got.sort();
        assert_eq!(got, ["pin", "plain"]);
    }

    /// Run eviction passes until one removes nothing and leaves no backlog — what the drain does
    /// after a ⌘Z or a capture hands it the rest.
    fn evict_to_rest(s: &Store, policy: &EvictionPolicy) -> usize {
        let mut removed = 0;
        for _ in 0..10_000 {
            let pass = evict_at(s, policy, now()).unwrap();
            removed += pass.removed_ids.len();
            if pass.removed_ids.is_empty() && !pass.backlog {
                return removed;
            }
        }
        panic!("eviction never came to rest");
    }

    #[test]
    fn an_undo_erases_exactly_the_clips_its_restore_displaces_however_many() {
        // Fifteen newer clips put back into a history at its limit of twenty displace the
        // fifteen oldest — the eviction the history would have made without the delete. It is
        // made at once and by id (`Ranked::displaced`), not by a measured pass: a pass removes
        // at most a dozen, and a measured one also erases what the restore's own pages cost
        // (`a_clear_undone_at_the_byte_budget_erases_nothing_of_the_history`). So all fifteen,
        // the right fifteen, and nothing left for the drain.
        let s = store();
        let policy = EvictionPolicy {
            max_items: 20,
            ..EvictionPolicy::UNLIMITED
        };
        let older: Vec<String> = (0..20)
            .map(|i| {
                let clip = NewClip {
                    copied_at: format!("2026-01-01T10:00:{i:02}Z"),
                    ..text(&format!("old{i}"), "copied long ago")
                };
                insert(&s, &clip).unwrap().id
            })
            .collect();
        let newer: Vec<String> = (0..15)
            .map(|i| {
                let clip = NewClip {
                    copied_at: format!("2026-09-01T10:00:{i:02}Z"),
                    ..text(&format!("new{i}"), "copied lately")
                };
                insert(&s, &clip).unwrap().id
            })
            .collect();
        discard(&s, &newer, now()).unwrap();

        let undone = undo(&s, 7, &policy, now()).unwrap();

        assert_eq!(undone.restored.len(), 15, "they rank above every live clip");
        let mut evicted = undone.evicted.clone();
        evicted.sort();
        let mut oldest = older[..15].to_vec();
        oldest.sort();
        assert_eq!(evicted, oldest, "the fifteen oldest, and only they, made room");
        assert_eq!(count(&s).unwrap(), 20);
        assert_eq!(evict_to_rest(&s, &policy), 0, "the undo left the drain something to do");
    }

    #[test]
    fn a_capture_between_the_chunks_of_an_undo_erases_nothing() {
        // The restore releases the connection between chunks, and until the clips it displaces
        // are erased at its end, a history at its byte budget is over it by what they cost. A
        // capture's eviction pass in that gap would decide on a history that is neither the
        // one before the ⌘Z nor the one after. It gives way to the undo (the undo holds the
        // eviction lock): the pass a capture runs, called in every gap, removes nothing, and
        // the history ends exactly as it would have without the delete.
        //
        // 3,000 clips at the budget; the newest 1,500 deleted as one batch; 200 copies after;
        // ⌘Z. Put back, the batch ranks above the oldest live clips, so those are displaced —
        // and in the gaps, before they are, the history is over.
        let s = store();
        let at = |i: u64| clips::iso8601(UNIX_EPOCH + Duration::from_secs(1_780_000_000 + i));
        let originals: Vec<String> = (0..3_000)
            .map(|i| {
                let clip = NewClip {
                    copied_at: at(i),
                    ..text(&format!("t{i}"), &format!("an ordinary clip of text, number {i}, copied once"))
                };
                insert(&s, &clip).unwrap().id
            })
            .collect();
        let policy = EvictionPolicy {
            max_total_bytes: total_bytes(&s).unwrap(),
            ..EvictionPolicy::UNLIMITED
        };
        discard(&s, &originals[1_500..], now()).unwrap();
        let copies: Vec<String> = (0..200)
            .map(|i| {
                let clip = NewClip {
                    copied_at: at(10_000 + i),
                    ..text(&format!("c{i}"), &format!("a copy made after the delete, number {i}"))
                };
                let id = insert(&s, &clip).unwrap().id;
                assert!(clips::evict_sparing(&s, &policy, &id).unwrap().removed_ids.is_empty());
                id
            })
            .collect();
        // Without the delete the history would keep the newest clips whose costs fit, newest
        // first: the copies, the batch, and as many of the oldest as are left room for.
        let mut expected: Vec<String> = Vec::new();
        let mut room = policy.max_total_bytes;
        for id in copies.iter().rev().chain(originals.iter().rev()) {
            let cost = cost_of(&s, id);
            if cost > room {
                break;
            }
            room -= cost;
            expected.push(id.clone());
        }
        expected.sort();

        let mut taken = 0;
        let mut over_in_a_gap = false;
        let undone = undo_in_chunks(&s, 7, &policy, now(), 100, &mut |_| {
            over_in_a_gap |= total_bytes(&s)? > policy.max_total_bytes;
            taken += clips::evict(&s, &policy)?.removed_ids.len();
            Ok(())
        })
        .unwrap();

        assert!(over_in_a_gap, "the premise: the history was over its budget in a gap");
        assert_eq!(taken, 0, "a capture's pass inside the undo erased {taken} clips");
        assert_eq!(undone.restored_count, 1_500, "the whole batch ranks back in");
        assert!(!undone.evicted.is_empty(), "the premise: the batch displaced the oldest");
        assert_eq!(live_ids(&s), expected, "the history is not the one it would have been without the delete");
        assert!(total_bytes(&s).unwrap() <= policy.max_total_bytes);
    }

    #[test]
    fn a_clear_stopped_between_its_chunks_is_still_one_batch_that_one_undo_puts_back() {
        // A Clear holds in chunks so the panel and the captures can use the store between them
        // (`WINDOW_CHUNK`). An app killed between two commits leaves part of the history held:
        // that part must be one batch, under one stamp, which one ⌘Z puts back whole.
        let s = store();
        let ids: Vec<String> = (0..5).map(|i| insert(&s, &text(&format!("h{i}"), "x")).unwrap().id).collect();

        let stopped = discard_in_chunks(&s, &ids, now(), 2, |gap| {
            if gap == 2 {
                Err(crate::store::StoreError::Io(std::io::Error::other("killed between chunks")))
            } else {
                Ok(())
            }
        });

        assert!(stopped.is_err(), "the premise: the Clear stopped after its second chunk");
        let stamps: HashSet<String> = ids.iter().filter_map(|id| deleted_at(&s, id)).collect();
        assert_eq!(stamps.len(), 1, "the part held is more than one batch: {stamps:?}");
        assert_eq!(held(&s, "").unwrap().count, 4);
        assert_eq!(back(&s).len(), 4, "one ⌘Z did not put back what the stopped Clear held");
        assert_eq!(count(&s).unwrap(), 5);
    }

    #[test]
    fn a_read_gets_the_store_between_the_chunks_of_a_clear() {
        // Chunks are only a gap if a waiting thread can take it. The store's lock is a mutex,
        // which is not fair: the thread that unlocked it took it straight back, and at 100,000
        // clips the panel's read waited 3.5 s through every chunk of a Clear (measured at the
        // merge); with the gap (`let_others_in`) it waited at most a chunk. A reader that, like
        // the panel, reads every couple of milliseconds runs beside a Clear of twenty chunks;
        // its longest wait must be a small part of the Clear, not all of it. Relative to the
        // Clear's own length, so a slow machine slows both.
        let s = store();
        let ids: Vec<String> = (0..10_000)
            .map(|i| insert(&s, &text(&format!("h{i}"), &format!("clip {i}"))).unwrap().id)
            .collect();
        let started = std::sync::atomic::AtomicBool::new(false);
        let done = std::sync::atomic::AtomicBool::new(false);
        let (clearing, worst) = std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                while !started.load(std::sync::atomic::Ordering::SeqCst) {
                    std::thread::yield_now();
                }
                let mut worst = Duration::ZERO;
                while !done.load(std::sync::atomic::Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(2));
                    let t = std::time::Instant::now();
                    count(&s).unwrap();
                    if !done.load(std::sync::atomic::Ordering::SeqCst) {
                        worst = worst.max(t.elapsed());
                    }
                }
                worst
            });
            let t = std::time::Instant::now();
            started.store(true, std::sync::atomic::Ordering::SeqCst);
            discard_in_chunks(&s, &ids, now(), 500, |_| Ok(())).unwrap();
            let clearing = t.elapsed();
            done.store(true, std::sync::atomic::Ordering::SeqCst);
            (clearing, reader.join().unwrap())
        });
        assert!(
            worst * 4 < clearing,
            "a reader waited {worst:?} for the store during a Clear that took {clearing:?}"
        );
    }

    #[test]
    fn a_cmd_z_during_a_clear_waits_for_it_and_puts_all_of_it_back() {
        // Between two chunks of a Clear the connection is free, so a read and a capture go on —
        // and a ⌘Z must not land in that gap and put back half a Clear that then carries on
        // emptying the list. It waits for the Clear (`Store::window_lock`) and puts back all
        // of it; the copy made meanwhile was never part of the Clear and stays.
        let s = store();
        let ids: Vec<String> = (0..5).map(|i| insert(&s, &text(&format!("h{i}"), "x")).unwrap().id).collect();
        let (at_gap_tx, at_gap) = std::sync::mpsc::channel::<()>();
        let (go_tx, go) = std::sync::mpsc::channel::<()>();

        std::thread::scope(|scope| {
            let (s, ids) = (&s, &ids);
            let clearing = scope.spawn(move || {
                discard_in_chunks(s, ids, now(), 2, |gap| {
                    if gap == 1 {
                        at_gap_tx.send(()).unwrap();
                        go.recv_timeout(Duration::from_secs(10)).unwrap();
                    }
                    Ok(())
                })
            });
            at_gap.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_eq!(count(s).unwrap(), 3, "a read waited for the whole Clear");
            insert(s, &text("during", "copied while the Clear ran")).unwrap();
            let undoing = scope.spawn(move || restore_latest(s, &EvictionPolicy::UNLIMITED, now()).unwrap());
            std::thread::sleep(Duration::from_millis(100));
            assert!(!undoing.is_finished(), "the ⌘Z landed between two chunks of the Clear");
            go_tx.send(()).unwrap();
            clearing.join().unwrap().unwrap();
            assert_eq!(undoing.join().unwrap().ids.len(), 5, "the ⌘Z did not put back the whole Clear");
        });
        assert_eq!(count(&s).unwrap(), 6);
    }

    #[test]
    fn a_clear_undone_at_the_byte_budget_erases_nothing_of_the_history() {
        // The verifier's finding at the merge: a history at its byte budget, cleared by
        // accident, ⌘Z. While the budget measured pages, holding and restoring changed them — a
        // stamp written into every row and taken out again — so the restored history measured
        // larger than before the Clear, and the undo's eviction and the drain erased 250 of
        // 3,000 clips for good; then holding the excess again left 6–13% of a Clear in the
        // window (the verifier, round 3). With costs that add, the whole Clear comes back, to
        // the byte: every clip live, none held, none erased, and the total what it was.
        let s = store();
        let n = 3_000;
        let originals: Vec<String> = (0..n)
            .map(|i| {
                let clip = NewClip {
                    copied_at: clips::iso8601(UNIX_EPOCH + Duration::from_secs(1_780_000_000 + i)),
                    ..text(&format!("t{i}"), &format!("an ordinary clip of text, number {i}, copied once"))
                };
                insert(&s, &clip).unwrap().id
            })
            .collect();
        let before = total_bytes(&s).unwrap();
        let policy = EvictionPolicy {
            max_total_bytes: before,
            ..EvictionPolicy::UNLIMITED
        };
        clips::clear(&s, true).unwrap();

        let undone = undo(&s, 7, &policy, now()).unwrap();
        let drained = evict_to_rest(&s, &policy);

        let erased = originals.iter().filter(|id| rows_for(&s, id).0 == 0).count();
        assert_eq!(
            erased, 0,
            "the undo put back {} and held {}, then its eviction and the drain erased {erased} \
             ({} after the undo returned)",
            undone.restored_count,
            undone.still_held,
            drained
        );
        assert_eq!(undone.restored_count, n as usize, "everything back");
        assert_eq!((undone.still_held, held(&s, "").unwrap().count), (0, 0), "nothing left held");
        assert!(undone.evicted.is_empty());
        assert_eq!(total_bytes(&s).unwrap(), before, "the history is the one before the Clear");
        assert!(undone.restored.is_empty(), "3,000 clips are more than a page: the panel reloads");
    }

    #[test]
    fn a_batch_that_fits_whole_is_put_back_exactly_as_ranking_it_would() {
        // `restore_latest` skips the rank — and the read of every live clip it needs — when
        // the history with the batch put back is inside every limit. That shortcut is only
        // sound if it answers what `fitting` would, so it is checked against `fitting` over a
        // grid of limits, including the age cutoff it does not look at.
        let live = [
            candidate("l0", false, "2026-01-01T00:00:00Z", 10),
            candidate("l1", false, "2026-06-01T00:00:00Z", 10),
            candidate("lp", true, "2025-01-01T00:00:00Z", 10),
        ];
        let batch = [
            candidate("b0", false, "2026-02-01T00:00:00Z", 10),
            candidate("b1", false, "2026-07-01T00:00:00Z", 10),
            candidate("bp", true, "2025-01-01T00:00:00Z", 10),
        ];
        let total: u64 = live.iter().map(|c| c.cost).sum();
        let unpinned = live.iter().filter(|c| !c.pinned).count() as u64;
        let mut checked = 0;
        for max_items in [None, Some(1), Some(3), Some(4), Some(9)] {
            for max_bytes in [None, Some(30), Some(55), Some(60), Some(100)] {
                for age_cutoff in [None, Some("2026-03-01T00:00:00Z".to_string())] {
                    let limits = Limits { max_items, max_bytes, age_cutoff };
                    if !fits_whole(&batch, total, unpinned, &limits) {
                        continue;
                    }
                    checked += 1;
                    let mut quick: Vec<String> = batch
                        .iter()
                        .filter(|c| c.pinned || limits.fresh(c))
                        .map(|c| c.id.clone())
                        .collect();
                    let mut ranked = fitting(&batch, &live, &limits);
                    quick.sort();
                    ranked.sort();
                    assert_eq!(quick, ranked, "{limits:?}");
                }
            }
        }
        assert!(checked >= 6, "the grid reached the shortcut only {checked} times");
    }

    #[test]
    fn an_unpinned_clip_older_than_the_age_limit_stays_deleted() {
        // It would be evicted by age on the next copy, which is the silent loss again.
        let batch = [
            candidate("stale", false, "2026-01-01T00:00:00Z", 1),
            candidate("pinned-stale", true, "2026-01-01T00:00:00Z", 1),
            candidate("fresh", false, "2026-09-01T00:00:00Z", 1),
        ];
        let limits = Limits {
            age_cutoff: Some("2026-06-01T00:00:00Z".into()),
            ..Limits::default()
        };
        let mut got = fitting(&batch, &[], &limits);
        got.sort();
        assert_eq!(got, ["fresh", "pinned-stale"]);
    }

    fn copy(s: &Store, hash: &str, at: &str, policy: &EvictionPolicy) -> String {
        let clip = NewClip {
            copied_at: at.into(),
            ..text(hash, hash)
        };
        let id = insert(s, &clip).unwrap().id;
        evict_at(s, policy, now()).unwrap();
        id
    }

    /// "The next copy", as production makes it: the capture pipeline, with whatever eviction
    /// it runs, and the history limit read from settings as the app reads it. The two-store
    /// tests go through this rather than through a copy of eviction's logic, so a change to
    /// eviction that [`fitting`] does not follow — the merge brings two — fails them.
    struct Copier {
        clipboard: crate::platform::fake::FakeClipboard,
        app: crate::platform::fake::FakeFocusedApp,
        settings: Settings,
        dir: tempfile::TempDir,
    }

    impl Copier {
        fn with_limit(limit: i64) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let settings = Settings::load(dir.path());
            settings.set("clipboard.historySize", serde_json::json!(limit)).unwrap();
            Self {
                clipboard: crate::platform::fake::FakeClipboard::new(),
                app: crate::platform::fake::FakeFocusedApp::with_app("com.apple.Safari", "Safari"),
                settings,
                dir,
            }
        }

        fn copy(&self, s: &Store, body: &str) -> String {
            self.clipboard.set_text(body);
            crate::capture::capture_once(&self.clipboard, &self.app, s, &self.settings, self.dir.path())
                .unwrap()
                .expect("the copy was recorded")
                .clip()
                .expect("a recorded copy has a clip")
                .id
                .clone()
        }

        /// A copy of an image — one PNG flavour of these bytes.
        fn copy_image(&self, s: &Store, bytes: Vec<u8>) -> String {
            self.clipboard.set_contents(&[("public.png", bytes)]);
            crate::capture::capture_once(&self.clipboard, &self.app, s, &self.settings, self.dir.path())
                .unwrap()
                .expect("the copy was recorded")
                .clip()
                .expect("a recorded copy has a clip")
                .id
                .clone()
        }

        /// ⌘Z as `undo_delete` runs it: the policy the settings name.
        fn undo(&self, s: &Store) -> Undone {
            undo(s, keep_days(&self.settings), &EvictionPolicy::from_settings(&self.settings), now()).unwrap()
        }
    }

    /// What a history holds, by content, for comparing two stores whose ids differ.
    fn contents(s: &Store) -> Vec<String> {
        let mut h: Vec<String> =
            listed(s).iter().map(|id| clips::get(s, id).unwrap().unwrap().preview_text).collect();
        h.sort();
        h
    }

    /// Every live clip's content, at any depth, for comparing two stores whose ids differ.
    fn live_hashes(s: &Store) -> HashSet<String> {
        let conn = s.conn();
        let mut stmt = conn.prepare("SELECT hash FROM clips WHERE deleted_at IS NULL").unwrap();
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
        rows.map(|r| r.unwrap()).collect()
    }

    #[test]
    fn two_hundred_deletes_put_back_at_the_byte_budget_erase_nothing_the_history_without_them_keeps() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // The verifier's oracle (round 3), through capture: two stores at their byte budget, one
        // script. Each round, one clip of `mistaken` is deleted (⌥⌫), both get the same few
        // copies, and `mistaken` is ⌘Z'd. A clip the history without the delete still has must
        // never be gone from the history with it: in 38 rounds of 200 a ⌘Z erased a live clip
        // and put nothing back, because the restore's own pages put the history over and
        // holding them again took the clip the erasure had made room for. And the clip deleted
        // comes back whenever the history without the delete still has it. (`mistaken` may keep
        // a little more than `plain`: a held clip takes no room, so a clip older than it that
        // `plain` evicted can still fit beside it — the oldest, and the first the next copy
        // evicts. That is the window's room, not a loss.)
        fn lcg(seed: u64) -> impl FnMut() -> u64 {
            let mut x = seed;
            move || {
                x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                x >> 33
            }
        }
        let mut next = lcg(42);
        let body = |label: String, next: &mut dyn FnMut() -> u64| {
            let n = [8usize, 60, 300, 1_500, 6_000, 20_000][(next() % 6) as usize];
            let words = ["marmalade", "jar", "token", "deploy", "https://example.com/a", "0x3fa9", "seville"];
            let mut out = label;
            while out.len() < n {
                out.push(' ');
                out.push_str(words[(next() % words.len() as u64) as usize]);
            }
            out
        };
        let copier = Copier::with_limit(0);
        let (plain, mistaken) = (store(), store());
        for i in 0..300 {
            let text = body(format!("seed {i}"), &mut next);
            copier.copy(&plain, &text);
            copier.copy(&mistaken, &text);
        }
        let budget = total_bytes(&plain).unwrap();
        assert_eq!(total_bytes(&mistaken).unwrap(), budget, "the premise: the same history costs the same");
        copier.settings.set("clipboard.maxTotalBytes", serde_json::json!(budget)).unwrap();

        let (mut came_back, mut stayed) = (0, 0);
        for round in 0..200 {
            // Oldest first, and two times in three one of the oldest few — the clips a copy pushes
            // past the budget, so some rounds' deletes cannot come back.
            let live: Vec<String> = {
                let conn = mistaken.conn();
                let mut stmt = conn
                    .prepare("SELECT id FROM clips WHERE deleted_at IS NULL ORDER BY last_copied_at, id")
                    .unwrap();
                let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
                rows.map(|r| r.unwrap()).collect()
            };
            let pick = if next() % 3 > 0 { next() as usize % 3 } else { next() as usize };
            let victim = live[pick % live.len()].clone();
            let victim_hash = clips::get(&mistaken, &victim).unwrap().unwrap().hash;
            clips::delete(&mistaken, &victim).unwrap();
            for k in 0..(1 + next() % 3) {
                let text = body(format!("round {round} copy {k}"), &mut next);
                copier.copy(&plain, &text);
                copier.copy(&mistaken, &text);
            }

            let undone = copier.undo(&mistaken);

            let (kept, with) = (live_hashes(&plain), live_hashes(&mistaken));
            let lost: Vec<&String> = kept.difference(&with).collect();
            assert!(lost.is_empty(), "round {round}: {} clips the history without the delete keeps are gone: {undone:?}", lost.len());
            assert!(
                !kept.contains(&victim_hash) || with.contains(&victim_hash),
                "round {round}: the deleted clip did not come back, though the history without the delete has it"
            );
            if with.contains(&victim_hash) {
                came_back += 1;
            } else {
                stayed += 1;
            }
            assert!(total_bytes(&plain).unwrap() <= budget && total_bytes(&mistaken).unwrap() <= budget, "round {round}");
        }
        assert!(came_back >= 50 && stayed >= 10, "the script never tested both: {came_back} back, {stayed} held");
    }

    #[test]
    fn an_undo_leaves_the_history_exactly_as_if_the_delete_had_never_happened() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // The invariant a ⌘Z owes: delete-then-undo, and no delete at all, are the same history
        // afterwards and after the next copy too. Two stores, one script, through capture. The
        // verifier's case: a full history, the newest clip deleted, one copy, ⌘Z.
        let copier = Copier::with_limit(3);
        let (plain, mistaken) = (store(), store());
        let mut victim = String::new();
        for body in ["c0", "c1", "c2"] {
            copier.copy(&plain, body);
            victim = copier.copy(&mistaken, body);
        }
        clips::delete(&mistaken, &victim).unwrap();
        copier.copy(&plain, "new");
        copier.copy(&mistaken, "new");

        let undone = copier.undo(&mistaken);

        assert_eq!(undone.restored.iter().map(|c| c.id.clone()).collect::<Vec<_>>(), vec![victim]);
        assert_eq!(undone.evicted.len(), 1, "the oldest clip made room, as it would have");
        assert!(undone.earlier.is_none(), "the latest delete came back, not an earlier one");
        assert_eq!(contents(&mistaken), contents(&plain));
        copier.copy(&plain, "next");
        copier.copy(&mistaken, "next");
        assert_eq!(contents(&mistaken), contents(&plain), "the next copy undid the undo");
    }

    #[test]
    fn an_undo_after_a_clear_keeps_what_the_history_would_have_and_holds_the_rest() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // Clear 3 at a limit of 3, copy 2, ⌘Z. Without the clear the two copies would have
        // evicted the two oldest for good; with it, the undo gives back the one the history
        // would still have, and the other two stay in the window — strictly more than the
        // user would have had.
        let copier = Copier::with_limit(3);
        let (plain, cleared) = (store(), store());
        for body in ["old0", "old1", "old2"] {
            copier.copy(&plain, body);
            copier.copy(&cleared, body);
        }
        clips::clear(&cleared, true).unwrap();
        for body in ["new0", "new1"] {
            copier.copy(&plain, body);
            copier.copy(&cleared, body);
        }

        let undone = copier.undo(&cleared);

        assert_eq!(undone.restored.len(), 1);
        assert_eq!(undone.still_held, 2);
        assert!(undone.evicted.is_empty());
        assert_eq!(contents(&cleared), contents(&plain));
        assert_eq!(held(&cleared, "").unwrap().count, 2, "the two that did not fit left the window");

        // Raising the limit is what brings the rest back.
        copier.settings.set("clipboard.historySize", serde_json::json!(5)).unwrap();
        let again = copier.undo(&cleared);
        assert_eq!(again.restored.len(), 2);
        assert_eq!(again.still_held, 0);
    }

    #[test]
    fn a_batch_with_nothing_that_fits_does_not_wall_off_an_older_delete() {
        // A clear whose clips are all older than everything the history keeps, deleted after
        // a single recent clip. ⌘Z answering the clear forever would leave the recent clip
        // unreachable; it is passed over, and the recent clip comes back.
        let policy = EvictionPolicy {
            max_items: 3,
            ..EvictionPolicy::UNLIMITED
        };
        let s = store();
        let recent = copy(&s, "recent", "2026-10-20T10:00:00Z", &policy);
        discard(&s, std::slice::from_ref(&recent), now() - DAY).unwrap();
        let olds: Vec<String> = (0..2)
            .map(|i| copy(&s, &format!("old{i}"), &format!("2026-09-01T10:00:0{i}Z"), &policy))
            .collect();
        discard(&s, &olds, now()).unwrap();
        for i in 0..3 {
            copy(&s, &format!("n{i}"), &format!("2026-10-13T10:00:0{i}Z"), &policy);
        }

        let got = restore_latest(&s, &policy, now()).unwrap();

        assert_eq!(got.ids, vec![recent], "the newer, unfittable batch walled it off");
        assert_eq!(got.still_held, 2);
        // And it says which delete came back: not the latest, so the toast must not imply it.
        let stamp = got.earlier.expect("an earlier delete came back without saying so");
        assert!(stamp < unused_stamp(now(), |_| Ok(false)).unwrap(), "the stamp is not the older batch's");
    }

    #[test]
    fn the_byte_budget_keeps_the_newest_clips_that_fit_beside_the_pinned_ones() {
        // 3 live clips and room for one more. Of five cleared clips put back, eviction would
        // keep newest-first until the total passes the budget: the three new ones and one
        // more. The rank is what decides which one — the newest.
        //
        // Every clip here is the same fixture, so each costs the same (`store::cost`), and the
        // budget leaves room for one and a half of them.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        for i in 0..5 {
            two_flavours(&s, dir.path(), &format!("old{i}"), &format!("2026-09-0{}T10:00:00Z", i + 1));
        }
        clips::clear(&s, true).unwrap();
        for i in 0..3 {
            two_flavours(&s, dir.path(), &format!("back{i}"), &format!("2026-10-0{}T10:00:00Z", i + 1));
        }
        let cost = held(&s, "").unwrap().bytes / 5;
        let budget = total_bytes(&s).unwrap() + cost + cost / 2;
        let policy = EvictionPolicy {
            max_total_bytes: budget,
            ..EvictionPolicy::UNLIMITED
        };

        let got = restore_latest(&s, &policy, now()).unwrap();

        assert_eq!(got.ids.len(), 1, "{got:?}");
        assert_eq!(clips::get(&s, &got.ids[0]).unwrap().unwrap().hash, "old4", "not the newest");
        assert_eq!(got.still_held, 4);
        assert!(total_bytes(&s).unwrap() <= budget);
    }

    /// What a history holds, by the hash of each clip's content — for images, whose previews
    /// are all "PNG image".
    fn hashes(s: &Store) -> Vec<String> {
        let mut h: Vec<String> =
            listed(s).iter().map(|id| clips::get(s, id).unwrap().unwrap().hash).collect();
        h.sort();
        h
    }

    #[test]
    fn an_undo_after_a_clear_under_the_byte_budget_keeps_what_the_history_would_have() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // The two-store invariant on the budget that ships on, through capture. Clear three
        // at a budget that holds three, copy two, ⌘Z: without the clear the two copies would
        // have evicted the two oldest for good; with it, the undo gives back the one the
        // history would still have and the other two stay in the window.
        //
        // `fitting` once ranked by flavour bytes against a limit that counted more — so it
        // judged clips to fit that the budget did not have room for, put them back, and the
        // eviction the undo runs erased them for good: the same history on screen, and the
        // window, the user's way back, emptied. Both measure costs now (`store::cost`).
        //
        // Images just over the spill size, all of one cost, and a budget half a clip over three
        // of them.
        let size = 70_000;
        let image = |n: u8| vec![n; size];
        let copier = Copier::with_limit(0);
        let budget = {
            let probe = store();
            for n in 0..3 {
                copier.copy_image(&probe, image(n));
            }
            let total = total_bytes(&probe).unwrap();
            total + total / 6
        };
        copier.settings.set("clipboard.maxTotalBytes", serde_json::json!(budget)).unwrap();
        let (plain, cleared) = (store(), store());
        for n in 0..3 {
            copier.copy_image(&plain, image(n));
            copier.copy_image(&cleared, image(n));
        }
        clips::clear(&cleared, true).unwrap();
        for n in 3..5 {
            copier.copy_image(&plain, image(n));
            copier.copy_image(&cleared, image(n));
        }
        assert_eq!(count(&plain).unwrap(), 3, "the premise: the budget holds three");

        let undone = copier.undo(&cleared);

        assert_eq!(undone.restored.len(), 1, "{undone:?}");
        assert_eq!(undone.still_held, 2);
        assert!(undone.evicted.is_empty(), "the undo put back what it then evicted");
        assert_eq!(hashes(&cleared), hashes(&plain));
        assert_eq!(held(&cleared, "").unwrap().count, 2, "the two that did not fit left the window");
    }

    // ── "erased" is true of the files, not only of the rows ───────────────────
    //
    // Every check here reads the bytes of `dibs.db` and `dibs.db-wal` and never asks
    // SQLite: a SELECT answers for rows, and the defect was text that no row pointed at any
    // more, still sitting in a page or in the log. Each test runs twice — once with the text
    // checkpointed into the database, once with it only in the log — and each run first proves
    // the text is where it says, so neither half can pass by reading an empty file.

    const SECRET: &[u8] = b"MARMALADE-SECRET-7731";
    const CONTROL: &[u8] = b"LIVE-CONTROL-4242";

    fn contains(bytes: &[u8], needle: &[u8]) -> bool {
        bytes.windows(needle.len()).any(|w| w == needle)
    }

    /// A file the test expects to be there and to hold something — loudly, because a missing
    /// or empty file makes every "the text is absent" pass.
    fn bytes_of(path: &Path) -> Vec<u8> {
        let bytes = std::fs::read(path)
            .unwrap_or_else(|e| panic!("{} is not there to read: {e}", path.display()));
        assert!(!bytes.is_empty(), "{} is empty, so it proves nothing", path.display());
        bytes
    }

    /// The log after an erase, which may rightly be empty (TRUNCATE leaves zero bytes) or gone
    /// (a clean close deletes it). Only ever read after [`on_disk`] has proved, through
    /// [`bytes_of`], that this same file held the text — so "absent" here means removed.
    fn log_after(path: &Path) -> Vec<u8> {
        std::fs::read(path).unwrap_or_default()
    }

    /// Where the secret sits when the erase begins.
    #[derive(Clone, Copy, Debug)]
    enum Sits {
        /// Checkpointed into `dibs.db`.
        InDatabase,
        /// Only in `dibs.db-wal`: written after the last checkpoint, as a clip copied
        /// moments before an erase is.
        InLog,
    }

    struct OnDisk {
        store: Store,
        db: PathBuf,
        wal: PathBuf,
        secret: String,
        pads: Vec<String>,
    }

    /// A store on disk with `pads` ordinary clips, a live control carrying [`CONTROL`], and
    /// one clip carrying [`SECRET`] that [`Sits`] where asked — and is found there.
    fn on_disk(dir: &Path, pads: usize, sits: Sits) -> OnDisk {
        let db = dir.join("dibs.db");
        let wal = dir.join("dibs.db-wal");
        let store = Store::open(&db).unwrap();
        let pads = (0..pads)
            .map(|i| insert(&store, &text(&format!("pad{i}"), &format!("padding clip {i} with ordinary words"))).unwrap().id)
            .collect();
        insert(&store, &text("control", "the control is LIVE-CONTROL-4242 and stays")).unwrap();
        if let Sits::InLog = sits {
            store.scrub().unwrap();
        }
        let secret =
            insert(&store, &text("secret", "the token is MARMALADE-SECRET-7731 do not share")).unwrap().id;
        match sits {
            Sits::InDatabase => {
                store.scrub().unwrap();
                assert!(contains(&bytes_of(&db), SECRET), "the probe cannot see the text in dibs.db");
            }
            Sits::InLog => {
                assert!(contains(&bytes_of(&wal), SECRET), "the text is not in the log to begin with");
                assert!(!contains(&bytes_of(&db), SECRET), "the text reached dibs.db; this is the wrong fixture");
            }
        }
        OnDisk { store, db, wal, secret, pads }
    }

    fn gone_from_both(d: &OnDisk, what: &str) {
        assert!(!contains(&bytes_of(&d.db), SECRET), "{what}: the text is still in dibs.db");
        assert!(!contains(&log_after(&d.wal), SECRET), "{what}: the text is still in dibs.db-wal");
    }

    const BOTH: [Sits; 2] = [Sits::InDatabase, Sits::InLog];

    #[test]
    fn erasing_everything_leaves_the_text_in_neither_the_database_nor_its_log() {
        // "Erase everything now" and quit-erase, both sizes: below `BULK_ERASE_MIN` rows the
        // index drops terms row by row, from it the bulk path rebuilds the index instead.
        for (pads, sits) in [(10, Sits::InDatabase), (10, Sits::InLog), (200, Sits::InDatabase), (200, Sits::InLog)] {
            let dir = tempfile::tempdir().unwrap();
            let d = on_disk(dir.path(), pads, sits);
            assert_eq!(pads + 2 >= clips::BULK_ERASE_MIN, pads == 200, "the sizes no longer straddle the threshold");

            forget_everything(&d.store).unwrap();

            gone_from_both(&d, &format!("{pads} clips, {sits:?}, while open"));
            let (db, wal) = (d.db.clone(), d.wal.clone());
            drop(d.store);
            assert!(!contains(&bytes_of(&db), SECRET), "{pads}, {sits:?}: in dibs.db after close");
            assert!(!contains(&log_after(&wal), SECRET), "{pads}, {sits:?}: in the log after close");
        }
    }

    /// What an Ask question asked, in its kept question and its answer.
    const ASKED: &[u8] = b"QUINCE-QUESTION-5150";

    #[test]
    fn erasing_everything_leaves_an_ask_conversations_text_in_neither_the_database_nor_its_log() {
        // The owner's decision (2026-11-05): "Erase everything now" takes Ask's kept conversations,
        // which hold the text of every clip a question handed over — so it overwrites them as it
        // does the clips, and empties the log of them. A conversation citing a clip, with that
        // clip's text in its question; a saved prompt as the control, which the erase keeps: an
        // erase that zeroed the whole file would pass the first assertions too.
        use crate::store::conversations::{self, KeptAnswer};
        for sits in BOTH {
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join("dibs.db");
            let wal = dir.path().join("dibs.db-wal");
            let store = Store::open(&db).unwrap();
            let clip = insert(&store, &text("secret", "the token is MARMALADE-SECRET-7731 do not share")).unwrap().id;
            conversations::upsert_prompt(&store, "ctl", "Control", "the control is LIVE-CONTROL-4242 and stays", None, None)
                .unwrap();
            if let Sits::InLog = sits {
                store.scrub().unwrap();
            }
            let question = format!(
                "what does QUINCE-QUESTION-5150 unlock?\n\nContext from Notes ({}{clip}):\n\"\"\"\nthe token is MARMALADE-SECRET-7731 do not share\n\"\"\"",
                crate::links::CLIP
            );
            let answer = KeptAnswer { text: "QUINCE-QUESTION-5150 unlocks the vault.", usage: None, sent_clips: &[] };
            conversations::keep_turn(&store, "conv-erased", "anthropic", "m", &question, Some(answer)).unwrap();
            match sits {
                Sits::InDatabase => {
                    store.scrub().unwrap();
                    assert!(contains(&bytes_of(&db), ASKED), "the probe cannot see the question in dibs.db");
                }
                Sits::InLog => {
                    assert!(contains(&bytes_of(&wal), ASKED), "the question is not in the log to begin with");
                    assert!(!contains(&bytes_of(&db), ASKED), "the question reached dibs.db; this is the wrong fixture");
                }
            }

            forget_everything(&store).unwrap();

            let rows: i64 = store
                .conn()
                .query_row("SELECT (SELECT COUNT(*) FROM conversations) + (SELECT COUNT(*) FROM messages)", [], |r| r.get(0))
                .unwrap();
            assert_eq!(rows, 0, "{sits:?}: a conversation or a message outlived Erase everything");
            for (needle, what) in [(ASKED, "the question"), (SECRET, "the clip's text in it")] {
                assert!(!contains(&bytes_of(&db), needle), "{sits:?}: {what} is still in dibs.db");
                assert!(!contains(&log_after(&wal), needle), "{sits:?}: {what} is still in dibs.db-wal");
            }
            assert!(contains(&bytes_of(&db), CONTROL), "{sits:?}: the saved prompt went with the conversations");
            drop(store);
            assert!(!contains(&bytes_of(&db), ASKED), "{sits:?}: the question is in dibs.db after close");
            assert!(!contains(&log_after(&wal), ASKED), "{sits:?}: the question is in the log after close");
        }
    }

    #[test]
    #[ignore = "owner: decide whether single and remote clip erases must redact kept conversations"]
    fn a_single_clip_erase_does_not_leave_its_text_in_kept_conversations() {
        // A kept question and answer are durable copies of a clip's text. The owner has not yet
        // decided whether an explicit per-clip erase reaches them, so the safer expectation is
        // parked rather than silently changing what a resumed conversation contains.
        use crate::store::conversations::{self, KeptAnswer};
        let store = store();
        let clip = insert(
            &store,
            &text("secret", "the token is MARMALADE-SECRET-7731 do not share"),
        )
        .unwrap();
        let question = format!(
            "what does it unlock?\n\nContext ({}):\n\"\"\"\nthe token is MARMALADE-SECRET-7731 do not share\n\"\"\"",
            crate::links::clip(&clip.id)
        );
        let answer = KeptAnswer {
            text: "MARMALADE-SECRET-7731 unlocks the vault.",
            usage: None,
            sent_clips: &[],
        };
        conversations::keep_turn(
            &store,
            "conv-single-erase",
            "anthropic",
            "m",
            &question,
            Some(answer),
        )
        .unwrap();

        assert_eq!(erase_now(&store, "secret").unwrap(), 1);

        let kept = conversations::load(&store, "conv-single-erase")
            .unwrap()
            .expect("the decision is about redacting, not deleting, this conversation");
        assert!(
            kept.messages
                .iter()
                .all(|message| !message.content.contains("MARMALADE-SECRET-7731")),
            "the erased clip's text remains in a resumable conversation"
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_erase_that_cannot_write_its_shell_retry_ids_deletes_nothing() {
        // The retry ids are the only durable link from erased clips to pasteable command output.
        // If they cannot be written, the erase must stop before its transaction removes those ids.
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("dibs.db")).unwrap();
        let clip = insert(&store, &text("erase-marker-failure", "private input")).unwrap();
        discard(&store, std::slice::from_ref(&clip.id), now()).unwrap();
        let marker = dir.path().join(SHELL_SCRUB_PENDING);
        std::fs::write(&marker, b"prior-id\n").unwrap();
        std::fs::set_permissions(&marker, std::fs::Permissions::from_mode(0o400)).unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();

        let result = erase_window_counted(&store);
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&marker, std::fs::Permissions::from_mode(0o600)).unwrap();
        let error = result.expect_err("the clip was erased without durable command-output retry state");

        assert!(error.to_string().contains("could not be remembered"), "the failure was not explained: {error}");
        assert_eq!(rows_for(&store, &clip.id), (1, 1), "the clip was deleted before its retry id was durable");
    }

    #[test]
    fn an_erase_that_cannot_remove_derived_shell_output_reports_partial_failure() {
        // Shell output is a durable, pasteable copy of a clip's input. If commands.db cannot be
        // opened, removing the clip alone must not let “Erase deleted items now” claim success.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("dibs.db")).unwrap();
        let clip = insert(&store, &text("erase-shell-residue", "private input")).unwrap();
        discard(&store, std::slice::from_ref(&clip.id), now()).unwrap();
        std::fs::write(dir.path().join(crate::shell::store::FILE_NAME), b"not a sqlite database")
            .unwrap();

        let error = erase_window_counted(&store)
            .expect_err("the erase claimed complete success while commands.db remained unreadable");

        assert!(
            error.to_string().contains("command output derived from erased clips"),
            "the partial failure did not name what remains: {error}"
        );
        assert!(
            error.to_string().contains("Reset shell history"),
            "the partial failure gave no visible recovery action: {error}"
        );
        assert_eq!(rows_for(&store, &clip.id), (0, 0), "the completed clip erase was rolled back or hidden");

        reset_shell_history(&store).expect("the explicit shell reset should remove an unreadable history");
        assert!(!dir.path().join(crate::shell::store::FILE_NAME).exists());
        assert!(!dir.path().join(SHELL_SCRUB_PENDING).exists());

        let next = insert(&store, &text("erase-after-shell-reset", "another private input")).unwrap();
        discard(&store, std::slice::from_ref(&next.id), now()).unwrap();
        let erased = erase_window_counted(&store).expect("later erases should no longer be stranded");
        assert_eq!(erased.clips.removed_ids, vec![next.id]);
    }

    #[test]
    fn a_newer_shell_history_can_be_reset_without_removing_more_clips() {
        // Trying a newer development build can leave commands.db at a schema this build must not
        // open or migrate. The explicit reset is consent to erase that sidecar, not the clips that
        // remain in the clipboard history.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("dibs.db")).unwrap();
        let erased_clip = insert(&store, &text("newer-shell-erased", "private input")).unwrap();
        let kept_clip = insert(&store, &text("newer-shell-kept", "keep me")).unwrap();
        discard(&store, std::slice::from_ref(&erased_clip.id), now()).unwrap();
        let commands = dir.path().join(crate::shell::store::FILE_NAME);
        let conn = rusqlite::Connection::open(&commands).unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
        drop(conn);

        let error = erase_window_counted(&store).expect_err("a newer shell schema was treated as scrubbed");
        assert!(error.to_string().contains("newer version"), "wrong refusal: {error}");
        reset_shell_history(&store).expect("the user-confirmed reset should erase the newer sidecar");

        assert!(!commands.exists());
        assert_eq!(rows_for(&store, &erased_clip.id), (0, 0));
        assert_eq!(rows_for(&store, &kept_clip.id), (1, 1), "resetting shell history removed a clip");
    }

    #[cfg(unix)]
    #[test]
    fn a_shell_residue_failure_is_scrubbed_and_the_next_try_finishes_it() {
        use crate::shell::classify::ShellProvenance;
        use crate::shell::run::ShellExit;
        use crate::shell::store::{RunRecord, ShellStore};
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let wal = dir.path().join("dibs.db-wal");
        let store = Store::open(&db).unwrap();
        let clip = insert(
            &store,
            &text("erase-shell-retry", "SHELL-RESIDUE-PRIVATE-5271"),
        )
        .unwrap();
        discard(&store, std::slice::from_ref(&clip.id), now()).unwrap();
        let shell = ShellStore::open(dir.path()).unwrap();
        shell
            .record(
                &RunRecord {
                    id: "run-from-erased-clip".into(),
                    command: "cat".into(),
                    cwd: "/tmp".into(),
                    started_at_ms: SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap()
                        .as_millis() as i64,
                    exit: ShellExit::default(),
                    stdout: "SHELL-RESIDUE-PRIVATE-5271\n".into(),
                    stderr: String::new(),
                    output_bytes: 28,
                    output_cut: false,
                    provenance: ShellProvenance::Typed,
                    stdin_kind: Some(format!("clip:{}", clip.id)),
                    parent_run_id: None,
                },
                shell.epoch(),
            )
            .unwrap();
        drop(shell);
        let commands = dir.path().join(crate::shell::store::FILE_NAME);
        std::fs::set_permissions(&commands, std::fs::Permissions::from_mode(0o0)).unwrap();

        let first = erase_window_counted(&store);

        assert!(first.is_err(), "an unreadable commands.db was reported as fully erased");
        assert!(
            !contains(&log_after(&wal), b"SHELL-RESIDUE-PRIVATE-5271"),
            "the clip remained in dibs.db-wal because the scrub was skipped"
        );
        std::fs::set_permissions(&commands, std::fs::Permissions::from_mode(0o600)).unwrap();

        let retry = erase_window_counted(&store).expect("the retry must finish remembered shell residue");

        assert!(retry.clips.removed_ids.is_empty(), "the clip row was already erased on the first try");
        assert_eq!(
            ShellStore::open(dir.path())
                .unwrap()
                .run("run-from-erased-clip")
                .unwrap()
                .unwrap()
                .stdout,
            crate::shell::store::HIDDEN_OUTPUT,
            "the retry falsely reported success while pasteable shell output remained"
        );
    }

    #[test]
    fn the_erase_on_quit_keeps_ask_conversations() {
        // "Clear history when Dibs quits" is not the owner's decision of 2026-11-05: its tooltip
        // says Ask conversations are kept (`boards::CLEAR_ON_QUIT_TOOLTIP`), and they are.
        use crate::store::conversations::{self, KeptAnswer};
        let s = store();
        let answer = KeptAnswer { text: "kept", usage: None, sent_clips: &[] };
        conversations::keep_turn(&s, "conv-quit", "anthropic", "m", "still here?", Some(answer)).unwrap();

        forget_history_on_quit(&s).unwrap();

        let kept = conversations::load(&s, "conv-quit").unwrap().expect("the quit's erase took the conversation");
        assert_eq!(kept.messages.len(), 2);
    }

    #[test]
    fn erasing_the_deleted_items_overwrites_them_and_leaves_the_live_ones() {
        // Settings' "Erase N deleted items now", one held clip and a held batch past the bulk
        // threshold. The live control is the other half: an erase that zeroed the whole file
        // would pass the first assertion too.
        for (bulk, sits) in [(false, BOTH[0]), (false, BOTH[1]), (true, BOTH[0]), (true, BOTH[1])] {
            let dir = tempfile::tempdir().unwrap();
            let d = on_disk(dir.path(), 100, sits);
            let mut held_ids = vec![d.secret.clone()];
            if bulk {
                held_ids.extend(d.pads.iter().take(clips::BULK_ERASE_MIN).cloned());
            }
            discard(&d.store, &held_ids, now()).unwrap();

            let report = erase_window(&d.store).unwrap();

            assert_eq!(report.removed_ids.len(), held_ids.len());
            gone_from_both(&d, &format!("bulk {bulk}, {sits:?}"));
            assert!(contains(&bytes_of(&d.db), CONTROL), "a live clip's text went with the window");
        }
    }

    #[test]
    fn the_window_ending_erases_the_text_from_the_files() {
        // The setting's own words: "erased from disk after". One expiring clip, and a purge
        // over a batch past the bulk threshold.
        for (bulk, sits) in [(false, BOTH[0]), (false, BOTH[1]), (true, BOTH[0]), (true, BOTH[1])] {
            let dir = tempfile::tempdir().unwrap();
            let d = on_disk(dir.path(), 100, sits);
            let mut expiring = vec![d.secret.clone()];
            if bulk {
                expiring.extend(d.pads.iter().take(clips::BULK_ERASE_MIN).cloned());
            }
            discard(&d.store, &expiring, now() - 8 * DAY).unwrap();

            let report = purge_trash_at(&d.store, 7, now()).unwrap();

            assert_eq!(report.removed_ids.len(), expiring.len());
            gone_from_both(&d, &format!("bulk {bulk}, {sits:?}"));
            assert!(contains(&bytes_of(&d.db), CONTROL));
        }
    }

    #[test]
    fn deleting_a_hidden_clip_erases_its_text_from_the_files_at_once() {
        // "Deleted for good — hidden clips are not kept." A hidden clip is the user's
        // credential; the one clip whose bytes most need to be gone.
        for sits in BOTH {
            let dir = tempfile::tempdir().unwrap();
            let d = on_disk(dir.path(), 10, sits);
            // Hiding clears `preview_text`, so the text left is the flavour's — the bytes that matter.
            set_secret(&d.store, &d.secret, true).unwrap();

            clips::delete(&d.store, &d.secret).unwrap();

            gone_from_both(&d, &format!("{sits:?}"));
        }
    }

    #[test]
    fn the_search_index_is_set_to_drop_an_erased_clips_terms_with_its_row() {
        // FTS5 keeps a deleted row's terms in its old segment until a merge rewrites it,
        // unless `secure-delete` is on. The terms are trigrams, prefix-compressed, so no byte
        // scan can find them; what can be asserted is that the index is configured to remove
        // them — on open, and again after a bulk erase, which turns it off for the erase and
        // must leave it on.
        let dir = tempfile::tempdir().unwrap();
        let d = on_disk(dir.path(), 100, Sits::InDatabase);
        let secure = |s: &Store| -> i64 {
            s.conn()
                .query_row("SELECT v FROM clip_search_config WHERE k = 'secure-delete'", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(secure(&d.store), 1);
        forget_everything(&d.store).unwrap();
        assert_eq!(secure(&d.store), 1, "a bulk erase left the index's secure-delete off");
        let pragma: i64 = d.store.conn().query_row("PRAGMA secure_delete", [], |r| r.get(0)).unwrap();
        assert_eq!(pragma, 1, "secure_delete is not ON");
    }

    #[test]
    fn a_bulk_erase_leaves_the_search_index_holding_nothing_of_what_it_erased() {
        // The bulk path turns the index's per-row `secure-delete` off, so the deletes only
        // write tombstones beside the old segments; `optimize` is what merges them away and
        // frees the old segment pages for `secure_delete` to overwrite. Without it the erased
        // clips' terms stay in `clip_search_data` until some later merge. Read from the index's
        // own storage rows: after erasing everything, only FTS5's bookkeeping rows remain.
        let dir = tempfile::tempdir().unwrap();
        let d = on_disk(dir.path(), 200, Sits::InDatabase);
        let blocks = |s: &Store| -> i64 {
            s.conn().query_row("SELECT COUNT(*) FROM clip_search_data", [], |r| r.get(0)).unwrap()
        };
        let before = blocks(&d.store);
        assert!(before > 2, "the fixture's index holds no segments to begin with ({before})");

        forget_everything(&d.store).unwrap();

        assert!(blocks(&d.store) <= 2, "{} index rows survived erasing everything", blocks(&d.store));
    }

    #[test]
    fn a_bulk_erase_still_spares_a_clip_put_back_in_the_meantime() {
        // The bulk path applies the "still held, still expired" guard once, to the whole set,
        // inside its transaction. A batch put back between the purge choosing it and erasing
        // it is live and must come through whole; and a batch only *partly* put back — the
        // history's limits took 30 of 70 — must lose exactly the 40 still held, and not one of
        // the 30, which is the case a guard applied per batch rather than per row would miss.
        let n = clips::BULK_ERASE_MIN + 6;
        for restore_at_most in [None, Some(30u64)] {
            let s = store();
            let ids: Vec<String> = (0..n)
                .map(|i| {
                    let clip = NewClip {
                        copied_at: format!("2026-09-14T10:{:02}:{:02}Z", i / 60, i % 60),
                        ..text(&format!("h{i}"), "x")
                    };
                    insert(&s, &clip).unwrap().id
                })
                .collect();
            discard(&s, &ids, now() - 8 * DAY).unwrap();
            let policy = EvictionPolicy {
                max_items: restore_at_most.unwrap_or(0),
                ..EvictionPolicy::UNLIMITED
            };
            let back = restore_latest(&s, &policy, now()).unwrap();
            let restored: HashSet<String> = back.ids.into_iter().collect();
            assert_eq!(restored.len(), restore_at_most.map_or(n, |m| m as usize), "the fixture's restore");

            let report = clips::erase_held_before(&s, &ids, &expiry_cutoff(now(), 7)).unwrap();

            let erased: HashSet<String> = report.removed_ids.into_iter().collect();
            let still_held: HashSet<String> =
                ids.iter().filter(|id| !restored.contains(*id)).cloned().collect();
            assert_eq!(erased, still_held, "{restore_at_most:?}: the erase did not take exactly the held rows");
            assert!(erased.is_disjoint(&restored), "{restore_at_most:?}: a restored clip was erased");
            assert_eq!(count(&s).unwrap(), restored.len() as u64);
        }
    }

    #[test]
    fn erasing_a_history_takes_a_fraction_of_the_time_it_took_to_fill() {
        // The verifier's finding: with the index's per-row `secure-delete` on, erasing cost a
        // millisecond a clip and more as the index grew — 22 s for 20k clips, minutes at 100k,
        // with the store locked throughout and macOS free to kill Dibs at logout half-way.
        //
        // **Measured against the fill, not against a clock**, so a machine slowed by other
        // builds slows both halves and the test does not flake. Filling 5k clips one copy at a
        // time took 1.07 s here and erasing them 0.08 s: a ratio of 0.074. The per-row path
        // erased 5k in 5.0 s, a ratio near 4.7. The bound of one half sits 6.8x above the
        // measured ratio, so ordinary noise passes, and below 0.74, so a 10x regression in the
        // bulk path fails it, as does a return to per-row erasing.
        let dir = tempfile::tempdir().unwrap();
        let filling = std::time::Instant::now();
        let d = on_disk(dir.path(), 5_000, Sits::InDatabase);
        let fill = filling.elapsed();

        let started = std::time::Instant::now();
        forget_everything(&d.store).unwrap();
        let took = started.elapsed();

        assert!(
            took < fill / 2,
            "erasing 5k clips took {took:?}, against {fill:?} to copy them in: more than half"
        );
        gone_from_both(&d, "5k clips");
    }

    #[test]
    fn an_erase_on_quit_cut_short_is_finished_at_the_next_launch_and_said_once() {
        // At logout the exit arm runs inside `applicationWillTerminate:`, and macOS can end the
        // process part-way through an erase of a long history: the transaction rolls back, and
        // the next launch showed everything with nothing to say why. The marker is written
        // before the erase begins, so a launch that finds it finishes the erase — before capture
        // starts — and leaves the panel one notice to give.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let settings = Settings::load(dir.path());
        settings.set("clipboard.clearHistoryOnQuit", serde_json::json!(true)).unwrap();
        let marker = dir.path().join(FORGET_PENDING);
        {
            let s = Store::open(&db).unwrap();
            for i in 0..3 {
                insert(&s, &text(&format!("h{i}"), "kept until the quit")).unwrap();
            }
            let cut = forget_on_quit_with(&s, &settings, || true, |_| {
                assert!(marker.exists(), "the erase began before the marker was written");
                Err(crate::store::StoreError::Io(std::io::Error::other("killed at logout")))
            });
            assert!(cut.is_err(), "the premise: the erase was cut short");
            assert_eq!(count(&s).unwrap(), 3, "the premise: it rolled back");
        }
        assert!(marker.exists(), "nothing records that the quit asked for an erase");

        let s = Store::open(&db).unwrap();
        let finished = finish_pending_forget(&s).unwrap().expect("the launch did not finish it");

        assert_eq!(finished.removed_ids.len(), 3);
        assert_eq!(count(&s).unwrap(), 0);
        assert!(!marker.exists(), "the marker outlived the erase it was for");
        assert_eq!(take_forget_notice(&s), Some(3), "the panel has nothing to say");
        assert_eq!(take_forget_notice(&s), None, "the panel would say it twice");
    }

    /// Erase everything erases every board and snippet waiting for ⌘Z — a deleted snippet's body
    /// is exactly what ⌘Z keeps — and empties every board (`boards::forget_with_history`, 0.4.0).
    /// "Clear history when Dibs quits" does the same to those (`forget_with_history_on_quit`),
    /// and one cut short is finished by the next launch: which erased the clips and left the
    /// deleted board, the deleted snippet and its body in the database.
    #[test]
    fn an_erase_on_quit_finished_at_the_next_launch_erases_what_boards_and_snippets_keep_for_undo() {
        use crate::store::{boards, snippets};
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let settings = Settings::load(dir.path());
        settings.set("clipboard.clearHistoryOnQuit", serde_json::json!(true)).unwrap();
        {
            let s = Store::open(&db).unwrap();
            let kept = boards::create(&s, "Acme").unwrap();
            let old = boards::create(&s, "Old").unwrap();
            let clip = insert(&s, &text("h0", "on a board until the quit")).unwrap();
            boards::add(&s, &kept.id, std::slice::from_ref(&clip.id)).unwrap();
            boards::delete(&s, &old.id, SystemTime::now()).unwrap();
            let snippet = snippets::create(&s, "sig", "the body kept for undo").unwrap();
            snippets::delete(&s, &snippet.id, SystemTime::now()).unwrap();
            let cut = forget_on_quit_with(&s, &settings, || true, |_| {
                Err(crate::store::StoreError::Io(std::io::Error::other("killed at logout")))
            });
            assert!(cut.is_err(), "the premise: the erase was cut short");
            // A marker some failure left behind while Dibs went on (as in
            // `a_marker_left_behind_erases_only_what_was_in_the_history_at_the_quit`): a copy made
            // after the quit keeps its row, and so its place on a board.
            let later = NewClip {
                copied_at: clips::iso8601(SystemTime::now() + Duration::from_secs(60)),
                ..text("h1", "copied after the quit")
            };
            let later = insert(&s, &later).unwrap();
            boards::add(&s, &kept.id, std::slice::from_ref(&later.id)).unwrap();
        }

        let s = Store::open(&db).unwrap();
        finish_pending_forget(&s).unwrap().expect("the launch did not finish it");

        let waiting = |table: &str| -> i64 {
            s.conn()
                .query_row(&format!("SELECT COUNT(*) FROM {table} WHERE deleted_at IS NOT NULL"), [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(waiting("boards"), 0, "a deleted board outlived the erase");
        assert_eq!(waiting("snippets"), 0, "a deleted snippet's body outlived the erase");
        let members: Vec<String> = {
            let conn = s.conn();
            let mut stmt = conn.prepare("SELECT clip_hash FROM board_clips").unwrap();
            let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
            rows.collect::<rusqlite::Result<_>>().unwrap()
        };
        let names: Vec<String> = boards::list(&s).unwrap().into_iter().map(|b| b.name).collect();
        if boards::CLEAR_ON_QUIT_KEEPS_BOARDS_AND_SNIPPETS {
            assert_eq!(names, ["Acme"], "what the quit's erase keeps, the finished erase keeps");
            assert_eq!(members, ["h1"], "the erased clip left its board, and the later copy kept its place");
        } else {
            assert!(names.is_empty() && members.is_empty(), "{names:?} {members:?}");
        }
    }

    /// Owner ruling 3 is Erase everything's alone. "Clear history when Dibs quits" erases the
    /// history and empties every board, as it always has — and keeps the boards' names and the
    /// snippets, hidden ones too: the user's own writing is not lost to every quit.
    #[test]
    fn clearing_on_quit_keeps_board_names_and_snippets_where_erase_everything_takes_them() {
        use crate::store::{boards, snippets};
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        settings.set("clipboard.clearHistoryOnQuit", serde_json::json!(true)).unwrap();
        let s = store();
        let acme = boards::create(&s, "Acme").unwrap();
        let clip = insert(&s, &text("h0", "on Acme until the quit")).unwrap();
        boards::add(&s, &acme.id, std::slice::from_ref(&clip.id)).unwrap();
        snippets::create(&s, "sig", "Best, Sam").unwrap();
        let pw = snippets::create(&s, "pw", "hunter2").unwrap();
        snippets::set_secret(&s, &pw.id, true).unwrap();

        assert!(matches!(forget_on_quit(&s, &settings, || true).unwrap(), QuitErase::Erased(_)));
        assert_eq!(count(&s).unwrap(), 0, "the quit erased the history");
        let names: Vec<String> = boards::list(&s).unwrap().into_iter().map(|b| b.name).collect();
        assert_eq!(names, ["Acme"], "the quit erased a board's name");
        assert!(boards::clips(&s, &acme.id).unwrap().is_empty(), "the quit left a clip on a board");
        let mut kept: Vec<String> = snippets::list(&s).unwrap().into_iter().map(|x| x.name).collect();
        kept.sort();
        assert_eq!(kept, ["pw", "sig"], "the quit erased the snippets");

        forget_everything(&s).unwrap();
        assert!(boards::list(&s).unwrap().is_empty(), "Erase everything kept a board (owner ruling 3)");
        assert!(snippets::list(&s).unwrap().is_empty(), "Erase everything kept a snippet (owner ruling 3)");
    }

    #[test]
    fn a_refused_quit_leaves_no_marker_and_the_next_launch_erases_nothing() {
        // The verifier's sequence (round 3): a quit with "Clear history when Dibs quits" on is
        // refused because its erase fails — the TRUNCATE checkpoint busy — and the marker stayed.
        // The user turned the setting off, copied 40 clips, and the next launch erased all 40.
        // `quit_by_user` now removes the marker on every refusal (`abandon_pending_forget`);
        // the exit arm, whose process ends either way, keeps it.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let settings = Settings::load(dir.path());
        settings.set("clipboard.clearHistoryOnQuit", serde_json::json!(true)).unwrap();
        let marker = dir.path().join(FORGET_PENDING);
        let later = |i: u64| clips::iso8601(SystemTime::now() + Duration::from_secs(60 + i));
        {
            let s = Store::open(&db).unwrap();
            for i in 0..10 {
                insert(&s, &text(&format!("before{i}"), "in the history at the refused quit")).unwrap();
            }
            let refused = forget_on_quit_with(&s, &settings, || true, |_| {
                Err(crate::store::StoreError::Io(std::io::Error::other("database table is locked")))
            });
            assert!(refused.is_err(), "the premise: the quit's erase failed");
            assert!(marker.exists(), "the premise: an erase that fails leaves its marker");
            abandon_pending_forget(&s);
            assert!(!marker.exists(), "a refused quit left its marker");

            settings.set("clipboard.clearHistoryOnQuit", serde_json::json!(false)).unwrap();
            for i in 0..40 {
                let clip = NewClip { copied_at: later(i), ..text(&format!("after{i}"), "copied after the refusal") };
                insert(&s, &clip).unwrap();
            }
        }

        let s = Store::open(&db).unwrap();
        assert!(finish_pending_forget(&s).unwrap().is_none(), "the next launch finished an erase nobody asked for");
        assert_eq!(count(&s).unwrap(), 50);
        assert_eq!(take_forget_notice(&s), None);
    }

    #[test]
    fn a_marker_left_behind_erases_only_what_was_in_the_history_at_the_quit() {
        // The second line of the same defence: the marker records the newest clip at the quit,
        // and the launch's finish erases only clips up to it — so a marker some failure did leave
        // behind cannot take the copies made after it.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let settings = Settings::load(dir.path());
        settings.set("clipboard.clearHistoryOnQuit", serde_json::json!(true)).unwrap();
        let later = |i: u64| clips::iso8601(SystemTime::now() + Duration::from_secs(60 + i));
        {
            let s = Store::open(&db).unwrap();
            for i in 0..10 {
                insert(&s, &text(&format!("before{i}"), "in the history at the quit")).unwrap();
            }
            let held = insert(&s, &text("held", "deleted before the quit")).unwrap().id;
            clips::delete(&s, &held).unwrap();
            let _ = forget_on_quit_with(&s, &settings, || true, |_| {
                Err(crate::store::StoreError::Io(std::io::Error::other("killed")))
            });
            for i in 0..40 {
                let clip = NewClip { copied_at: later(i), ..text(&format!("after{i}"), "copied after the quit") };
                insert(&s, &clip).unwrap();
            }
        }

        let s = Store::open(&db).unwrap();
        let finished = finish_pending_forget(&s).unwrap().expect("the marker was there");

        assert_eq!(finished.removed_ids.len(), 11, "the ten, and the one in the window");
        assert_eq!(count(&s).unwrap(), 40, "a copy made after the quit was erased");
        assert_eq!(held(&s, "").unwrap().count, 0);
        assert!(!dir.path().join(FORGET_PENDING).exists());
    }

    #[test]
    fn a_clip_stamped_while_the_clock_ran_ahead_is_erased_with_the_rest_of_the_quit() {
        // `first_copied_at` is the wall clock's. Two clips copied while it ran an hour fast, the
        // clock stepped back, then a quit cut short: the finish compared stamps, and those two
        // outlived "Clear history when Dibs quits". The marker now carries the newest rowid,
        // which orders rows by capture, so they go — and two clips copied after the quit stay.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let settings = Settings::load(dir.path());
        settings.set("clipboard.clearHistoryOnQuit", serde_json::json!(true)).unwrap();
        let ahead = |i: u64| clips::iso8601(SystemTime::now() + Duration::from_secs(3600 + i));
        {
            let s = Store::open(&db).unwrap();
            for i in 0..3 {
                insert(&s, &text(&format!("before{i}"), "in the history at the quit")).unwrap();
            }
            for i in 0..2 {
                let clip = NewClip { copied_at: ahead(i), ..text(&format!("fast{i}"), "copied while the clock ran fast") };
                insert(&s, &clip).unwrap();
            }
            let cut = forget_on_quit_with(&s, &settings, || true, |_| {
                Err(crate::store::StoreError::Io(std::io::Error::other("killed at logout")))
            });
            assert!(cut.is_err(), "the premise: the erase was cut short");
            for i in 0..2 {
                insert(&s, &text(&format!("after{i}"), "copied after the quit")).unwrap();
            }
        }

        let s = Store::open(&db).unwrap();
        let finished = finish_pending_forget(&s).unwrap().expect("the marker was there");

        assert_eq!(finished.removed_ids.len(), 5, "a clip from before the quit survived its erase");
        assert_eq!(count(&s).unwrap(), 2, "a copy made after the quit was erased");
    }

    #[test]
    fn a_finish_that_fails_is_not_tried_again_over_what_was_copied_after_it() {
        // The verifier's sequence: the finish's erase commits, its scrub fails busy, and the
        // marker stayed. The session went on capturing into the rowids the erase had freed, and
        // the next launch's retry took those copies too. One try now: the marker goes either way.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let settings = Settings::load(dir.path());
        settings.set("clipboard.clearHistoryOnQuit", serde_json::json!(true)).unwrap();
        {
            let s = Store::open(&db).unwrap();
            for i in 0..5 {
                insert(&s, &text(&format!("before{i}"), "in the history at the quit")).unwrap();
            }
            let _ = forget_on_quit_with(&s, &settings, || true, |_| {
                Err(crate::store::StoreError::Io(std::io::Error::other("killed at logout")))
            });
        }
        let s = Store::open(&db).unwrap();
        let reader = hold_a_snapshot(&s, &db);

        let failed = finish_pending_forget(&s);

        assert!(failed.is_err(), "the premise: the scrub failed busy");
        reader.execute_batch("COMMIT").unwrap();
        assert!(!dir.path().join(FORGET_PENDING).exists(), "a failed finish left its marker for a retry");
        let after = insert(&s, &text("after", "copied after the failed finish")).unwrap().id;
        assert!(finish_pending_forget(&s).unwrap().is_none(), "the next launch erased again");
        assert!(live_ids(&s).contains(&after), "a copy made after the quit was erased");
    }

    /// The copies taken before a migration hold the history as it was, so they must not outlast
    /// the promises made about it: the delete window ends them as it ends its clips, and "Erase
    /// everything now" leaves none.
    #[test]
    fn the_copies_taken_before_a_migration_go_with_the_window_and_with_erase_everything() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let s = Store::open(&db).unwrap();
        let settings = Settings::load(dir.path());
        let old = migrations::backup_path(&db, 8);
        let new = migrations::backup_path(&db, 9);
        for copy in [&old, &new] {
            std::fs::write(copy, b"a copy").unwrap();
        }
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(SystemTime::now() - DAY * 8)
            .unwrap();

        purge_trash(&s, &settings).unwrap();

        assert!(!old.exists(), "a copy older than the 7-day window was kept");
        assert!(new.exists(), "a copy inside the window was removed");
        forget_everything(&s).unwrap();
        assert!(!new.exists(), "\"Erase everything now\" left a copy of the history");
    }

    /// A launch killed mid-copy — the handover SIGTERMs a successor that has not reported in 20 s,
    /// and the copy before a migration runs before it can — leaves `dibs.db.pre-v<N>.partial`,
    /// as much of the history as the copy had reached. `migrations::backups` reads a version where
    /// the name ends, so it never matched, and the copy survived every erase.
    #[test]
    fn an_unfinished_copy_from_a_killed_migration_goes_with_erase_everything() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let s = Store::open(&db).unwrap();
        let mut partial = migrations::backup_path(&db, 9).into_os_string();
        partial.push(".partial");
        let partial = PathBuf::from(partial);
        std::fs::write(&partial, b"half a copy of the history").unwrap();
        // Not a copy's name: left alone.
        let other = dir.path().join("dibs.db.pre-vnext.partial");
        std::fs::write(&other, b"not ours").unwrap();

        forget_everything(&s).unwrap();

        assert!(!partial.exists(), "\"Erase everything now\" left an unfinished copy of the history");
        assert!(other.exists(), "a file not named as a copy was removed");
        assert!(migrations::usable_backup(&db, migrations::LATEST_VERSION).is_none());
    }

    /// The launch sweep holds what it takes for a week (`clips::ORPHANS_DIR`), and what it takes
    /// is mostly what an erase left: the rows of an erase on quit committed, its unlinks cut short
    /// by a logout. "Erase everything now" left all of it there — the sweep and the copies
    /// before a migration came from two streams, and only the copies were erased — so a history
    /// the user had erased was still on disk for a week.
    #[test]
    fn forgetting_everything_takes_the_files_the_launch_sweep_is_holding() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("dibs.db")).unwrap();
        let held = dir.path().join(clips::ORPHANS_DIR).join("1800000000").join("clip").join("0-public-png.bin");
        std::fs::create_dir_all(held.parent().unwrap()).unwrap();
        std::fs::write(&held, b"an erased screenshot").unwrap();

        forget_everything(&s).unwrap();

        assert!(!held.exists(), "\"Erase everything now\" left an erased clip's file on disk");
        assert!(!dir.path().join(clips::ORPHANS_DIR).exists());
        // And with nothing held, it is not an error.
        forget_everything(&s).unwrap();
    }

    /// Recall's sidecar beside the store (`recall::SEMANTIC_DB`), with a vector in it.
    fn sidecar_with_a_vector(dir: &Path) -> Vec<PathBuf> {
        let index = crate::recall::semantic::SemanticIndex::open(&dir.join(crate::recall::SEMANTIC_DB)).unwrap();
        index.upsert(crate::recall::semantic::ItemKind::Clip, "a-clip", "m", "1", &[1.0, 0.0]).unwrap();
        drop(index);
        sidecar_files(dir)
    }

    fn sidecar_files(dir: &Path) -> Vec<PathBuf> {
        ["", "-wal", "-shm"]
            .iter()
            .map(|suffix| dir.join(format!("{}{suffix}", crate::recall::SEMANTIC_DB)))
            .filter(|p| p.exists())
            .collect()
    }

    /// The vectors of a history are the history's: "Erase everything now" and "Clear history when
    /// Dibs quits" that left `semantic.db` behind left a map of what was copied.
    #[test]
    fn erasing_everything_takes_recall_s_sidecar_too() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("dibs.db")).unwrap();
        insert(&s, &text("text", "words")).unwrap();
        assert!(!sidecar_with_a_vector(dir.path()).is_empty(), "the premise: the sidecar is on disk");
        forget_everything(&s).unwrap();
        assert_eq!(sidecar_files(dir.path()), Vec::<PathBuf>::new(), "the vectors outlived the erase");
    }

    /// The shell's history beside the store, under its own name and a damaged copy's.
    fn shell_history_files(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(crate::shell::store::FILE_NAME))
            .collect()
    }

    #[test]
    fn erasing_everything_takes_the_shell_s_history_too_even_before_the_shell_has_started() {
        // At launch — the erase a logout cut short is finished before the shell is built — and by
        // any erase in a process whose shell never opened `commands.db`: the files are deleted.
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("dibs.db")).unwrap();
        insert(&s, &text("text", "words")).unwrap();
        crate::shell::store::ShellStore::open(dir.path()).unwrap();
        std::fs::write(dir.path().join(format!("{}.damaged-1", crate::shell::store::FILE_NAME)), b"echo old").unwrap();
        assert_eq!(shell_history_files(dir.path()).len(), 2, "the premise: commands.db and a damaged copy");
        forget_everything(&s).unwrap();
        assert_eq!(shell_history_files(dir.path()), Vec::<PathBuf>::new(), "the commands outlived the erase");

        crate::shell::store::ShellStore::open(dir.path()).unwrap();
        std::fs::write(dir.path().join(FORGET_PENDING), format!("{}\nrowid 9\n", clips::now_iso8601())).unwrap();
        finish_pending_forget(&s).unwrap().expect("the marker was there");
        assert_eq!(shell_history_files(dir.path()), Vec::<PathBuf>::new(), "the commands outlived the finished erase");
    }

    /// The folders gone to from the field (`files::places_db`) are a map of where the user has
    /// been: the erase of everything empties an open `places.db` and removes a closed one.
    #[test]
    fn erasing_everything_takes_the_places_the_user_went_to() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("dibs.db")).unwrap();
        insert(&s, &text("text", "words")).unwrap();
        let places = crate::files::places_db::PlacesDb::open(dir.path()).unwrap();
        places.visit(Path::new("/Users/me/Clients"), 1).unwrap();
        forget_everything(&s).unwrap();
        assert!(places.frequent(10, 2).unwrap().is_empty(), "the places outlived the erase");
        drop(places);
        let closed = crate::files::places_db::PlacesDb::open(dir.path()).unwrap();
        closed.visit(Path::new("/Users/me/Clients"), 3).unwrap();
        drop(closed);
        forget_everything(&s).unwrap();
        assert!(!dir.path().join(crate::files::places_db::FILE_NAME).exists(), "places.db outlived the erase");
    }

    #[test]
    fn the_launch_that_finishes_a_quit_erase_takes_the_sidecar_too() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let s = Store::open(&db).unwrap();
        insert(&s, &text("text", "words")).unwrap();
        assert!(!sidecar_with_a_vector(dir.path()).is_empty());
        std::fs::write(dir.path().join(FORGET_PENDING), format!("{}\nrowid 9\n", clips::now_iso8601())).unwrap();
        finish_pending_forget(&s).unwrap().expect("the marker was there");
        assert_eq!(sidecar_files(dir.path()), Vec::<PathBuf>::new(), "the vectors outlived the finished erase");
    }

    /// The files of a history beside the store, under the names `recovery` gives a quarantine.
    fn quarantine_files(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("dibs.db.corrupt-"))
            .collect()
    }

    /// A history moved aside as damaged is the user's history — the banner said where it went —
    /// and "Erase everything now" left it on disk for good, with the screenshots only it names: the
    /// erase looked at the rows and the files they name, and the launch sweep stands down while a
    /// quarantine is there, so nothing ever took them.
    #[test]
    fn erasing_everything_takes_a_history_moved_aside_and_the_files_only_it_names() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let s = Store::open(&db).unwrap();
        let moved = dir.path().join("dibs.db.corrupt-2026-10-20T09:00:00Z");
        for suffix in ["", "-wal", "-shm", "-damaged"] {
            std::fs::write(format!("{}{suffix}", moved.display()), b"the damaged history").unwrap();
        }
        let theirs = blob_dir_for(dir.path(), "01923000-0000-7000-8000-00000000dead").join("0-public-png.bin");
        std::fs::create_dir_all(theirs.parent().unwrap()).unwrap();
        std::fs::write(&theirs, b"a screenshot only the damaged history names").unwrap();
        let (_, mine) = two_flavours(&s, dir.path(), "live", "2026-10-26T10:00:00Z");

        forget_everything(&s).unwrap();

        assert_eq!(quarantine_files(dir.path()), Vec::<PathBuf>::new(), "the moved-aside history outlived the erase");
        assert!(!theirs.exists(), "a screenshot only the moved-aside history names outlived the erase");
        assert!(!theirs.parent().unwrap().exists(), "and its folder");
        assert!(!mine.exists(), "the live clip's file goes with its row");
        assert!(db.exists(), "the store's own database is no quarantine");
        assert_eq!(count(&s).unwrap(), 0);
    }

    #[test]
    fn whole_history_erases_mark_before_store_and_blob_work() {
        let _writes = crate::self_write::serialise_tests();
        let s = store();
        let source = text("erase-source", "the source being erased");
        let source_id = source.id.clone();
        insert(&s, &source).unwrap();
        let clipboard = crate::platform::fake::FakeClipboard::new();
        clipboard.set_text("the user's clipboard");
        let before = crate::platform::Clipboard::change_count(&clipboard);

        std::thread::scope(|scope| {
            // Hold the erase at its first store lock. It must already have published the marker,
            // so a source-bearing copy can answer without waiting for the erase.
            let window = s.window_lock();
            let erase = scope.spawn(|| forget_everything(&s));
            let mut observed = false;
            // A deadline, not a count of yields: under the whole suite's load (the container release gate,
            // 2026-12-07) a count ran out in milliseconds, before the thread or task it waits for was scheduled.
            let give_up_at = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while std::time::Instant::now() < give_up_at {
                if crate::self_write::history_erase_in_progress(&s) {
                    observed = true;
                    break;
                }
                std::thread::yield_now();
            }
            assert!(observed, "the erase reached store work without marking its secrecy span");
            let refused = crate::self_write::write(
                &s,
                &clipboard,
                &[("public.utf8-plain-text".into(), b"copy during erase".to_vec())],
                crate::self_write::WriteProvenance::from_clips(&[source_id]),
            );
            assert_eq!(
                refused,
                Err("Dibs is erasing history. Try again when it finishes.".into())
            );
            assert_eq!(
                crate::platform::Clipboard::change_count(&clipboard),
                before,
                "the refused copy touched the clipboard"
            );
            drop(window);
            erase.join().unwrap().unwrap();
        });
    }

    /// The other half of the same erase: what no row names is taken, and a capture's files are
    /// named by nothing until its row commits. A copy landing during "Erase everything now" — after
    /// the erase chose its rows, before it looked at the files — kept its row and lost its image.
    /// The capture's span is `Store::blob_lock`, and the erase reads the rows under it.
    #[test]
    fn a_copy_whose_row_lands_while_everything_is_erased_keeps_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("dibs.db")).unwrap();
        insert(&s, &text("before", "copied before the erase")).unwrap();
        let id = clips::new_id();
        let file = blob_dir_for(dir.path(), &id).join("0-public-png.bin");

        std::thread::scope(|scope| {
            // The capture: its file first, as `store_flavors` writes it, then its row.
            let capturing = s.blob_lock();
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, vec![7u8; 4096]).unwrap();
            let erase = scope.spawn(|| forget_everything(&s).unwrap());
            // Time for the erase to choose its rows and reach the files, as it would without the lock.
            std::thread::sleep(Duration::from_millis(300));
            insert(
                &s,
                &NewClip {
                    id: id.clone(),
                    kind: ClipKind::Image,
                    hash: "landed during".into(),
                    preview_text: "PNG image 64×64".into(),
                    source: ClipSource { bundle_id: None, app_name: None },
                    meta: serde_json::json!({}),
                    flavors: vec![NewFlavor {
                        uti: "public.png".into(),
                        bytes: FlavorBytes::OnDisk { path: file.clone(), byte_size: 4096 },
                    }],
                    copied_at: clips::now_iso8601(),
                },
            )
            .unwrap();
            drop(capturing);
            erase.join().unwrap();
        });

        assert_eq!(count(&s).unwrap(), 1, "the copy made during the erase is the one clip left");
        assert!(file.exists(), "the erase took the file of a clip still on the list");
    }

    /// The path that made the first test matter. "Clear history when Dibs quits" met damage: the
    /// erase's delete answered `SQLITE_CORRUPT`, which marked the history, so the erase failed and
    /// left its marker. The next launch moved the whole history aside for the damage and opened an
    /// empty one — and the finish erased the empty one's rows, dropped its marker, and said the
    /// history was cleared, with every clip still on disk beside it.
    #[test]
    fn a_quit_erase_that_met_damage_is_finished_on_the_history_the_next_launch_moved_aside() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let shot = {
            let s = Store::open(&db).unwrap();
            insert(&s, &text("text", "the token is MARMALADE-SECRET-7731")).unwrap();
            two_flavours(&s, dir.path(), "shot", "2026-10-26T10:00:00Z").1
        };
        std::fs::write(dir.path().join(FORGET_PENDING), format!("{}\nrowid 2\n", clips::now_iso8601())).unwrap();
        std::fs::write(
            crate::store::integrity::marker_path(&db),
            "2026-10-26T12:00:00Z\na query: database disk image is malformed\n",
        )
        .unwrap();
        let s = crate::store::recovery::open_or_recover(&db).unwrap();
        let moved = PathBuf::from(&s.recovery().expect("the premise: the history was moved aside").quarantined_path);
        assert!(moved.exists() && shot.exists(), "the premise: the history and its file are on disk");

        finish_pending_forget(&s).unwrap().expect("the marker was there");

        assert_eq!(quarantine_files(dir.path()), Vec::<PathBuf>::new(), "the history the quit asked to forget is still on disk");
        assert!(!shot.exists(), "its screenshot too");
        assert!(!dir.path().join(FORGET_PENDING).exists());
        assert_eq!(
            crate::store::recovery::still_kept(s.recovery()),
            None,
            "the banner would say it kept a file that is gone"
        );
    }

    #[test]
    fn a_marker_with_only_a_date_still_erases_by_the_date() {
        // The marker a build before the rowid wrote: the quit's time alone, still honoured.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let s = Store::open(&db).unwrap();
        insert(&s, &text("old", "copied before")).unwrap();
        insert(&s, &NewClip { copied_at: "2026-09-16T10:00:00Z".into(), ..text("new", "copied after") }).unwrap();
        std::fs::write(dir.path().join(FORGET_PENDING), "2026-09-15T10:00:00Z\n").unwrap();

        let finished = finish_pending_forget(&s).unwrap().expect("the marker was there");

        assert_eq!(finished.removed_ids.len(), 1);
        assert_eq!(count(&s).unwrap(), 1);
    }

    #[test]
    fn a_clear_killed_between_its_chunks_is_finished_at_the_next_launch_as_one_batch() {
        // A Clear holds in chunks (`WINDOW_CHUNK`), so an app killed between two commits left
        // the history half-cleared on the next launch, with nothing to say so — and the hidden
        // clips it had found not erased. The launch finishes it under its own stamp: the history
        // is the Clear the user asked for, one ⌘Z puts all of it back, and a copy made while
        // the Clear ran — not in its list — stays.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let marker = dir.path().join(CLEAR_PENDING);
        let (ids, hidden, during) = {
            let s = Store::open(&db).unwrap();
            let ids: Vec<String> =
                (0..10).map(|i| insert(&s, &text(&format!("h{i}"), &format!("clip {i}"))).unwrap().id).collect();
            set_secret(&s, &ids[9], true).unwrap();
            let mut during = String::new();
            // "Clear all", pins included: a hidden clip is pinned, and this Clear must reach it.
            let stopped = clear_in_chunks(&s, false, now(), 3, |gap| match gap {
                1 => {
                    during = insert(&s, &text("during", "copied while the Clear ran")).unwrap().id;
                    Ok(())
                }
                2 => Err(crate::store::StoreError::Io(std::io::Error::other("killed between chunks"))),
                _ => Ok(()),
            });
            assert!(stopped.is_err(), "the premise: the Clear was killed after two chunks");
            assert!(marker.exists(), "nothing records the Clear under way");
            assert_eq!(super::held(&s, "").unwrap().count, 6, "the premise: two chunks held");
            (ids.clone(), ids[9].clone(), during)
        };

        let s = Store::open(&db).unwrap();
        let finished = finish_pending_clear(&s).unwrap().expect("the launch did not finish it");

        assert_eq!(finished.held.len(), 3);
        assert_eq!(finished.erased.removed_ids, vec![hidden.clone()], "the hidden clip was not erased");
        let stamps: HashSet<String> = ids[..9].iter().filter_map(|id| deleted_at(&s, id)).collect();
        assert_eq!(stamps.len(), 1, "the finished Clear is more than one batch: {stamps:?}");
        assert_eq!(live_ids(&s), vec![during.clone()], "the copy made during the Clear was cleared");
        assert!(!marker.exists(), "the marker outlived the Clear");
        assert_eq!(take_clear_notice(&s), Some(4), "the panel has nothing to say");
        assert!(finish_pending_clear(&s).unwrap().is_none(), "a second launch would clear again");
        assert_eq!(back(&s).len(), 9, "one ⌘Z did not put back the whole Clear");
    }

    /// Hold a read snapshot of `db` on a second connection, as another reader would, so the
    /// store's `TRUNCATE` checkpoint cannot empty the log: `Store::scrub` fails busy. The store
    /// waits 100 ms for it rather than its usual five seconds.
    fn hold_a_snapshot(s: &Store, db: &Path) -> rusqlite::Connection {
        s.conn().busy_timeout(Duration::from_millis(100)).unwrap();
        let reader = rusqlite::Connection::open(db).unwrap();
        reader.execute_batch("BEGIN").unwrap();
        let _: i64 = reader.query_row("SELECT COUNT(*) FROM clips", [], |r| r.get(0)).unwrap();
        reader
    }

    #[test]
    fn a_clear_that_fails_in_a_running_app_leaves_nothing_for_the_next_launch_to_clear() {
        // The verifier's probe (round 4): 3,000 clips and a hidden one, "Clear all". Every chunk
        // commits and the hidden clip is erased, then the scrub fails busy — another reader
        // holds a snapshot — and the Clear returns its error with the marker still beside the
        // database. The user ⌘Z's the 3,000 back and copies 10 more; the next launch finished
        // the "interrupted" Clear over all of it, silently: 3,001 held, live 3,010 → 9.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        {
            let s = Store::open(&db).unwrap();
            for i in 0..3_000 {
                insert(&s, &text(&format!("h{i}"), &format!("clip {i}"))).unwrap();
            }
            let hidden = insert(&s, &text("hidden", "a hidden clip")).unwrap().id;
            set_secret(&s, &hidden, true).unwrap();
            let reader = hold_a_snapshot(&s, &db);

            let cleared = clear_history(&s, false, SystemTime::now());

            assert!(cleared.is_err(), "the premise: the scrub failed busy");
            assert_eq!(super::held(&s, "").unwrap().count, 3_000, "the premise: every chunk committed");
            assert!(!dir.path().join(CLEAR_PENDING).exists(), "a failed Clear left its marker");
            reader.execute_batch("COMMIT").unwrap();

            let undone = undo(&s, 7, &EvictionPolicy::UNLIMITED, now()).unwrap();
            assert_eq!(undone.restored_count, 3_000);
            for i in 0..10 {
                insert(&s, &text(&format!("after{i}"), &format!("copied after the undo {i}"))).unwrap();
            }
            assert_eq!(count(&s).unwrap(), 3_010);
        }

        let s = Store::open(&db).unwrap();
        assert!(finish_pending_clear(&s).unwrap().is_none(), "the next launch cleared again");
        assert_eq!(count(&s).unwrap(), 3_010);
        assert_eq!(take_clear_notice(&s), None);
    }

    #[test]
    fn a_clears_marker_goes_once_its_rows_are_done_before_the_scrub() {
        // The same failure under `clear_history`'s own error handling: the batch itself removes
        // the marker once every chunk is in and the hidden clips are erased, so a scrub that
        // fails cannot leave it, whoever handles the error.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let s = Store::open(&db).unwrap();
        for i in 0..5 {
            insert(&s, &text(&format!("h{i}"), "x")).unwrap();
        }
        let hidden = insert(&s, &text("hidden", "a hidden clip")).unwrap().id;
        set_secret(&s, &hidden, true).unwrap();
        let reader = hold_a_snapshot(&s, &db);

        let cleared = clear_in_chunks(&s, false, now(), 2, |_| Ok(()));

        assert!(cleared.is_err(), "the premise: the scrub failed busy");
        assert_eq!(rows_for(&s, &hidden).0, 0, "the premise: the hidden clip was erased");
        assert!(!dir.path().join(CLEAR_PENDING).exists(), "the marker outlived the Clear's rows");
        reader.execute_batch("COMMIT").unwrap();
    }

    #[test]
    fn a_finished_clear_does_not_take_a_clip_copied_after_it_into_a_reused_rowid() {
        // A rowid is not forever: erasing the clip that held the largest one gives the next
        // insert that rowid back, and a launch finishing a Clear bounded by rowid alone would
        // take a clip copied after the Clear began. Bounded by the Clear's start too.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let rowid = |s: &Store, id: &str| -> i64 {
            s.conn().query_row("SELECT rowid FROM clips WHERE id = ?1", [id], |r| r.get(0)).unwrap()
        };
        let later = {
            let s = Store::open(&db).unwrap();
            let ids: Vec<String> =
                (0..6).map(|i| insert(&s, &text(&format!("h{i}"), &format!("clip {i}"))).unwrap().id).collect();
            let last = rowid(&s, &ids[5]);
            let stopped = clear_in_chunks(&s, true, now(), 2, |gap| {
                if gap == 1 {
                    Err(crate::store::StoreError::Io(std::io::Error::other("killed between chunks")))
                } else {
                    Ok(())
                }
            });
            assert!(stopped.is_err(), "the premise: the Clear was killed after one chunk");
            // The clip with the largest rowid goes, and a copy made after the Clear began takes
            // its rowid.
            clips::delete_ids(&s, std::slice::from_ref(&ids[5])).unwrap();
            let after = NewClip { copied_at: "2026-10-01T10:00:00Z".into(), ..text("after", "copied after the Clear") };
            let later = insert(&s, &after).unwrap().id;
            assert_eq!(rowid(&s, &later), last, "the premise: the rowid was reused");
            later
        };

        let s = Store::open(&db).unwrap();
        let finished = finish_pending_clear(&s).unwrap().expect("the marker was there");

        assert_eq!(finished.held.len(), 3, "the three clips of the list the kill left");
        assert!(clips::get(&s, &later).unwrap().is_some(), "a clip copied after the Clear was cleared");
        assert_eq!(take_clear_notice(&s), Some(3));
        assert_eq!(take_clear_notice(&s), None, "the panel would say it twice");
    }

    #[test]
    fn an_ordinary_clear_leaves_no_marker() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("dibs.db")).unwrap();
        for i in 0..5 {
            insert(&s, &text(&format!("h{i}"), "x")).unwrap();
        }
        clips::clear(&s, true).unwrap();
        assert!(!dir.path().join(CLEAR_PENDING).exists());
        assert!(finish_pending_clear(&s).unwrap().is_none());
        assert_eq!(super::held(&s, "").unwrap().count, 5);
    }

    #[test]
    fn an_erase_on_quit_that_finishes_leaves_nothing_for_the_next_launch() {
        // The ordinary quit: the marker comes and goes, and the next launch erases nothing —
        // which matters, because a marker left behind would erase the history of a launch
        // whose user turned the setting off since.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let settings = Settings::load(dir.path());
        settings.set("clipboard.clearHistoryOnQuit", serde_json::json!(true)).unwrap();
        {
            let s = Store::open(&db).unwrap();
            insert(&s, &text("h1", "erased at the quit")).unwrap();
            assert!(matches!(forget_on_quit(&s, &settings, || true).unwrap(), QuitErase::Erased(_)));
        }
        assert!(!dir.path().join(FORGET_PENDING).exists());
        let s = Store::open(&db).unwrap();
        insert(&s, &text("h2", "copied after the next launch")).unwrap();
        assert!(finish_pending_forget(&s).unwrap().is_none());
        assert_eq!(count(&s).unwrap(), 1);
        assert_eq!(take_forget_notice(&s), None);
    }

    #[test]
    fn quitting_twice_erases_once_and_succeeds_twice() {
        // The in-app quit runs `forget_on_quit`, and the exit path that also covers logout and
        // shutdown runs it again; the second call must find nothing and succeed.
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        settings.set("clipboard.clearHistoryOnQuit", serde_json::json!(true)).unwrap();
        let d = on_disk(dir.path(), 50, Sits::InLog);

        let first = forget_on_quit(&d.store, &settings, || true).unwrap();
        let second = forget_on_quit(&d.store, &settings, || true).unwrap();

        let QuitErase::Erased(first) = first else { panic!("{first:?}") };
        assert_eq!(first.removed_ids.len(), 52);
        assert_eq!(second, QuitErase::Erased(EvictionReport::default()));
        gone_from_both(&d, "after quitting twice");
    }

    // ── the erasures re-check the window on the DELETE itself ─────────────────

    #[test]
    fn a_clip_put_back_between_the_purge_choosing_it_and_erasing_it_survives() {
        // The store's lock is released between the purge's SELECT and its DELETE. A ⌘Z in that
        // gap made the clip live, and the bare DELETE then erased it — row and files.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (id, path) = two_flavours(&s, dir.path(), "h1", "2026-09-14T10:00:00Z");
        deleted_ago(&s, &id, 8 * DAY);
        let chosen = vec![id.clone()];
        assert_eq!(back(&s), chosen, "the clip was put back");

        let report = clips::erase_held_before(&s, &chosen, &expiry_cutoff(now(), 7)).unwrap();

        assert!(report.removed_ids.is_empty(), "a live clip was erased: {report:?}");
        assert_eq!(rows_for(&s, &id), (1, 2));
        assert!(path.exists());
    }

    #[test]
    fn erasing_the_deleted_items_now_takes_every_held_clip_and_no_live_one() {
        // Settings' "Erase N deleted items (X MB) now". The summary is what the row names, so
        // it is checked before (it counts the blob) and after (nothing left).
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (old, path) = two_flavours(&s, dir.path(), "h1", "2026-09-14T10:00:00Z");
        let recent = insert(&s, &text("h2", "recent")).unwrap().id;
        let live = insert(&s, &text("h3", "live")).unwrap().id;
        deleted_ago(&s, &old, 6 * DAY);
        clips::delete(&s, &recent).unwrap();
        // The bytes as the byte budget costs a clip (`store::cost`) — the blob and each clip's
        // rows (it was the flavours, 7 + 4096 + 6).
        let summary = held(&s, "").unwrap();
        assert_eq!(summary.count, 2);
        assert_eq!(summary.bytes, cost_of(&s, &old) + cost_of(&s, &recent));
        assert_eq!(held(&s, &expiry_cutoff(now(), 7)).unwrap(), summary, "both inside the window");

        let report = erase_window(&s).unwrap();

        assert_eq!(report.removed_ids.len(), 2);
        assert_eq!(held(&s, "").unwrap(), Held::default());
        assert!(!path.exists(), "the held clip's blob is still on disk");
        assert!(clips::get(&s, &live).unwrap().is_some(), "a live clip was erased");
    }

    #[test]
    fn erasing_the_deleted_items_now_takes_deleted_boards_and_snippets_too() {
        // Final hunt 040 #5: Settings' "Erase deleted items now" erased only clips. A deleted
        // snippet keeps its body in the window — "hunter2" — and a deleted board its name, so after
        // the erase they were still on disk for the rest of the window while Storage said
        // "Nothing deleted is being kept". They are counted with the window and erased with it.
        let s = store();
        let snippet = crate::store::snippets::create(&s, "pw", "hunter2").unwrap();
        crate::store::snippets::delete(&s, &snippet.id, now()).unwrap();
        let board = crate::store::boards::create(&s, "Acme launch").unwrap();
        crate::store::boards::delete(&s, &board.id, now()).unwrap();
        let live_board = crate::store::boards::create(&s, "Kept").unwrap();
        let live_snippet = crate::store::snippets::create(&s, "sig", "Best").unwrap();

        let summary = held(&s, &expiry_cutoff(now(), 7)).unwrap();
        assert_eq!((summary.count, summary.boards, summary.snippets), (0, 1, 1), "counted with the window");
        assert_eq!(held(&s, "").unwrap(), summary);

        erase_window(&s).unwrap();

        let rows = |sql: &str| s.conn().query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(rows("SELECT COUNT(*) FROM snippets WHERE deleted_at IS NOT NULL"), 0);
        assert_eq!(rows("SELECT COUNT(*) FROM snippets WHERE body LIKE '%hunter2%'"), 0, "the body is still in the table");
        assert_eq!(rows("SELECT COUNT(*) FROM boards WHERE deleted_at IS NOT NULL"), 0);
        assert!(crate::store::boards::undo_delete(&s).is_err(), "⌘Z still reached an erased board");
        assert!(crate::store::snippets::undo_delete(&s).is_err(), "⌘Z still reached an erased snippet");
        assert_eq!(held(&s, "").unwrap(), Held::default());
        assert!(crate::store::boards::list(&s).unwrap().iter().any(|b| b.id == live_board.id), "a live board was erased");
        assert!(crate::store::snippets::get(&s, &live_snippet.id).unwrap().is_some(), "a live snippet was erased");
    }

    #[test]
    fn the_count_of_deleted_items_leaves_out_what_has_outlived_its_window() {
        // A clip past its last day is gone in every sense the user was told, whether or not
        // the hourly purge has reached it; counting it advertised a ⌘Z that cannot answer.
        let s = store();
        let old = insert(&s, &text("h1", "old")).unwrap().id;
        let recent = insert(&s, &text("h2", "recent")).unwrap().id;
        deleted_ago(&s, &old, 8 * DAY);
        deleted_ago(&s, &recent, DAY);

        let cutoff = expiry_cutoff(now(), 7);

        assert_eq!(held(&s, &cutoff).unwrap().count, 1);
        assert_eq!(held(&s, "").unwrap().count, 2, "every held row, for an erase's report");
    }

    // ── criterion 8: the quit door ─────────────────────────────────────────────

    #[test]
    fn quitting_forgets_everything_only_when_the_setting_says_so() {
        // DIBS-115's promise, now kept: "Clear history when Dibs quits — pinned items are
        // removed too". Off, a quit keeps everything — the default, and the case that must not
        // regress into wiping a history on every quit.
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        let s = store();
        let pinned = insert(&s, &text("h1", "pinned")).unwrap().id;
        clips::set_pinned(&s, &pinned, true).unwrap();
        let held_one = insert(&s, &text("h2", "held")).unwrap().id;
        clips::delete(&s, &held_one).unwrap();

        // Off: nothing touched, and capture is not even paused — an ordinary quit waits for
        // nothing.
        let settled = std::cell::Cell::new(false);
        assert_eq!(forget_on_quit(&s, &settings, || settled.replace(true) || true).unwrap(), QuitErase::Off);
        assert!(!settled.get(), "an ordinary quit paused capture");
        assert_eq!(rows_for(&s, &pinned).0, 1);
        assert_eq!(held(&s, "").unwrap().count, 1);

        settings.set("clipboard.clearHistoryOnQuit", serde_json::json!(true)).unwrap();
        let QuitErase::Erased(report) = forget_on_quit(&s, &settings, || true).unwrap() else {
            panic!("the setting is on and capture settled");
        };

        assert_eq!(report.removed_ids.len(), 2);
        let left: i64 = s.conn().query_row("SELECT COUNT(*) FROM clips", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn a_quit_whose_capture_would_not_settle_erases_nothing() {
        // The settle gives up after two seconds. Erasing anyway let a capture still running
        // write its clip after the erase — the one clip that outlived "clear on quit". Nothing
        // is erased, and the caller refuses the quit with this as the reason.
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        settings.set("clipboard.clearHistoryOnQuit", serde_json::json!(true)).unwrap();
        let s = store();
        let id = insert(&s, &text("h1", "still here")).unwrap().id;

        let outcome = forget_on_quit(&s, &settings, || false).unwrap();

        assert_eq!(outcome, QuitErase::CaptureStillRunning);
        assert_eq!(rows_for(&s, &id).0, 1, "an unsettled quit erased the history anyway");
    }

    // ── criterion 5, the Rust half: the window cannot be zero ──────────────────

    #[test]
    fn the_window_cannot_be_set_to_zero_and_a_zero_on_disk_reads_as_one_day() {
        // Zero means forever on the three neighbouring `clipboard.*` ints. Here forever would
        // mean the bytes are never released, so the floor is the assertion — a later author
        // who lowers `min` to 0 "for consistency" fails this rather than shipping a window that
        // never empties.
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        assert_eq!(keep_days(&settings), 7, "the shipped default");
        assert!(settings.set(KEEP_DAYS_KEY, serde_json::json!(0)).is_err(), "0 was accepted");

        std::fs::write(dir.path().join("settings.json"), r#"{"clipboard.keepDeletedForDays": 0}"#)
            .unwrap();
        assert_eq!(keep_days(&Settings::load(dir.path())), 1, "a hand-edited 0 was honoured");
        std::fs::write(
            dir.path().join("settings.json"),
            r#"{"clipboard.keepDeletedForDays": 999999}"#,
        )
        .unwrap();
        assert_eq!(keep_days(&Settings::load(dir.path())), 3650);
    }

    #[test]
    fn only_a_hidden_clip_skips_the_window() {
        assert!(held_in_window(false));
        assert!(!held_in_window(true));
    }
}
