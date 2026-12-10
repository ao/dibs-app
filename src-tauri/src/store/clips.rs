//! Clip persistence and eviction — spec §7.1 step 8, §15.5 items 1–3.
//!
//! Eviction is the reason this module is more than a set of INSERT statements.
//! Maccy's second-loudest complaint (40 👍 on #384, corroborated on Hacker News)
//! is a **10 GB database and ~1 GB of resident memory**, with "old entries
//! aren't purged properly". That is three separate missing budgets, and Dibs
//! enforces all three:
//!
//! | Budget | Setting | `0` means |
//! |---|---|---|
//! | item count | `clipboard.historySize` | unlimited |
//! | total bytes | `clipboard.maxTotalBytes` (2 GiB) | unlimited |
//! | age | `clipboard.purgeAfterDays` | never |
//!
//! **Pinned clips are exempt from all three** (spec §15.5.3). A pin is the
//! user saying "keep this"; an eviction policy that can delete it is a bug
//! report about lost data.
//!
//! **So is the clip a capture has just stored, until the next capture**
//! ([`evict_sparing`], `TKT-057`) — from that capture's pass, and from every pass
//! after it until another copy is stored: the drain's, which a capture's pass gives
//! way to (so the eviction that would have spared the copy is the drain's to run),
//! and `evict_at`'s, which ⌘Z runs. Not a second kind of pin: the next capture's
//! passes may take it like any other clip. It exists because the count and byte
//! phases rank by timestamp, and a clip stamped while the clock was ahead would
//! otherwise outrank the copy the user has just made. A copy that could not fit even
//! with every unpinned clip gone never reaches this module — `capture::limits`
//! refuses it up front and says so — so the exemption can leave the history over
//! budget only by what pins already hold, or by a budget lowered under the copy
//! since, until the next copy.
//!
//! That exemption is why [`set_label`] and [`set_alias`] pin as well as name: a
//! clip the user took the trouble to call "prod token" is a clip they have said
//! "keep this" about, and one that could still be evicted would be the same bug
//! report wearing a different hat.
//!
//! The other half of the fix is that erasing a clip erases its **on-disk
//! blobs**. `ON DELETE CASCADE` covers `clip_flavors` rows and nothing else, so
//! a row-only delete is exactly how a database shrinks while the disk keeps
//! growing. Every erasure in this module goes through [`delete_ids`], and
//! [`sweep_at_launch`] catches whatever a crash between write and insert left
//! behind — moving it aside for a week, and only for a store that owns the files.
//!
//! **A user's delete is not an erasure, for a named number of days.** ⌥⌫ and
//! Clear move a clip into the delete window (`store::trash`, DIBS-M55): the row
//! stays with `deleted_at` set, its files stay on disk, and ⌘Z puts it back.
//! The window's own purge is what erases it, through [`delete_ids`] like every
//! other erasure, so the disk still shrinks — later, on a schedule the user set,
//! rather than never. Every reader of the list below asks for
//! `deleted_at IS NULL`; eviction never holds anything (see `store::trash` for
//! the table of which removals are held).
//!
//! **So does every writer that takes an id, and every read of a clip's text.**
//! A surface can still hold a held clip's id after its row left the list — a
//! stack, the ⌘K overlay. Through a bare `WHERE id = ?1`, a rename or a pin
//! would change a clip the user cannot see and then answer "not there" (the
//! read-back is [`get`]); `set_secret` would put a *hidden* clip in the window,
//! which is the one thing the window exists never to hold; and a stack's Join
//! would paste the text of a clip the user deleted.

use super::boards::on_a_board;
use super::{Result, Store, StoreError};
use crate::contracts::{Clip, ClipFlavor, ClipKind, ClipSource};
use crate::settings::Settings;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Condvar;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A clip about to be inserted.
///
/// Separate from [`Clip`] because the caller does not get to choose
/// `copy_count` or `pinned` — those are owned by this module's invariants — and
/// because flavors arrive as bytes-or-path rather than as the `inline` flag
/// they become.
///
/// `id` is supplied rather than generated here: the capture pipeline needs the
/// id *before* the insert, to name the directory it streams large blobs into.
///
/// `Debug` is hand-written below: this is a clip, and it prints lengths, not content.
#[derive(Clone)]
pub struct NewClip {
    /// From [`new_id`]. uuidv7, so id order matches insertion order.
    pub id: String,
    pub kind: ClipKind,
    /// sha256 hex of the primary flavor. `UNIQUE` in the schema — the dedupe
    /// key (spec §7.1 step 5).
    pub hash: String,
    pub preview_text: String,
    pub source: ClipSource,
    pub meta: Value,
    pub flavors: Vec<NewFlavor>,
    /// ISO 8601 UTC. Becomes both `first_copied_at` and `last_copied_at`.
    /// Injected rather than read from the clock so eviction ordering is
    /// testable without sleeping.
    pub copied_at: String,
}

/// One flavor of a clip about to be inserted. Paired with [`FlavorBytes`] rather
/// than carrying an `inline` flag, so "where do the bytes live" is answered once,
/// by the code that put them there.
#[derive(Debug, Clone)]
pub struct NewFlavor {
    pub uti: String,
    pub bytes: FlavorBytes,
}

/// Where a flavor's bytes live.
///
/// The choice is the caller's because it depends on
/// [`INLINE_BLOB_MAX_BYTES`](crate::contracts::INLINE_BLOB_MAX_BYTES) and on
/// having somewhere to write — but the *consequence* is this module's, since it
/// is what makes deletion have to touch the filesystem.
///
/// `Debug` is hand-written below, for the same reason as [`NewClip`]'s.
#[derive(Clone)]
pub enum FlavorBytes {
    /// Small enough to live in SQLite.
    Inline(Vec<u8>),
    /// Already written to `path`. Deleting the clip deletes this file.
    OnDisk { path: PathBuf, byte_size: u64 },
}

/// Lengths, never content — AGENTS.md §1.4, and the reason `ActionContext`'s `Debug` is
/// hand-written. A `{:?}` of a clip on its way in is one edit away in any log line, and an
/// `unwrap()` on an error carrying one prints it into a panic message: the derived form printed
/// `preview_text` whole and every inline byte in decimal, which no quote-based redaction sees.
/// `meta` is shown by its keys alone, because its values can be the clip's (a link's title).
impl fmt::Debug for NewClip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let meta_keys: Vec<&str> = self
            .meta
            .as_object()
            .map(|object| object.keys().map(String::as_str).collect())
            .unwrap_or_default();
        f.debug_struct("NewClip")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("hash", &self.hash)
            .field("preview_text", &format_args!("<{} bytes>", self.preview_text.len()))
            .field("source", &self.source)
            .field("meta_keys", &meta_keys)
            .field("flavors", &self.flavors)
            .field("copied_at", &self.copied_at)
            .finish()
    }
}

impl fmt::Debug for FlavorBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FlavorBytes::Inline(bytes) => f
                .debug_tuple("Inline")
                .field(&format_args!("<{} bytes>", bytes.len()))
                .finish(),
            // A blob path is named by hash, not by content, and it is what a bug report needs.
            FlavorBytes::OnDisk { path, byte_size } => f
                .debug_struct("OnDisk")
                .field("path", path)
                .field("byte_size", byte_size)
                .finish(),
        }
    }
}

impl FlavorBytes {
    pub fn byte_size(&self) -> u64 {
        match self {
            FlavorBytes::Inline(b) => b.len() as u64,
            FlavorBytes::OnDisk { byte_size, .. } => *byte_size,
        }
    }
}

/// A time-sortable clip id. uuidv7 embeds a millisecond timestamp, so `ORDER BY
/// id` agrees with insertion order — which is what lets eviction break ties
/// between clips stored in the same second without a higher-resolution column.
pub fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// Insert a clip and its flavors — spec §7.1 step 8.
///
/// One transaction, so a clip never exists without its flavors: a row whose
/// flavors failed to insert is a clip the user can see and cannot paste. The
/// search index is written in that same transaction, for the same reason — a clip
/// whose row committed and whose index entry did not is a clip nobody can find,
/// and nothing would ever notice.
///
/// Deletion from the index is a trigger (`migrations.rs`), but insertion cannot
/// be: the text being indexed is the **full** plain text, which lives in
/// `clip_flavors` (and, over `INLINE_BLOB_MAX_BYTES`, in a file), so there is no
/// column on `clips` for a trigger to read. See [`searchable_text`].
pub fn insert(store: &Store, new: &NewClip) -> Result<Clip> {
    // The index's body before the row, because the row carries the clip's cost and the
    // body is part of it (`store::cost`). Read outside the lock: for a text in a file it
    // is a read of the file's head.
    let body = super::search::prepare(&searchable_text(new));
    let meta_json = new.meta.to_string();
    let cost = super::cost::clip(
        new.preview_text.len() as u64,
        meta_json.len() as u64,
        new.flavors.iter().map(|f| {
            super::cost::flavor(f.bytes.byte_size(), matches!(f.bytes, FlavorBytes::OnDisk { .. }))
        }),
        body.len() as u64,
    );

    let mut guard = store.conn();
    let tx = guard.transaction()?;

    tx.execute(
        "INSERT INTO clips (id, kind, hash, preview_text, source_bundle_id, source_name,
                            first_copied_at, last_copied_at, copy_count, pinned, pin_alias,
                            meta_json, cost)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, 1, 0, NULL, ?8, ?9)",
        params![
            new.id,
            new.kind.as_str(),
            new.hash,
            new.preview_text,
            new.source.bundle_id,
            new.source.app_name,
            new.copied_at,
            meta_json,
            cost as i64,
        ],
    )?;

    // Read here, before the flavor inserts move it: `last_insert_rowid` is
    // per-connection, not per-table, so taking it after the loop would index the
    // clip's text against a `clip_flavors` rowid — and `clip_flavors` has no
    // rowid the search join could ever match, so the clip would simply be
    // unfindable.
    let rowid = tx.last_insert_rowid();

    for flavor in &new.flavors {
        let (inline, path) = match &flavor.bytes {
            FlavorBytes::Inline(bytes) => (Some(bytes.as_slice()), None),
            FlavorBytes::OnDisk { path, .. } => (None, Some(path.to_string_lossy().into_owned())),
        };
        tx.execute(
            "INSERT INTO clip_flavors (clip_id, uti, inline_blob, file_path, byte_size)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                new.id,
                flavor.uti,
                inline,
                path,
                flavor.bytes.byte_size() as i64
            ],
        )?;
    }

    super::search::index_prepared(&tx, rowid, &body)?;

    tx.commit()?;

    Ok(Clip {
        id: new.id.clone(),
        kind: new.kind,
        hash: new.hash.clone(),
        preview_text: new.preview_text.clone(),
        flavors: new
            .flavors
            .iter()
            .map(|f| ClipFlavor {
                uti: f.uti.clone(),
                byte_size: f.bytes.byte_size(),
                inline: matches!(f.bytes, FlavorBytes::Inline(_)),
            })
            .collect(),
        source: new.source.clone(),
        first_copied_at: new.copied_at.clone(),
        last_copied_at: new.copied_at.clone(),
        copy_count: 1,
        pinned: false,
        pin_alias: None,
        meta: new.meta.clone(),
    })
}

/// What a clip about to be inserted contributes to the search index.
///
/// The **full** plain text where there is one, not `preview_text`: the preview is
/// truncated at `PREVIEW_TEXT_MAX_BYTES`, and indexing a truncation is what made a
/// word 5 KiB into a document unfindable. `search::index` applies its own, much
/// larger cap.
///
/// Falls back to the preview for a clip with no text flavour, which is not a
/// degradation but the only searchable thing such a clip has: an image's
/// synthesized "PNG image 800×600" is what makes it findable at all
/// (`capture::pipeline::preview_text`).
///
/// A flavour that lives on disk is read here. A read that fails costs this clip
/// its depth of search — it is still findable by its preview — rather than costing
/// the capture, because a clip that failed to store is worse than one that is
/// harder to find.
///
/// A clip that arrives **already** marked secret contributes its preview only. The
/// capture pipeline never produces one, so this branch is insurance rather than a
/// live path — but the `clip_search_secret` trigger only fires on `UPDATE`, so an
/// insert is the one door it does not cover, and M4's sync merge will eventually
/// walk through it carrying rows that were hidden on another machine.
fn searchable_text(new: &NewClip) -> String {
    let meta_json = new.meta.to_string();
    // Read only when the contents may be indexed: a hidden clip's file is not opened.
    let text = || {
        new.flavors
            .iter()
            .find(|f| f.uti == crate::capture::classify::UTI_TEXT)
            .and_then(|flavor| match &flavor.bytes {
                // Lossy, exactly as `plain_text` and the capture pipeline decode it:
                // three spellings of the same bytes would make a clip findable by text
                // it does not appear to contain.
                FlavorBytes::Inline(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
                FlavorBytes::OnDisk { path, .. } => match read_head(path) {
                    Ok(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
                    Err(e) => {
                        tracing::warn!("could not read {} to index it: {e}", path.display());
                        None
                    }
                },
            })
    };
    searchable_text_of(&meta_json, text, &new.preview_text)
}

/// [`searchable_text`] from its parts — the text, decoded, only asked for when the contents
/// may be indexed — so the capture pipeline can predict a copy's index body, and with it its
/// cost, before writing any file ([`predicted_cost`]).
fn searchable_text_of(
    meta_json: &str,
    text: impl FnOnce() -> Option<String>,
    preview_text: &str,
) -> String {
    // `pin_alias` is always NULL on insert (`insert`'s statement binds it so), so
    // there is no alias to consider here — only a name a caller supplied in `meta`.
    let label = search_label(meta_json, None);

    if !may_index_contents(meta_json) {
        return super::search::indexed_body(label.as_deref(), "");
    }

    let text = text().filter(|text| !text.trim().is_empty());
    let body = crate::recall::with_ocr_text(text.unwrap_or_else(|| preview_text.to_owned()), meta_json);

    super::search::indexed_body(label.as_deref(), &body)
}

/// What [`insert`] will store as the cost of a clip built from these parts (`store::cost`) —
/// for `capture`, which must know whether a copy fits the byte budget's room before it writes
/// a file for it (`TKT-057`).
///
/// `flavors` are each type's bytes in memory; a flavour of [`INLINE_BLOB_MAX_BYTES`] or more
/// will be written to a file, which is `capture::pipeline::store_flavors`' rule. The text is
/// decoded from the same head of the bytes [`insert`] reads back from a file, so the body, and
/// so the cost, is the one [`insert`] computes: `a_copy_costs_what_the_pipeline_predicted`
/// holds the two to the byte.
///
/// [`INLINE_BLOB_MAX_BYTES`]: crate::contracts::INLINE_BLOB_MAX_BYTES
pub fn predicted_cost(preview_text: &str, meta: &Value, flavors: &[(String, Vec<u8>)]) -> u64 {
    let meta_json = meta.to_string();
    let text = flavors
        .iter()
        .find(|(uti, _)| uti == crate::capture::classify::UTI_TEXT)
        .map(|(_, bytes)| bytes.as_slice());
    super::cost::clip(
        preview_text.len() as u64,
        meta_json.len() as u64,
        flavors.iter().map(|(_, bytes)| {
            let size = bytes.len() as u64;
            super::cost::flavor(size, size >= crate::contracts::INLINE_BLOB_MAX_BYTES)
        }),
        index_body_len(&meta_json, text, preview_text),
    )
}

/// The length of the body [`insert`] would index for a clip with this metadata, plain text and
/// preview — what its cost charges for its index entry (`store::cost::index`).
///
/// The text is decoded from the same head of its bytes [`insert`] reads back from a file, so
/// the body is the one [`insert`] stores whether the text ends up in a row or a file.
pub fn index_body_len(meta_json: &str, text: Option<&[u8]>, preview_text: &str) -> u64 {
    let text = || {
        text.map(|bytes| {
            let head = &bytes[..bytes.len().min(super::search::SEARCH_TEXT_MAX_BYTES + 4)];
            String::from_utf8_lossy(head).into_owned()
        })
    };
    super::search::prepare(&searchable_text_of(meta_json, text, preview_text)).len() as u64
}

/// As much of `path` as the index could possibly want, and no more.
///
/// This runs inside the insert transaction on the capture path, so reading a 50 MB
/// log into memory to throw away all but the first 128 KiB of it would be a
/// clipboard poller that stalls on the clip *least* likely to be searched. The four
/// extra bytes are what makes the truncation clean: a cut at exactly the cap can
/// land inside a multi-byte character, and reading past it means the replacement
/// character `from_utf8_lossy` leaves behind falls beyond the cap and is trimmed off
/// again by `search::index`.
fn read_head(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(super::search::SEARCH_TEXT_MAX_BYTES as u64 + 4)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// A captioned image stored before its picture joined its identity — under its caption's hash
/// alone — found by that hash **and** the same picture, re-keyed under `hash`, and bumped as a
/// re-copy is if it is on the list: one transaction. `Some` only for that bump.
///
/// Why a capture needs it (`capture::pipeline`'s `Identity::legacy`): missed, a re-copy of such
/// an image was a new row, so a hidden one came back unhidden and unpinned, with its thumbnail
/// and caption on screen, and a named one lost its name, its count and its place in the delete
/// window. A caption's hash is also any text clip's with those words, so the row must be an
/// image whose `image_uti` flavour is `image`, byte for byte. A clip in the delete window is
/// re-keyed and left there — the capture's revive brings it back by the new key — and a row
/// already holding the new key (a clip in the window, say) leaves the old one as it is rather
/// than break `hash`'s uniqueness.
pub fn adopt_captioned_image(
    store: &Store,
    caption_hash: &str,
    hash: &str,
    image_uti: &str,
    image: &[u8],
    at: &str,
) -> Result<Option<Clip>> {
    let Some(id) = captioned_image_under(store, caption_hash, image_uti, image)? else {
        return Ok(None);
    };

    let live = {
        let mut guard = store.conn();
        let tx = guard.transaction()?;
        let rekeyed = tx.execute(
            "UPDATE clips SET hash = ?2
              WHERE id = ?1 AND hash = ?3 AND NOT EXISTS (SELECT 1 FROM clips WHERE hash = ?2)",
            params![id, hash, caption_hash],
        )?;
        if rekeyed == 0 {
            return Ok(None);
        }
        let live = tx.execute(
            "UPDATE clips SET copy_count = copy_count + 1, last_copied_at = ?2
              WHERE id = ?1 AND deleted_at IS NULL",
            params![id, at],
        )? > 0;
        tx.commit()?;
        live
    };
    if live {
        get(store, &id)
    } else {
        Ok(None)
    }
}

/// The clip [`adopt_captioned_image`] would adopt — a captioned image under `caption_hash` whose
/// `image_uti` flavour is `image`, byte for byte, on the list or in the delete window — found and
/// changed in nothing. An import asks this rather than adopting (`capture::record_import`): what
/// it brings must find the row that already holds it, or the picture comes in twice, and an import
/// re-keys and bumps nothing that was here.
pub fn captioned_image_under(
    store: &Store,
    caption_hash: &str,
    image_uti: &str,
    image: &[u8],
) -> Result<Option<String>> {
    // Candidates by size first, under the lock; their bytes compared outside it, because one
    // may be a file of many megabytes and capture is not the only thing waiting on the store.
    let candidates: Vec<(String, Option<Vec<u8>>, Option<String>)> = {
        let conn = store.conn();
        let mut stmt = conn.prepare(
            "SELECT c.id, f.inline_blob, f.file_path FROM clips c
               JOIN clip_flavors f ON f.clip_id = c.id
              WHERE c.hash = ?1 AND c.kind = ?2 AND f.uti = ?3 AND f.byte_size = ?4",
        )?;
        let rows = stmt.query_map(
            params![caption_hash, ClipKind::Image.as_str(), image_uti, image.len() as i64],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    Ok(candidates.into_iter().find_map(|(id, inline, path)| {
        let same = match (inline, path) {
            (Some(bytes), _) => bytes == image,
            (None, Some(path)) => std::fs::read(path).is_ok_and(|bytes| bytes == image),
            (None, None) => false,
        };
        same.then_some(id)
    }))
}

/// The dedupe lookup — spec §7.1 step 5.
pub fn find_by_hash(store: &Store, hash: &str) -> Result<Option<Clip>> {
    let conn = store.conn();
    // Live clips only. A copy of bytes whose clip is in the delete window is
    // `trash::revive`'s case, not a dedupe of a row the user cannot see.
    let mut stmt = conn.prepare(&format!(
        "SELECT {CLIP_COLUMNS} FROM clips c WHERE c.hash = ?1 AND c.deleted_at IS NULL"
    ))?;
    let mut rows = stmt.query([hash])?;
    match rows.next()? {
        Some(row) => {
            let mut clip = row_to_clip(row)?;
            clip.flavors = load_flavors(&conn, &clip.id)?;
            Ok(Some(clip))
        }
        None => Ok(None),
    }
}

/// The stored fields needed to decide whether Ask may read a clip.
///
/// This deliberately carries no preview, hash, timestamps, or flavor rows. Ask
/// follow-ups can cite several clips, and their privacy check must not turn into a
/// full-record load for each one on its way to the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SecrecyFlags {
    pub id: String,
    pub hidden: bool,
    pub source_bundle_id: Option<String>,
    pub marked_concealed: bool,
    pub derived_uncertain: bool,
    pub derived_apps: Vec<String>,
    pub metadata_unreadable: bool,
}

impl SecrecyFlags {
    pub fn uncertain(&self) -> bool {
        crate::capture::secrecy::fields_are_uncertain(
            self.source_bundle_id.as_deref(),
            self.marked_concealed,
            self.derived_uncertain,
            self.derived_apps.iter().map(String::as_str),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedSecrecy {
    hidden: bool,
    marked_concealed: bool,
    derived_uncertain: bool,
    derived_apps: Vec<String>,
    malformed: bool,
}

fn secrecy_bool(meta: &serde_json::Map<String, Value>, key: &str, malformed: &mut bool) -> bool {
    match meta.get(key) {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            *malformed = true;
            false
        }
    }
}

/// Interpret the fields that decide whether clip content may leave its row.
///
/// Optional keys are absent on ordinary clips. A present key with the wrong type, a non-object
/// document, or unreadable JSON is different: HIDE-CONTRACT §3 says uncertainty is hidden, because
/// the opposite answer would expose flavor bytes solely because their privacy metadata was damaged.
fn secrecy_from_value(meta: Option<&Value>) -> ParsedSecrecy {
    let Some(Value::Object(meta)) = meta else {
        return ParsedSecrecy {
            hidden: true,
            marked_concealed: false,
            derived_uncertain: false,
            derived_apps: Vec::new(),
            malformed: true,
        };
    };

    let mut malformed = false;
    let secret = secrecy_bool(meta, META_SECRET_KEY, &mut malformed);
    let marked_concealed = secrecy_bool(
        meta,
        crate::capture::secrecy::META_MARKED_CONCEALED,
        &mut malformed,
    );
    let derived_uncertain = secrecy_bool(
        meta,
        crate::sync::derived::META_DERIVED_UNCERTAIN,
        &mut malformed,
    );
    let derived_apps = match meta.get(crate::sync::derived::META_DERIVED_APPS) {
        None => Vec::new(),
        Some(Value::Array(values)) => {
            let apps: Option<Vec<String>> = values
                .iter()
                .map(|value| value.as_str().map(str::to_owned))
                .collect();
            match apps {
                Some(apps) => apps,
                None => {
                    malformed = true;
                    Vec::new()
                }
            }
        }
        Some(_) => {
            malformed = true;
            Vec::new()
        }
    };

    ParsedSecrecy {
        hidden: secret || malformed,
        marked_concealed,
        derived_uncertain,
        derived_apps,
        malformed,
    }
}

fn secrecy_from_json(meta_json: &str) -> ParsedSecrecy {
    let meta = serde_json::from_str::<Value>(meta_json).ok();
    secrecy_from_value(meta.as_ref())
}

/// One live clip's secrecy flags, without its clip or flavor payload.
pub(crate) fn secrecy_flags(store: &Store, id: &str) -> Result<Option<SecrecyFlags>> {
    secrecy_flags_on(&store.conn(), id)
}

/// [`secrecy_flags`] while the caller keeps the store's connection lock. The send gate checks all
/// sources and registers them before dropping this same guard, so a concurrent hide must occur
/// wholly before the check or wholly after registration.
pub(crate) fn secrecy_flags_on(conn: &rusqlite::Connection, id: &str) -> Result<Option<SecrecyFlags>> {
    conn.query_row(
        "SELECT id, source_bundle_id, meta_json
           FROM clips
          WHERE id = ?1 AND deleted_at IS NULL",
        [id],
        |row| {
            let parsed = secrecy_from_json(&row.get::<_, String>(2)?);
            Ok(SecrecyFlags {
                id: row.get(0)?,
                source_bundle_id: row.get(1)?,
                hidden: parsed.hidden,
                marked_concealed: parsed.marked_concealed,
                derived_uncertain: parsed.derived_uncertain,
                derived_apps: parsed.derived_apps,
                metadata_unreadable: parsed.malformed,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

/// One clip by id, flavors included.
///
/// `Ok(None)` for a clip that is not there, rather than an error: by the time
/// the UI asks, eviction may legitimately have removed it, and that is not a
/// failure anyone needs to handle.
///
/// A clip in the delete window is "not there" too: it is off the list, so it
/// must not be pasted, acted on or sent to Ask by an id a surface still held.
pub fn get(store: &Store, id: &str) -> Result<Option<Clip>> {
    let conn = store.conn();
    let mut stmt = conn.prepare(&format!(
        "SELECT {CLIP_COLUMNS} FROM clips c WHERE c.id = ?1 AND c.deleted_at IS NULL"
    ))?;
    let mut rows = stmt.query([id])?;
    match rows.next()? {
        Some(row) => {
            let mut clip = row_to_clip(row)?;
            clip.flavors = load_flavors(&conn, &clip.id)?;
            Ok(Some(clip))
        }
        None => Ok(None),
    }
}

/// A clip's **full** plain-text content, reassembled from wherever it lives.
///
/// Actions need this and nothing else will do. `preview_text` is a truncation,
/// so hashing or reformatting it produces a confidently wrong answer — a
/// SHA-256 of the first 4 KiB is indistinguishable from a correct hash, and
/// pretty-printing a cut-off JSON document fails on valid input. `actions` has a
/// test named for exactly that trap.
///
/// Flavours are stored either inline or as a file, and which one depends on the
/// clip's size at capture time (`INLINE_BLOB_MAX_BYTES`), so a caller must handle
/// both. That branch is the reason this is a function rather than three lines at
/// each call site: `paste_clip` inlined it, and the second caller would have
/// inlined it differently.
///
/// `Ok(None)` for a clip with no text flavour — an image-only clip is not an
/// error, it simply has nothing a text action can operate on. `file_path` is
/// stored absolute, so no blob root is needed.
pub fn plain_text(store: &Store, id: &str) -> Result<Option<String>> {
    let conn = store.conn();
    // Live clips only: a held clip has no text to act on, for `get`'s reason.
    // `plain_text_head_on` stays unguarded because the index is the one reader that
    // must see a held clip — a restore is findable again without a reindex.
    let live: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM clips WHERE id = ?1 AND deleted_at IS NULL)",
        [id],
        |r| r.get(0),
    )?;
    if !live {
        return Ok(None);
    }
    plain_text_on(&conn, id)
}

/// [`plain_text`] while a caller holds the history lock across a decision that must not race a
/// hide. The caller has already established that the row is live.
pub(crate) fn plain_text_on(conn: &Connection, id: &str) -> Result<Option<String>> {
    text_on(conn, id, false)
}

/// As much of a clip's plain text as the search index can use — the head [`insert`]
/// indexes ([`read_head`]) — for every path that re-derives a stored clip's index
/// entry: a rename, an alias, revealing a secret, the backfill.
///
/// Those used to read the whole file, inside their transaction, and fold all of it
/// before cutting the body to 128 KiB. A 500 MB text clip renamed held the store's one
/// connection for the whole read and the whole fold — a capture behind it waited — and
/// held the file in memory twice over to keep a fraction of it. It also indexed a
/// different body than `insert` had: a full-width document folds to a third of its
/// bytes, so the whole file's fold filled the cap where the head's did not, and a
/// rename changed the clip's cost by more than its name.
pub(super) fn plain_text_head_on(conn: &Connection, id: &str) -> Result<Option<String>> {
    text_on(conn, id, true)
}

/// [`plain_text`], cut to the head the index reads — for a live clip only, as [`plain_text`]
/// is. For `recall`, which embeds a clip by the head of its text and hands Ask at most a
/// snippet, and has no use for the rest of a 50 MB log.
pub(crate) fn plain_text_head(store: &Store, id: &str) -> Result<Option<String>> {
    let conn = store.conn();
    let live: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM clips WHERE id = ?1 AND deleted_at IS NULL)",
        [id],
        |r| r.get(0),
    )?;
    if !live {
        return Ok(None);
    }
    text_on(&conn, id, true)
}

/// [`plain_text`] and [`plain_text_head_on`]'s body, against a connection the caller
/// already holds: the store is one connection behind a mutex, so a read that took the
/// lock itself would deadlock the moment it were called from a transaction.
///
/// `head` reads a file through [`read_head`], as [`insert`] does. An inline flavour is
/// under `INLINE_BLOB_MAX_BYTES`, which is under the index's cap, and is read whole
/// either way, as [`insert`] reads it.
fn text_on(conn: &Connection, id: &str, head: bool) -> Result<Option<String>> {
    let mut stmt = conn.prepare(
        "SELECT inline_blob, file_path FROM clip_flavors WHERE clip_id = ?1 AND uti = ?2",
    )?;
    let mut rows = stmt.query(rusqlite::params![id, crate::capture::classify::UTI_TEXT])?;

    let Some(row) = rows.next()? else {
        return Ok(None);
    };

    let inline: Option<Vec<u8>> = row.get(0)?;
    let path: Option<String> = row.get(1)?;

    let bytes = match (inline, path) {
        (Some(bytes), _) => bytes,
        (None, Some(path)) if head => read_head(Path::new(&path))?,
        (None, Some(path)) => std::fs::read(&path)?,
        // A row with neither is a corrupt flavour. Treated as absent rather than
        // fatal: one unreadable clip should cost that clip, not the panel.
        (None, None) => return Ok(None),
    };

    // Lossy on purpose. `public.utf8-plain-text` is supposed to be UTF-8, but a
    // misbehaving source can put anything on the pasteboard, and refusing to act
    // on a clip the user can see is worse than acting on it with a replacement
    // character. `pipeline.rs` makes the same call for the same reason.
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// Record another copy of an existing clip — spec §7.1 step 5: "bump
/// `copyCount` and `lastCopiedAt`, reorder, **do not insert**".
///
/// `first_copied_at` is deliberately untouched: it is what the "first copied"
/// sort order (the shipped default, spec §7.4) sorts on, so overwriting it
/// would make re-copying an old clip jump it to the top of a list the user
/// chose specifically to keep stable.
///
/// `source`, when given, is the app the copy was made in, written in the same
/// `UPDATE`. The spec's step is silent on it, and following the step to the
/// letter left a row naming the first app that ever copied it; which app a
/// re-copy names, and when it keeps the old one, is
/// `capture::provenance::recopied_source`'s decision, not this function's.
pub fn bump_copy(store: &Store, id: &str, at: &str, source: Option<&ClipSource>) -> Result<Option<Clip>> {
    {
        let conn = store.conn();
        let changed = match source {
            None => conn.execute(
                "UPDATE clips SET copy_count = copy_count + 1, last_copied_at = ?2
                  WHERE id = ?1 AND deleted_at IS NULL",
                params![id, at],
            )?,
            Some(source) => conn.execute(
                "UPDATE clips SET copy_count = copy_count + 1, last_copied_at = ?2,
                                  source_bundle_id = ?3, source_name = ?4
                  WHERE id = ?1 AND deleted_at IS NULL",
                params![id, at, source.bundle_id, source.app_name],
            )?,
        };
        if changed == 0 {
            return Ok(None);
        }
    }
    get(store, id)
}

/// Mark a clip as one an app marked concealed (`capture::secrecy::META_MARKED_CONCEALED`), for a
/// copy an exception let in that landed on an existing row. `Ok(None)` for a clip that is gone.
///
/// The rest of `meta` is kept, and the cost is refreshed in the same transaction: `store::cost`
/// charges metadata by its length. Unreadable metadata becomes the mark alone — as [`set_label`]
/// treats it — because a clip that keeps its damaged metadata and loses the mark is one sync sends.
pub fn mark_concealed(store: &Store, id: &str) -> Result<Option<Clip>> {
    // Decision 9: this changes whether a source is uncertain, so it must linearize with a direct
    // new-clip source resolution and insertion rather than commit in the middle of that operation.
    let _secrecy = crate::self_write::secrecy_transition();
    let mut changed = false;
    {
        let mut guard = store.conn();
        let tx = guard.transaction()?;
        let existing: Option<String> = tx
            .query_row("SELECT meta_json FROM clips WHERE id = ?1 AND deleted_at IS NULL", [id], |r| r.get(0))
            .optional()?;
        let Some(existing) = existing else {
            return Ok(None);
        };
        let mut meta = match serde_json::from_str::<Value>(&existing) {
            Ok(Value::Object(map)) => map,
            _ => serde_json::Map::new(),
        };
        if meta.get(crate::capture::secrecy::META_MARKED_CONCEALED) != Some(&Value::Bool(true)) {
            meta.insert(crate::capture::secrecy::META_MARKED_CONCEALED.to_owned(), Value::Bool(true));
            tx.execute("UPDATE clips SET meta_json = ?2 WHERE id = ?1", params![id, Value::Object(meta).to_string()])?;
            super::cost::refresh(&tx, id)?;
            tx.commit()?;
            changed = true;
        }
    }
    let updated = get(store, id)?;
    if changed {
        store.secrecy_changed(id);
    }
    Ok(updated)
}

/// Pin or unpin. Pinned clips are exempt from every eviction budget, which is
/// what makes this more than a display flag.
///
/// Unpinning deliberately leaves `pin_alias` alone here: whether a clip keeps
/// its name when it stops being pinned is a product decision, and the frontend
/// already makes it (`src/ipc/mock.ts:107` clears the alias on unpin). Clearing
/// it in this function too would mean the name is destroyed by a keystroke —
/// `⌥P` — that the user may well have meant to undo.
pub fn set_pinned(store: &Store, id: &str, pinned: bool) -> Result<bool> {
    let conn = store.conn();
    let changed = conn.execute(
        "UPDATE clips SET pinned = ?2 WHERE id = ?1 AND deleted_at IS NULL",
        params![id, i64::from(pinned)],
    )?;
    Ok(changed > 0)
}

/// ⌥P and the ★: flip a clip's pin, and the clip as that flip left it. `Ok(None)` for a clip that
/// is gone.
///
/// **One statement, and the read under the same lock** (final hunt 040 #3). `toggle_pin` runs off
/// the main thread since 0.4.0, and it was a read, then a write of `!pinned`, then a read, each
/// taking the store's lock on its own: two ⌥P at once both read "unpinned" and both pinned, and
/// the press meant to undo the first did nothing. `pinned = 1 - pinned` cannot read a stale value,
/// and the clip handed back is the one this flip made, not one a later flip has moved on.
pub fn toggle_pinned(store: &Store, id: &str) -> Result<Option<Clip>> {
    let conn = store.conn();
    let flipped: Option<i64> = conn
        .query_row(
            "UPDATE clips SET pinned = 1 - pinned WHERE id = ?1 AND deleted_at IS NULL RETURNING pinned",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    if flipped.is_none() {
        return Ok(None);
    }
    clip_under_lock(&conn, id)
}

/// ⌥P and the ★ as the panel sends them now: pin or unpin to `pinned`, and the clip as that left
/// it. `Ok(None)` for a clip that is gone.
///
/// The state meant, not a flip (the UI re-check, #9): a caller told its pin "may still finish" and
/// pressing again sends the same request, which lands as one pin however many times it runs — a
/// flip sent twice was a pin and an unpin. One statement and the read under the same lock, for the
/// reason [`toggle_pinned`] gives.
pub fn pin_to(store: &Store, id: &str, pinned: bool) -> Result<Option<Clip>> {
    let conn = store.conn();
    let set: Option<i64> = conn
        .query_row(
            "UPDATE clips SET pinned = ?2 WHERE id = ?1 AND deleted_at IS NULL RETURNING pinned",
            params![id, i64::from(pinned)],
            |r| r.get(0),
        )
        .optional()?;
    if set.is_none() {
        return Ok(None);
    }
    clip_under_lock(&conn, id)
}

/// The live clip `id`, read on a connection the caller already holds.
fn clip_under_lock(conn: &Connection, id: &str) -> Result<Option<Clip>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {CLIP_COLUMNS} FROM clips c WHERE c.id = ?1 AND c.deleted_at IS NULL"
    ))?;
    let mut rows = stmt.query([id])?;
    match rows.next()? {
        Some(row) => {
            let mut clip = row_to_clip(row)?;
            clip.flavors = load_flavors(conn, &clip.id)?;
            Ok(Some(clip))
        }
        None => Ok(None),
    }
}

/// The most characters a user-supplied name or alias keeps. Anything longer is
/// truncated to this.
///
/// There has to be a bound, and it has to be here. `pin_alias` is an unbounded
/// `TEXT` column and `meta_json` is an unbounded `TEXT` column; both are selected
/// for **every row of every `list_clips` query** (`ipc/commands.rs:142`) and so
/// serialised to the webview on every keystroke in the search box. The value
/// arrives from a text field a user can paste a document into. Unbounded,
/// "name this clip" is a way to put 4 MB in the `clips` table and 4 MB on the
/// IPC boundary a hundred times a minute.
///
/// 64 is longer than any name that is readable in a list row and shorter than
/// anything that could matter to the row's size — at most 256 bytes of UTF-8.
/// It is deliberately *above* the renderer's own limit
/// (`RenameField.tsx`'s `CLIP_NAME_MAX = 60`), because the two are different
/// jobs: the field is the validator the user sees, and this is the backstop that
/// holds for a caller that never asked one — a CLI, a test, a future command.
///
/// Counted in **characters, not bytes**, for two reasons. It is a human-visible
/// name, so `🔑 prod token` should cost what it looks like it costs rather than a
/// quarter of that; and `chars()` cannot split a character, so unlike a byte cap
/// there is no boundary to walk back and no panic to avoid.
pub const NAME_MAX_CHARS: usize = 64;

/// `RenameField.tsx`'s own `CLIP_NAME_MAX`, mirrored so the relationship between
/// the two is checked rather than assumed: a store bound *below* the renderer's
/// would silently truncate a name the field had just accepted, and the user
/// would watch their last four characters disappear on commit.
const RENDERER_NAME_MAX_CHARS: usize = 60;
const _: () = assert!(NAME_MAX_CHARS >= RENDERER_NAME_MAX_CHARS);

/// The `meta` key the user's own name for a clip lives under.
///
/// A constant because it is a cross-language contract: the renderer reads it in
/// `src/surfaces/clipboard/format.ts` (`clipLabel`), and a typo on either side
/// is a feature that silently does nothing.
///
/// Why `meta` and not a column: `Clip` is frozen (spec §5), `meta` is the field
/// the contract designates as deliberately loose, and `pin_alias` is already
/// spoken for — contractually a *single character* invoked with ⌥<alias>
/// (`contracts.rs:130`, spec §5.1). Putting a sentence in `pin_alias` would make
/// that documented meaning false and would cost the clip its ⌥-jump, since
/// `accelerator.ts:207` only ever produces one letter to match against.
pub const META_LABEL_KEY: &str = "label";

/// Give a clip a name, or take its name away — the storage half of "favourite
/// it *and* let me call it something".
///
/// This is the feature the user singled out: a favourited API token has to read
/// "prod deploy token", not "as some random text". The name goes in
/// `meta.`[`META_LABEL_KEY`], next to the other per-clip facts the renderer
/// reads; see that constant for why not `pin_alias`.
///
/// Read-modify-write in one transaction, because `meta` also holds the clip's
/// dimensions, line counts and thumbnail: replacing the document instead of
/// patching it would silently drop them, and a thumbnail that disappears the
/// first time a clip is renamed is a bug nobody would connect to renaming.
///
/// **The name is indexed, so naming re-indexes** — in the same transaction, via
/// `search::reindex`. A name is the string a user is most likely to search for, and
/// for a named credential it is often the only string they *could* search for, so a
/// rename that did not reach the index would leave the row drawing a name it cannot
/// be found by. Re-deriving the whole entry rather than patching in the new name
/// also means the old one stops matching, which a patch would quietly get wrong.
///
/// The three decisions below are shared with [`set_alias`] and are the reason
/// both of these are functions rather than one-line UPDATEs at the call site.
///
/// Returns the updated clip, or `Ok(None)` for a clip that is no longer there.
pub fn set_label(store: &Store, id: &str, label: Option<&str>) -> Result<Option<Clip>> {
    let label = label.and_then(normalize_name);

    {
        let mut guard = store.conn();
        let tx = guard.transaction()?;

        let existing: Option<String> = tx
            .query_row(
                "SELECT meta_json FROM clips WHERE id = ?1 AND deleted_at IS NULL",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(existing) = existing else {
            return Ok(None);
        };

        let mut meta = match serde_json::from_str::<Value>(&existing) {
            Ok(Value::Object(map)) => map,
            // The same fallback `row_to_clip` makes: `meta_json` written by a
            // newer build, or corrupted, must not make a clip unnameable. The
            // name is the thing the user asked for; the metadata was derived
            // and can be derived again.
            _ => serde_json::Map::new(),
        };
        match &label {
            Some(name) => {
                meta.insert(META_LABEL_KEY.to_owned(), Value::String(name.clone()));
            }
            // Removed, not set to `null`: `clipLabel` treats a non-string as
            // absent anyway, so a null would be a second spelling of "no name"
            // in a field that already has one.
            None => {
                meta.remove(META_LABEL_KEY);
            }
        }

        tx.execute(
            "UPDATE clips
                SET meta_json = ?2,
                    pinned = CASE WHEN ?3 THEN 1 ELSE pinned END
              WHERE id = ?1",
            params![id, Value::Object(meta).to_string(), label.is_some()],
        )?;
        // In the same transaction as the name: a committed name with a stale index
        // is a clip that draws one string and is found by another.
        super::search::reindex(&tx, id)?;
        tx.commit()?;
    }
    get(store, id)
}

/// Set one entry of a clip's `meta` that Dibs *derived* from its contents — the text
/// `recall::ocr` recognised in an image (`ocrText`) — and re-index the clip, since the entry is
/// part of what it is found by (`recall::with_ocr_text`).
///
/// **Refused for a hidden clip**, inside the transaction that would write it: something derived
/// from a clip's contents is its contents, and a background step that finished after the user
/// hid the clip must not put them back. `Ok(None)` then, and for a clip that is gone.
///
/// The rest of `meta` is kept, as [`set_label`] keeps it. Does not pin: derived data is not a
/// statement by the user that the clip matters.
pub(crate) fn set_derived_meta(store: &Store, id: &str, key: &str, value: Value) -> Result<Option<Clip>> {
    {
        let mut guard = store.conn();
        let tx = guard.transaction()?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT meta_json FROM clips WHERE id = ?1 AND deleted_at IS NULL",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(existing) = existing else {
            return Ok(None);
        };
        // Unreadable metadata is refused too, by `may_index_contents`' rule: "I cannot tell
        // whether it is hidden" must not resolve to "write its contents".
        if !may_index_contents(&existing) {
            return Ok(None);
        }
        let mut meta = match serde_json::from_str::<Value>(&existing) {
            Ok(Value::Object(map)) => map,
            _ => return Ok(None),
        };
        meta.insert(key.to_owned(), value);
        tx.execute(
            "UPDATE clips SET meta_json = ?2 WHERE id = ?1",
            params![id, Value::Object(meta).to_string()],
        )?;
        super::search::reindex(&tx, id)?;
        tx.commit()?;
    }
    get(store, id)
}

/// Remove what recall keeps from every clip that is hidden — the page it was copied from and the
/// text read in its picture (`recall::HIDDEN_DROPS`) — and return how many clips it changed.
///
/// [`set_secret`] scrubs both as it hides, but 0.1.10 does not know them: a clip copied here,
/// hidden there and opened here again carried both to the webview in `meta` with every list. So
/// the recall worker runs this once at launch, before anything else.
///
/// SQL alone, in rowid ranges of [`SCRUB_CHUNK`] rows, each its own short transaction, so the
/// store's lock is held for a slice of the history at a time: a substring test picks the rows
/// that name a key (`recall::NOT_HIDDEN_SQL` the hidden ones among them), `json_remove` drops
/// both keys, and the cost is refreshed for the bytes the row no longer holds. The index needs
/// nothing: a hidden clip's body is its name already (`clip_search_secret`).
pub(crate) fn scrub_hidden_recall_meta(store: &Store) -> Result<usize> {
    let newest: i64 = store
        .conn()
        .query_row("SELECT COALESCE(MAX(rowid), 0) FROM clips", [], |r| r.get(0))?;
    let select = format!(
        "SELECT id FROM clips
          WHERE rowid > ?1 AND rowid <= ?2
            AND (instr(meta_json, '\"{url}\"') > 0 OR instr(meta_json, '\"{ocr}\"') > 0)
            AND json_valid(meta_json)
            AND NOT {visible}",
        url = crate::recall::META_SOURCE_URL,
        ocr = crate::recall::META_OCR_TEXT,
        visible = crate::recall::NOT_HIDDEN_SQL,
    );
    let mut scrubbed = 0;
    let mut from = 0i64;
    while from < newest {
        let to = from.saturating_add(SCRUB_CHUNK);
        let mut guard = store.conn();
        let tx = guard.transaction()?;
        let ids: Vec<String> = {
            let mut stmt = tx.prepare(&select)?;
            let rows = stmt.query_map(params![from, to], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for id in &ids {
            tx.execute(
                "UPDATE clips SET meta_json = json_remove(meta_json, ?2, ?3) WHERE id = ?1",
                params![id, format!("$.{}", crate::recall::META_SOURCE_URL), format!("$.{}", crate::recall::META_OCR_TEXT)],
            )?;
            super::cost::refresh(&tx, id)?;
        }
        tx.commit()?;
        drop(guard);
        scrubbed += ids.len();
        from = to;
        // Between chunks, room for a capture: the lock is not fair, and a loop that takes it
        // straight back keeps a waiting thread out for the whole pass.
        std::thread::sleep(std::time::Duration::from_micros(300));
    }
    Ok(scrubbed)
}

/// Remove one key recall wrote from every clip's `meta` — `ocrText` when `recall.ocr` is turned
/// off, `sourceUrl` when `recall.sourceUrls` is — and return the ids it changed. "Off" deletes
/// what the feature kept, as `recall.semantic` deletes its vectors.
///
/// In rowid ranges of [`SCRUB_CHUNK`] rows with a pause between, as [`scrub_hidden_recall_meta`]
/// runs: a substring test picks the rows that name the key, `json_remove` drops it, and the clip
/// is re-indexed when the key was part of what it is found by (`reindex`: an image's text is in
/// its index body), which refreshes its cost too.
pub(crate) fn strip_meta_key(store: &Store, key: &str, reindex: bool) -> Result<Vec<String>> {
    let newest: i64 = store
        .conn()
        .query_row("SELECT COALESCE(MAX(rowid), 0) FROM clips", [], |r| r.get(0))?;
    let select = format!(
        "SELECT id FROM clips WHERE rowid > ?1 AND rowid <= ?2 AND instr(meta_json, '\"{key}\"') > 0 AND json_valid(meta_json)"
    );
    let path = format!("$.{key}");
    let mut stripped = Vec::new();
    let mut from = 0i64;
    while from < newest {
        let to = from.saturating_add(SCRUB_CHUNK);
        let mut guard = store.conn();
        let tx = guard.transaction()?;
        let ids: Vec<String> = {
            let mut stmt = tx.prepare(&select)?;
            let rows = stmt.query_map(params![from, to], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for id in &ids {
            tx.execute("UPDATE clips SET meta_json = json_remove(meta_json, ?2) WHERE id = ?1", params![id, path])?;
            if reindex {
                super::search::reindex(&tx, id)?;
            } else {
                super::cost::refresh(&tx, id)?;
            }
        }
        tx.commit()?;
        drop(guard);
        stripped.extend(ids);
        from = to;
        std::thread::sleep(std::time::Duration::from_micros(300));
    }
    Ok(stripped)
}

/// How many rows [`scrub_hidden_recall_meta`] reads in one transaction.
const SCRUB_CHUNK: i64 = 2_000;

/// Assign a clip's ⌥<letter> alias, or clear it.
///
/// Distinct from [`set_label`], which is the clip's *name*. This is the
/// accelerator: spec §7.3 lists "⌥+letter aliases" as a parity feature, the
/// contract documents `pinAlias` as a single character, and
/// `ClipboardSurface.tsx:427` resolves a keypress by matching it. A value longer
/// than one character is accepted and stored — this layer is not the place to
/// legislate the product rule — but it can never be reached by keyboard.
///
/// Three decisions are made here rather than left to the caller, because each
/// one is a data-loss bug when a caller gets it wrong:
///
/// 1. **A name implies a pin.** Every eviction budget deletes `pinned = 0` rows
///    and only those (see the three queries in [`evict_at`]), so a named clip
///    that was not pinned is a clip the user deliberately labelled and will
///    silently lose to their next 999 copies. That is Maccy #1220's
///    "disappearing pins" (spec §15.5.4) arriving through a new door, and it is
///    invisible until the thing is already gone. Pinning is part of the same
///    `UPDATE` rather than a second call: two statements can be interrupted
///    between them, and the surviving state in one of the two interleavings is
///    exactly the unprotected named clip this exists to prevent.
/// 2. **Clearing a name does not unpin.** A pin with no name is an ordinary pin
///    and the shipped default (`⌥P`, spec §7.4), so "remove the label" must not
///    quietly discard the keep-this flag as well. The coupling only runs one
///    way; the other way round belongs to unpinning, and the UI owns it
///    (`src/ipc/mock.ts:107` clears the alias when `pinned` goes false).
/// 3. **An empty or whitespace-only value clears** instead of being stored.
///    `Option<String>` already spells "no name" as `NULL`, and a second spelling
///    of one state is a bug generator: `ClipRow.tsx:215` renders
///    `clip.pinAlias ? … : …` and `clipLabel` skips a blank string, so `""` is
///    *already* indistinguishable from `None` on screen, while the ⌥<letter>
///    lookup (`accelerator.ts:207`) can never produce an empty letter to match
///    it. Storing `""` would mean a clip that reads as named in SQL, unnamed in
///    the UI, and pinned for a reason nobody can see. It is also how the
///    renderer already expresses "remove the name" — `RenameField` commits a
///    blank value for exactly that.
///
/// Over-long values are truncated to [`NAME_MAX_CHARS`], not rejected. The store
/// cannot tell a long name from a paste accident, and an error here would make
/// the caller decide what to do about a keystroke the user has already made.
/// Validation with a message belongs in the command; this is the backstop that
/// keeps the row small whatever any caller does.
///
/// Aliases are **not** required to be unique, and this does not check — see
/// `two_clips_may_carry_the_same_alias`. The ⌥<letter> lookup resolves a
/// collision by taking the first match, so a duplicate costs one clip's shortcut
/// and nothing that is stored.
///
/// Returns the updated clip, so a caller can emit `clip:updated` without a
/// second read — it cannot reconstruct the row itself, since both the
/// normalisation above and the implied pin happen in here. `Ok(None)` for a clip
/// that is not there, on the same reasoning as [`bump_copy`]: by the time a
/// rename arrives, eviction may legitimately have removed the row.
pub fn set_alias(store: &Store, id: &str, alias: Option<&str>) -> Result<Option<Clip>> {
    let alias = alias.and_then(normalize_name);

    {
        let mut guard = store.conn();
        let tx = guard.transaction()?;
        // One statement, so a named clip is never briefly unprotected. The
        // `CASE` is what makes the coupling one-directional: naming pins,
        // clearing leaves `pinned` exactly as it was.
        let changed = tx.execute(
            "UPDATE clips
                SET pin_alias = ?2,
                    pinned = CASE WHEN ?2 IS NULL THEN pinned ELSE 1 END
              WHERE id = ?1 AND deleted_at IS NULL",
            params![id, alias],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        // An alias of two characters or more is a *name* to the renderer
        // (`format.ts`'s `clipLabel` falls back to it), so it is searchable text and
        // has to reach the index. A single character is the ⌥<letter> accelerator and
        // `search_label` deliberately ignores it; this call is what keeps the two
        // agreeing, whichever kind of value a caller passed.
        super::search::reindex(&tx, id)?;
        tx.commit()?;
    }
    get(store, id)
}

/// Whether the user has marked this clip a secret. See [`set_secret`].
///
/// Read from `meta` rather than a column for the reason in [`META_LABEL_KEY`]: `Clip` is
/// a frozen §5 contract and `meta` is the field it designates as loose. A free function
/// rather than a method on `Clip`, because `contracts.rs` must not learn about storage
/// conventions.
pub fn is_secret(clip: &Clip) -> bool {
    secrecy_from_value(Some(&clip.meta)).hidden
}

/// The clip's name as a searcher would think of it, from the raw columns.
///
/// The Rust half of `format.ts`'s `clipLabel`, and it has to stay that way: the
/// renderer draws this string as the row's headline, so it is the string the user
/// will type to find the row again. The two rules it mirrors are
/// [`META_LABEL_KEY`] first, then a `pin_alias` **longer than one character** —
/// because a single character is the ⌥<letter> accelerator (`contracts.rs:130`), and
/// indexing "f" would make one clip match a third of everything anyone types.
///
/// Trimmed and empty-checked for the reason [`set_alias`] gives for normalising in
/// the first place: `""` is a second spelling of "no name", and indexing it would
/// put a `\n` at the head of a body for no reason.
pub(super) fn search_label(meta_json: &str, pin_alias: Option<&str>) -> Option<String> {
    let labelled = serde_json::from_str::<Value>(meta_json)
        .ok()
        .and_then(|meta| {
            meta.get(META_LABEL_KEY)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        });
    labelled.or_else(|| {
        pin_alias
            .map(str::trim)
            .filter(|alias| alias.chars().count() > 1)
            .map(str::to_owned)
    })
}

/// Whether a clip's **contents** may be put in the search index, judged from its
/// raw `meta_json` column.
///
/// For the search backfill, which walks rows rather than [`Clip`]s and re-derives
/// each body from the flavour — the one place that could put a hidden clip's
/// contents back where a search can reach them.
///
/// Phrased as a permission rather than as [`is_secret`] because of what it does
/// with an unreadable document: it refuses. Every other reader of this column
/// (`row_to_clip`, `set_label`) treats corrupt JSON as "no metadata", which is
/// right when the answer only costs a thumbnail and wrong when it decides whether
/// a token becomes searchable. "I cannot tell" must not resolve to "publish it";
/// the cost of being wrong the other way is that one clip with damaged metadata is
/// findable by its preview only.
pub(crate) fn may_index_contents(meta_json: &str) -> bool {
    !secrecy_from_json(meta_json).hidden
}

/// The `meta` key holding the secret flag.
pub const META_SECRET_KEY: &str = "secret";

/// Mark a clip secret, or take the mark off.
///
/// "there is still no feature to be able to set a named text clip to a secret or change
/// it back from a secret."
///
/// ## What "secret" actually does to the row
///
/// Masking in the renderer alone would be theatre. Three things hold the text, and a
/// secret has to be absent from two of them:
///
/// | Where | What happens |
/// |---|---|
/// | `clips.preview_text` — what the list draws | **replaced by the clip's name** |
/// | `clip_search` — what search matches against | **replaced by the same name**, by the `clip_search_secret` trigger |
/// | `clip_flavors` | **untouched** — this is what gets pasted, and pasting is the point |
///
/// The index is the half that has teeth, and it holds **more** than the preview ever
/// did: `store::search` indexes up to `SEARCH_TEXT_MAX_BYTES` of the clip's full text,
/// so hiding a long document has to scrub text that was never in `preview_text` at
/// all. That is why the scrub is a trigger in migration 5 rather than a statement in
/// here: it fires for any write that sets `meta.secret`, including one made by code
/// that has never read this comment. **A search that can find a hidden clip's contents
/// is a security regression, not a search feature.**
///
/// Replacing `preview_text` with the *name* rather than blanking it is the load-bearing
/// choice, and it falls out of what that column is for: it is the displayable
/// representation of the clip, and for a secret that is precisely its name. Blanking it
/// instead would make the clip unfindable — the index takes its body from this column
/// while a clip is hidden, so a blank-previewed row could not be reached by any query
/// at all, and "Dibs lost my token" is a worse outcome than showing a name.
///
/// It also closes a leak that masking could not: the search highlighter renders *match
/// spans* over the preview, so a masked row whose preview still held the secret would
/// paint the matched characters of a password onto the screen.
///
/// ## Why unmarking needs no shadow copy
///
/// The text is re-derived from the flavor by [`plain_text`] and re-truncated — for the
/// preview at `PREVIEW_TEXT_MAX_BYTES`, and for the index at its own, larger cap.
/// Keeping a second copy of the plaintext specifically so a secret could be un-secreted
/// would mean marking something secret *added* a copy of it to the database, which is
/// the opposite of the request.
///
/// The search index does hold a copy of every clip's text, and that is not the same
/// bargain: it exists for *all* clips, and marking one secret **removes** its copy
/// rather than adding one.
///
/// Read **before** the transaction opens: `plain_text` takes the same connection lock.
///
/// ## Marking a secret pins it
///
/// Same argument as [`set_label`], and it matters more here: eviction deletes `pinned = 0`
/// rows, so a secret the user deliberately marked would be silently lost to their next
/// 999 copies. One `UPDATE`, so the row is never briefly unprotected.
///
/// Unmarking does **not** unpin, for the same reason clearing a name does not.
///
/// ## Hiding takes it out of Ask's kept conversations
///
/// Every kept question that cites it, and every answer in its thread from the first message citing
/// it on (a question, or an answer a look-up made from it), are replaced by a sentence saying a
/// hidden clip was there (`conversations::redact_clip_on`), in this transaction. Showing the clip
/// again does not bring them back.
///
/// ## And out of the shell's history
///
/// Every command run it was given — piped in, in a saved command's `{clipboard}`, or through a `|`
/// from such a run — keeps a sentence saying a hidden clip was there in place of what it printed
/// (`shell::forget_output_given`): in `commands.db`, in the shell's memory, and in what a run still
/// going records. After this transaction commits, since that is another file; a failure there is
/// logged and the hide stands. Showing the clip again does not bring the output back.
///
/// ## What this is not
///
/// **Not encryption at rest.** The bytes are still in `clip_flavors` in the clear, and
/// anything that can read the database can read them. This flag is about what reaches the
/// *screen*, the *index*, and the actions — a real answer to "someone is looking over my
/// shoulder" and to "do not put this in an AI prompt", and no answer at all to "someone
/// has my disk". Encrypting a flavour needs a key in the Keychain and a decision about
/// what happens when it is unavailable; that is its own piece of work, and claiming it
/// here would be the more dangerous kind of lie.
///
/// Returns the updated clip, or `Ok(None)` for a clip that is no longer there.
pub fn set_secret(store: &Store, id: &str, secret: bool) -> Result<Option<Clip>> {
    // A provenance-aware pasteboard write keeps this guard from its source check through its
    // atomic write. Taking it before any connection means a hide never waits for the clipboard
    // while holding SQLite, and still commits wholly before or after the write-time decision.
    let secrecy = crate::self_write::secrecy_transition();
    // Outside the transaction below, which takes the same lock. The head, not the whole
    // text: all it becomes is a 4 KiB preview (`plain_text_head_on`). A held clip's text is
    // read too, and the transaction then finds no live row and returns.
    let restored = if secret {
        None
    } else {
        plain_text_head_on(&store.conn(), id)?
    };

    {
        let mut guard = store.conn();
        let tx = guard.transaction()?;

        let existing: Option<String> = tx
            .query_row(
                "SELECT meta_json FROM clips WHERE id = ?1 AND deleted_at IS NULL",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(existing) = existing else {
            return Ok(None);
        };

        let mut meta = match serde_json::from_str::<Value>(&existing) {
            Ok(Value::Object(map)) => map,
            // The same fallback `set_label` makes: unreadable `meta_json` must not make a
            // clip un-hideable. Hiding it is what the user asked for.
            _ => serde_json::Map::new(),
        };

        let preview = if secret {
            meta.insert(META_SECRET_KEY.to_owned(), Value::Bool(true));
            // The page it was copied from and the text read out of its picture are about its
            // contents, and `meta` goes to the webview with every list (`recall` module docs).
            crate::recall::scrub_hidden_meta(&mut meta);
            // The name, which may be absent — then the row has nothing to show but its
            // kind, and the surface says so. Deliberately not a placeholder string here:
            // `preview_text` is data, and "•••" stored as data would be searchable text
            // that matches nothing and reads as content in every consumer.
            meta.get(META_LABEL_KEY)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        } else {
            // Removed rather than set to `false`, matching how a cleared label is removed:
            // one spelling for "not a secret".
            meta.remove(META_SECRET_KEY);
            truncate_on_char_boundary(
                restored.as_deref().unwrap_or_default(),
                crate::contracts::PREVIEW_TEXT_MAX_BYTES,
            )
            .to_owned()
        };

        tx.execute(
            "UPDATE clips
                SET meta_json = ?2,
                    preview_text = ?3,
                    pinned = CASE WHEN ?4 THEN 1 ELSE pinned END
              WHERE id = ?1",
            params![id, Value::Object(meta).to_string(), preview, secret],
        )?;

        // Hiding has already scrubbed the index: the `clip_search_secret` trigger did it
        // during that `UPDATE`, which is the point of it being a trigger. But SQL cannot
        // fold, so the trigger leaves the name as typed, and a hidden clip named in
        // full-width letters was found by no query while the same name on a visible clip
        // was. Revealing is the half SQL cannot do at all, because the text has to come
        // back from a flavour that may be a file on disk.
        //
        // So both directions `reindex`, rather than a bespoke write: a hidden clip is
        // indexed by its name and a revealed one by its name and its text, each by exactly
        // the rule every other path uses — and the text is the indexed head rather than
        // the preview, whose cap is 32x smaller than the index's. `reindex` also refreshes
        // the cost, which changed either way: a name for a preview and an index entry of a
        // name, or the reverse (`store::cost`).
        super::search::reindex(&tx, id)?;

        // And out of every Ask conversation kept with it, in the same transaction, so there is no
        // moment at which the clip is hidden and its text is still in ⌘Y or All's search
        // (`conversations::redact_clip_on`).
        if secret {
            super::conversations::redact_clip_on(&tx, id)?;
        }

        tx.commit()?;
    }
    drop(secrecy);
    // The commit is the hide's linearisation point. The send gate either held this same store
    // connection and registered first, or will read the hidden flag; cancel before slower sidecar
    // scrubbing gives a running provider no extra window.
    if secret {
        store.secrecy_changed(id);
    }
    // And out of what the shell kept of every command run it was given (`shell::forget_output_given`):
    // after the commit, with this file's lock let go, since `commands.db` is another database, the
    // shell's own. A failure is said in the log and does not undo the hide — ⌘↵ on such a run is
    // refused either way (`Shell::ask_context`), and a run still going is asked again as it records.
    if secret {
        if let Some(dir) = store.dir() {
            if let Err(e) = crate::shell::forget_output_given(dir, id) {
                tracing::warn!("hiding a clip: the output of the commands it was given is still in commands.db: {e}");
            }
        }
    }
    get(store, id)
}

/// Cut a string to at most `max` bytes without splitting a character.
///
/// A copy of the capture pipeline's rule rather than a call into it: that one is private
/// to `capture`, and the direction of dependency between `store` and `capture` should not
/// be reversed for four lines. `a_restored_secret_is_truncated_like_a_captured_one` is
/// what keeps the two agreeing.
///
/// Shared with `store::search`, which caps the indexed body the same way, rather than
/// becoming a third copy of five lines.
pub(super) fn truncate_on_char_boundary(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// A user-supplied name or alias reduced to what gets stored, or `None` for
/// "there isn't one".
///
/// Shared by [`set_label`] and [`set_alias`] so the two cannot drift, and split
/// out because it is the part with the decisions in it — a decision that is not
/// directly testable tends to become an accident.
fn normalize_name(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    // `take` on chars, so a name of emoji is 64 glyphs rather than 16, and no
    // multi-byte character is ever cut in half.
    Some(trimmed.chars().take(NAME_MAX_CHARS).collect())
}

/// Live clips, pinned included — what the list holds and the item ceiling counts.
///
/// Live only: a clip in the delete window counted here would consume the item ceiling,
/// and deleting one clip would evict another (DIBS-M55 criterion 6).
///
/// Read off the census (migration 9) rather than counted. "A cached count that drifts
/// from the table is how an eviction loop ends up either never running or never
/// stopping" — which is why the census is kept by triggers, in the transaction of the
/// write that moves it, and never by this module; a `COUNT(*)` of the table was 33 ms at
/// a million clips, and the byte budget needs the same numbers on every capture.
pub fn count(store: &Store) -> Result<u64> {
    let census = census_on(&store.conn())?;
    Ok(census.rows.saturating_sub(census.held))
}

/// `clip_census` (migration 9): rows in `clips`, how many are held, and what each side
/// costs the byte budget (`store::cost`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Census {
    pub rows: u64,
    pub held: u64,
    /// Σ `cost` of the live clips — [`total_bytes`].
    pub live_cost: u64,
    /// Σ `cost` of the clips in the delete window.
    pub held_cost: u64,
}

/// Live clips eviction may take — unpinned and on no board — which is what the count budget
/// counts: the census's live rows less the live pins, which is a range of the composite index the
/// size of the pins, less the live unpinned clips on boards, which is one row of `board_census`
/// ([`boarded_unpinned_on`]). Counting the evictable with the window filtered out read every row of
/// the history to check its `deleted_at`.
///
/// **A clip on a board is kept as a pin is** (boards design §3.2, `store::boards`): outside every
/// budget, and outside the count it would otherwise use up.
pub(super) fn live_unpinned_on(conn: &Connection) -> Result<u64> {
    let census = census_on(conn)?;
    let pins: i64 = conn.query_row(
        "SELECT COUNT(*) FROM clips WHERE pinned = 1 AND deleted_at IS NULL",
        [],
        |r| r.get(0),
    )?;
    let (boarded, _) = boarded_unpinned_on(conn)?;
    Ok(census
        .rows
        .saturating_sub(census.held)
        .saturating_sub(pins.max(0) as u64)
        .saturating_sub(boarded))
}

/// The live unpinned clips on any board, each once, and what they cost the byte budget:
/// `board_census` (migration 10), one row kept by triggers in the transaction of every write that
/// moves it — a membership made or taken, a clip copied, erased, re-keyed, pinned, deleted into the
/// window or put back. Read on every capture ([`pinned_bytes`]) and every count budget, so at the
/// cap of 64 boards of 1,000 clips it costs what it costs with none
/// (`the_kept_bytes_and_count_cost_the_same_at_the_boards_cap_as_with_none`); a read of the
/// memberships themselves was 206,000 SQLite steps there, on every copy.
pub(super) fn boarded_unpinned_on(conn: &Connection) -> Result<(u64, u64)> {
    let (rows, cost): (i64, i64) =
        conn.query_row("SELECT rows, cost FROM board_census WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok((rows.max(0) as u64, cost.max(0) as u64))
}

pub(super) fn census_on(conn: &Connection) -> Result<Census> {
    let (rows, held, live_cost, held_cost): (i64, i64, i64, i64) = conn.query_row(
        "SELECT rows, held, live_cost, held_cost FROM clip_census WHERE id = 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    Ok(Census {
        rows: rows.max(0) as u64,
        held: held.max(0) as u64,
        live_cost: live_cost.max(0) as u64,
        held_cost: held_cost.max(0) as u64,
    })
}

/// What the clipboard history costs the byte budget: the sum of its live clips' costs
/// (`store::cost`) — about what it occupies on disk, its files exactly and its database
/// pages by an estimate.
///
/// The number `clipboard.maxTotalBytes` is measured against, and the size the title row and
/// Settings show, so the number on screen is the number enforced. Read off the census, so it
/// is one row at any depth, after every capture.
///
/// **A sum, so every budget computation is exact arithmetic on it.** Evicting a clip lowers it
/// by exactly that clip's cost, putting one back raises it by exactly the same, and a copy that
/// fits the room the pins leave fits after eviction — none of which held while this was
/// SQLite's pages in use, which a deletion does not give back in full (see `store::cost` for
/// what that cost, and what the estimate leaves out).
///
/// It used to be `SUM(byte_size) FROM clip_flavors`, the flavours alone — for a text clip one
/// of three copies of its text and none of the trigram index — and `examples/depth_probe.rs`
/// measured the disk at 13.85x that sum for an all-text history (6a51157), so the shipped
/// 2 GiB admitted ~27 GiB. The estimate is calibrated against the disk instead.
///
/// **Live clips only** (DIBS-M55 criterion 6): a clip in the delete window still occupies the
/// disk, and every eviction walk skips it — so a total that counted it would leave the walks
/// only live clips to take, and the copies made after a Clear would be evicted to pay for the
/// clips the user had just deleted. The window's own sum is `trash::held`.
///
/// **Do not shrink the file with `VACUUM`.** `clips` has no `INTEGER PRIMARY KEY`, so `VACUUM`
/// may renumber `clips.rowid` — and `clip_search` is keyed by that rowid (`search.rs`: `JOIN
/// clips c ON c.rowid = clip_search.rowid`), so every clip would silently lose its index entry
/// or take another's. Returning space to macOS needs `clips.rowid` made stable first — an
/// `INTEGER PRIMARY KEY` column, a migration — or `clip_search` rebuilt after; the design
/// document's §15.5.2 "periodic VACUUM" predates the index and is annotated there.
pub fn total_bytes(store: &Store) -> Result<u64> {
    Ok(census_on(&store.conn())?.live_cost)
}

/// What pinned clips **and clips on boards** cost the byte budget — the part of
/// `clipboard.maxTotalBytes` no eviction can free. Each clip once, however many boards it is on
/// and whether or not it is pinned as well.
///
/// Capture subtracts this from the budget to learn how much room a new copy really has
/// (`capture::limits`): every phase of [`evict`] skips pins, so a copy that only fits by
/// evicting them does not fit at all, and storing it would delete everything else and then it
/// (`TKT-057`). The same costs [`total_bytes`] sums, so the room is exact: a copy that fits it
/// fits once every other unpinned clip is gone. Live pins only: a pin in the delete window
/// keeps `pinned = 1`, and the total leaves it out.
pub fn pinned_bytes(store: &Store) -> Result<u64> {
    pinned_cost_on(&store.conn())
}

pub(super) fn pinned_cost_on(conn: &Connection) -> Result<u64> {
    let pinned: i64 = conn.query_row(
        "SELECT COALESCE(SUM(cost), 0) FROM clips WHERE pinned = 1 AND deleted_at IS NULL",
        [],
        |r| r.get(0),
    )?;
    let (_, boarded) = boarded_unpinned_on(conn)?;
    Ok(pinned.max(0) as u64 + boarded)
}

/// Whether any stored clip has a flavour of exactly this type and length.
///
/// The guard on the one read capture makes past the per-type ceiling: a copy whose dedupe
/// identity is over `clipboard.maxFlavorBytes` is read to hash it only if this says a clip it
/// could match exists, so a new oversized type is still measured and never copied out. A
/// length is not an identity — the caller still compares hashes. Unindexed, and called only
/// on that rare path.
///
/// Live clips only: a clip in the delete window is no dedupe target ([`find_by_hash`] is
/// live-only), so a flavour of its size is no reason to copy an oversized type out.
pub fn has_flavor_of_size(store: &Store, uti: &str, byte_size: u64) -> Result<bool> {
    let conn = store.conn();
    let found: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM clip_flavors f JOIN clips c ON c.id = f.clip_id
                        WHERE f.uti = ?1 AND f.byte_size = ?2 AND c.deleted_at IS NULL)",
        params![uti, byte_size as i64],
        |r| r.get(0),
    )?;
    Ok(found)
}

/// Every stored flavour of a clip on the list, as `(uti, inline bytes, file path)`, for
/// `paste_clip` — `Ok(None)` for a clip that is gone or in the delete window.
///
/// A clip in the window is "not there" ([`get`]), and paste is the read that matters most:
/// an id a surface still held would otherwise put a deleted clip on the pasteboard and type
/// it into the user's document. One statement, so the check and the read cannot straddle a
/// delete.
pub fn paste_sources(store: &Store, id: &str) -> Result<Option<Vec<FlavorSource>>> {
    let conn = store.conn();
    let live: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM clips WHERE id = ?1 AND deleted_at IS NULL)",
        [id],
        |r| r.get(0),
    )?;
    if !live {
        return Ok(None);
    }
    // In the order the copy brought them, which is the order they were inserted in. Without the
    // `ORDER BY` the primary key's index answered, by UTI, so a screenshot copied TIFF first was
    // pasted PNG first, and a styled copy with its HTML and RTF in the source app's order was
    // pasted in alphabetical order instead — the order a native paste target would not have seen.
    let mut stmt = conn.prepare(
        "SELECT uti, inline_blob, file_path FROM clip_flavors WHERE clip_id = ?1 ORDER BY rowid",
    )?;
    let rows = stmt.query_map([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    Ok(Some(rows.collect::<rusqlite::Result<Vec<FlavorSource>>>()?))
}

/// One stored flavour: its UTI, and either its inline bytes or the path of its blob.
pub type FlavorSource = (String, Option<Vec<u8>>, Option<String>);

/// Delete one clip on the user's behalf — ⌥⌫.
///
/// Into the delete window unless it is hidden, in which case it is erased, row
/// and blobs, in this call (`store::trash` has the table and the reasons).
/// `removed() == 0` for a clip that was not on the list.
pub fn delete(store: &Store, id: &str) -> Result<super::trash::Discarded> {
    super::trash::discard(
        store,
        std::slice::from_ref(&id.to_string()),
        SystemTime::now(),
    )
}

/// [`delete`] with an atomic guard for the hidden clip's irreversible branch. A caller that has
/// not shown the warning gets [`StoreError::HiddenDeleteConfirmationRequired`] and no row changes.
pub fn delete_checked(
    store: &Store,
    id: &str,
    hidden_confirmed: bool,
) -> Result<super::trash::Discarded> {
    super::trash::discard_checked(store, id, SystemTime::now(), hidden_confirmed)
}

/// The settings [`EvictionPolicy::from_settings`] reads, and the ones whose change
/// wakes the drain (`set_setting`): count, bytes, age.
pub const BUDGET_KEYS: [&str; 3] =
    ["clipboard.historySize", "clipboard.maxTotalBytes", "clipboard.purgeAfterDays"];

/// The three eviction budgets, resolved from settings.
///
/// Held as a value rather than read from `Settings` inside `evict` so eviction
/// is testable at any cap without writing a settings file, and so a single
/// eviction pass cannot see a policy change halfway through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvictionPolicy {
    /// `clipboard.historySize`. Counts unpinned clips only; `0` is unlimited.
    pub max_items: u64,
    /// `clipboard.maxTotalBytes`. `0` is unlimited.
    pub max_total_bytes: u64,
    /// `clipboard.purgeAfterDays`. `0` never purges.
    pub purge_after_days: u32,
}

impl EvictionPolicy {
    /// Spec §15.5.1: the count range is `0..=1_000_000` with `0` meaning
    /// unlimited — the default — because Maccy's 999 ceiling exists only because
    /// `NSMenu` cannot render more, and that ceiling is its single most-requested
    /// change (#310, 52 👍).
    ///
    /// [`Self::UNLIMITED`] while `settings.json` could not be read (`Settings::unreadable`): the
    /// user's budgets are unknown, and a default one — 2 GiB — evicts a history that was kept
    /// under a larger one, on a guess.
    pub fn from_settings(settings: &Settings) -> Self {
        if settings.unreadable().is_some() {
            return Self::UNLIMITED;
        }
        let [items, bytes, days] = BUDGET_KEYS;
        Self {
            max_items: settings.get_i64(items).unwrap_or(0).max(0) as u64,
            max_total_bytes: settings.get_i64(bytes).unwrap_or(0).max(0) as u64,
            purge_after_days: settings
                .get_i64(days)
                .unwrap_or(0)
                .clamp(0, i64::from(u32::MAX)) as u32,
        }
    }

    /// A policy that never evicts. Useful in tests and for the "unlimited"
    /// configuration users asked for.
    pub const UNLIMITED: Self = Self {
        max_items: 0,
        max_total_bytes: 0,
        purge_after_days: 0,
    };
}

/// What an eviction pass did. `removed_ids` is what the caller emits
/// `clip:removed` for — this module cannot, because it holds no `AppHandle`,
/// and giving it one would make eviction untestable without a Tauri runtime.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EvictionReport {
    pub removed_ids: Vec<String>,
    /// On-disk blob files actually unlinked. Tracked separately from row count
    /// because a database that shrinks while the disk grows is the exact bug
    /// this module exists to prevent.
    pub blobs_removed: usize,
    pub by_age: usize,
    pub by_count: usize,
    pub by_bytes: usize,
    /// The pass stopped at [`EVICT_MAX_PER_PASS`] with a budget still unmet; the
    /// next pass — a capture's, or the drain's ([`run_drain`]) — carries on from the
    /// oldest clip left.
    pub backlog: bool,
    /// The byte budget's notice, when this pass changed it: what [`TrimLedger`] now
    /// holds, for the caller to announce (`history:trimmed`).
    pub notice: Option<TrimNotice>,
}

impl EvictionReport {
    pub fn is_empty(&self) -> bool {
        self.removed_ids.is_empty()
    }

}

/// What the byte budget has removed since the user last dismissed the notice.
///
/// The byte budget is the one budget a user never set (2 GiB ships on) and, with the
/// count unlimited by default, the one that removes clips in ordinary use. A removal
/// nobody asked for that nothing on screen mentions is how "keeps everything" would
/// quietly become "deletes the oldest" (AGENTS.md §1.1), so every pass reports here
/// and the banner reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrimNotice {
    /// Clips removed since the notice was last dismissed, across every pass.
    pub removed: usize,
    /// The budget enforced, `clipboard.maxTotalBytes`.
    pub budget: u64,
    /// The history is still over it: more will go.
    pub over: bool,
}

/// The running [`TrimNotice`], held by the [`Store`] so a trim made while no window
/// was open is still there when one opens — an event alone was lost then.
#[derive(Debug, Default)]
pub struct TrimLedger {
    notice: std::sync::Mutex<Option<TrimNotice>>,
}

impl TrimLedger {
    /// Fold one pass in, and return the notice if it changed — including when it
    /// only stopped being `over`, so a banner saying "more will go" is told once the
    /// history fits, by the pass that found nothing left to remove.
    fn record(&self, removed: usize, budget: u64, over: bool) -> Option<TrimNotice> {
        let mut slot = self.notice.lock().unwrap_or_else(|p| p.into_inner());
        let next = match *slot {
            None if removed == 0 => return None,
            None => TrimNotice { removed, budget, over },
            Some(seen) => TrimNotice { removed: seen.removed + removed, budget, over },
        };
        if *slot == Some(next) {
            return None;
        }
        *slot = Some(next);
        Some(next)
    }

    /// The notice as it stands, for a window that opens after the fact.
    pub fn current(&self) -> Option<TrimNotice> {
        *self.notice.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The user has read it; the next removal starts a new one.
    pub fn dismiss(&self) {
        *self.notice.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

/// Enforce all three budgets — spec §7.1 step 8, §15.5.1–3.
///
/// Age first, then count, then bytes. The order is a cost optimisation rather
/// than a semantic: purging by age is a single indexed comparison that usually
/// removes the same rows the other two budgets would have, so running it first
/// leaves the byte walk (the only one that has to aggregate) the least work.
///
/// Pinned clips are skipped by every phase. A user who pins 3 GiB of clips
/// stays over a 2 GiB budget, and that is correct: the alternative is deleting
/// data they explicitly asked to keep.
///
/// **The capture path's pass, and it gives way to the drain.** While [`run_drain`] is
/// working through a backlog — mid-pass, or resting between two — this removes nothing
/// and only wakes the drain for the clip just added, so a capture costs its insert and
/// not a second pass over the same oldest rows. At a million clips with a 64 MiB backlog
/// draining, a capture took 148 ms (p50, the verifier) and takes 0.3 ms (debug,
/// `examples/depth_probe.rs`). A pass of its own that leaves a backlog wakes the drain
/// to carry it.
pub fn evict(store: &Store, policy: &EvictionPolicy) -> Result<EvictionReport> {
    evict_giving_way(store, policy, None)
}

/// [`evict`] for the pass a capture triggers: the clip that capture just stored is never
/// one of the clips it removes.
///
/// `TKT-057`. Both the count and the byte phase rank by `last_copied_at`, so "the new clip is
/// the newest" is a property of the clock, not of the code — a clip stamped while the clock was
/// ahead outranks it. Capture has already refused a copy that cannot fit; this makes the walk
/// keep that promise whatever the timestamps say. The age phase needs no exemption: the new
/// clip is stamped `now` and the cutoff is `now` minus at least a day.
///
/// The capture path's pass, so it gives way to the drain exactly as [`evict`] does: one
/// eviction path, with one spared id threaded through it.
pub fn evict_sparing(store: &Store, policy: &EvictionPolicy, spare: &str) -> Result<EvictionReport> {
    evict_giving_way(store, policy, Some(spare))
}

/// [`evict`] and [`evict_sparing`]'s body: give way to a drain at work, else run one bounded
/// pass and hand on whatever backlog it leaves.
fn evict_giving_way(
    store: &Store,
    policy: &EvictionPolicy,
    spare: Option<&str>,
) -> Result<EvictionReport> {
    let drain = store.drain_signal();
    // Recorded before the give-way: a capture that leaves its pass to the drain leaves it the
    // clip to spare as well, or the drain's walk takes it for a clip stamped ahead of it.
    if let Some(id) = spare {
        drain.spare(id);
    }
    let held = if drain.is_draining() { None } else { store.try_eviction_lock() };
    let Some(_one_pass_at_a_time) = held else {
        drain.wake();
        return Ok(EvictionReport::default());
    };
    let report = evict_pass(store, policy, SystemTime::now(), spare)?;
    if report.backlog {
        drain.wake();
    }
    Ok(report)
}

/// [`evict`] with the clock injected, so the age budget can be tested without
/// waiting a day. It always runs its pass, waiting for one under way — and, like the
/// drain's, it spares the clip the last capture stored ([`DrainSignal::spared`]).
pub fn evict_at(store: &Store, policy: &EvictionPolicy, now: SystemTime) -> Result<EvictionReport> {
    let _one_pass_at_a_time = store.eviction_lock();
    let spare = store.drain_signal().spared();
    evict_pass(store, policy, now, spare.as_deref())
}

/// One pass over the three budgets, at most [`EVICT_MAX_PER_PASS`] clips, never removing
/// `spare` ([`evict_sparing`]). The caller holds [`Store::eviction_lock`].
///
/// Each budget's phase commits on its own, so a phase that fails comes after the earlier
/// phases' deletions are final. Those are not lost with the error: it is
/// [`StoreError::EvictionInterrupted`], carrying what the pass removed — and a trim notice,
/// if the byte budget removed any — for the caller to announce.
fn evict_pass(
    store: &Store,
    policy: &EvictionPolicy,
    now: SystemTime,
    spare: Option<&str>,
) -> Result<EvictionReport> {
    let mut report = EvictionReport::default();
    match evict_phases(store, policy, now, spare, &mut report) {
        Ok(()) => Ok(report),
        Err(source) if report.removed_ids.is_empty() => Err(source),
        Err(source) => {
            if report.by_bytes > 0 && report.notice.is_none() {
                // The byte budget removed clips and the failure came after: the banner still
                // says so. Whether the history is under the budget now is what the failure kept
                // the pass from learning, so it says "still over", which the next pass corrects.
                report.notice = store.trims().record(report.by_bytes, policy.max_total_bytes, true);
            }
            Err(StoreError::EvictionInterrupted {
                done: Box::new(report),
                source: Box::new(source),
            })
        }
    }
}

/// [`evict_pass`]'s three budgets, in order, recording into `report` as each phase's deletion
/// commits — never before, so a phase that fails is not counted as done.
fn evict_phases(
    store: &Store,
    policy: &EvictionPolicy,
    now: SystemTime,
    spare: Option<&str>,
    report: &mut EvictionReport,
) -> Result<()> {
    // What this pass may still remove, shared by the three budgets in order.
    let mut allowance = EVICT_MAX_PER_PASS;

    if policy.purge_after_days > 0 {
        let cutoff = iso8601(now - Duration::from_secs(u64::from(policy.purge_after_days) * 86_400));
        let ids = {
            let conn = store.conn();
            // Oldest first and bounded: the allowance, plus one to learn whether
            // the budget is met.
            let mut stmt = conn.prepare(AGE_SQL)?;
            collect_ids(&mut stmt, params![cutoff, allowance as i64 + 1])?
        };
        let ids = take_allowance(ids, &mut allowance, report);
        absorb(report, delete_ids(store, &ids)?);
        report.by_age = ids.len();
    }

    if policy.max_items > 0 && allowance > 0 {
        let ids = {
            let conn = store.conn();
            // The overflow, oldest first. It was `ORDER BY last_copied_at DESC
            // LIMIT -1 OFFSET n` — every overflow id, newest first — which with a
            // bounded pass would have removed the NEWEST of the overflow first and
            // read every one of them, a million ids, to remove a dozen.
            //
            // The spared clip is counted among the unpinned and never chosen, so it
            // takes one of the `max_items` places the overflow leaves, and the
            // newest of the others take the rest — "one of the N", whatever its
            // stamp (`TKT-057`). A spared pin is outside the count already, so it
            // costs the history no place.
            let unpinned = live_unpinned_on(&conn)?;
            let overflow = unpinned.saturating_sub(policy.max_items);
            let mut stmt = conn.prepare(OVERFLOW_SQL)?;
            collect_ids(&mut stmt, params![overflow.min(allowance as u64 + 1) as i64, spare])?
        };
        let ids = take_allowance(ids, &mut allowance, report);
        absorb(report, delete_ids(store, &ids)?);
        report.by_count = ids.len();
    }

    if policy.max_total_bytes > 0 {
        // One walk, and exact: each clip frees its cost (`store::cost`), so the oldest whose
        // costs bring the total under the budget are exactly the ones to remove — the
        // allowance plus one, to learn whether a backlog is left. Walked even with the
        // allowance spent by the phases above, for that one: a history still over with clips
        // to take is a backlog the drain must carry, not one left for the next copy. A walk
        // that runs out of candidates first — every clip pinned, or the spared one — leaves
        // the history over with nothing to take, which is not a backlog, or the drain would
        // pass forever over clips it may not remove.
        let ids = over_budget_ids(store, policy.max_total_bytes, allowance + 1, spare)?;
        let ids = take_allowance(ids, &mut allowance, report);
        absorb(report, delete_ids(store, &ids)?);
        report.by_bytes = ids.len();
    }

    // The banner's ledger: what the byte budget removed, and whether the history is
    // still over it after this pass. A budget switched off leaves nothing over.
    let over = policy.max_total_bytes > 0 && total_bytes(store)? > policy.max_total_bytes;
    let budget = if policy.max_total_bytes > 0 {
        policy.max_total_bytes
    } else {
        store.trims().current().map_or(0, |n| n.budget)
    };
    report.notice = store.trims().record(report.by_bytes, budget, over);

    if !report.is_empty() {
        tracing::debug!(
            "evicted {} clips ({} by age, {} by count, {} by bytes), {} blobs unlinked",
            report.removed_ids.len(),
            report.by_age,
            report.by_count,
            report.by_bytes,
            report.blobs_removed
        );
    }

    Ok(())
}

/// The unpinned history oldest first, each clip with its cost.
///
/// Read in order off `idx_clips_pinned_last_copied` (migrations 8 and 9), so the walk costs
/// the clips it removes. It was `LEFT JOIN … GROUP BY c.id ORDER BY c.last_copied_at`, which
/// materialised and sorted every unpinned clip before it could name the first — and with the
/// 999-item cap gone this walk runs over the whole history after every capture that crosses
/// the budget: 133 ms at 100,000 clips and 1,445 ms at 1,000,000 (debug) to remove one clip.
///
/// A clip on a board is never a candidate, as a pin is not ([`on_a_board!`]).
const BYTE_WALK_SQL: &str = concat!(
    "SELECT c.id, c.cost
           FROM clips c
          WHERE c.pinned = 0 AND NOT ", on_a_board!("c"), "
            AND c.deleted_at IS NULL AND c.id IS NOT ?1
          ORDER BY c.last_copied_at ASC, c.id ASC"
);

/// Oldest unpinned clips whose removal brings the total under `budget`, at most `at_most`.
///
/// Walks candidates rather than issuing one DELETE, because "delete until the running total
/// fits" is not expressible in SQL without a window function. Each is charged its cost, which
/// is exactly what removing it takes off the total — so the walk names the clips the budget
/// needs gone, no more and no fewer.
///
/// `spare` is never a candidate (see [`evict_sparing`]). Like a pin, it can leave the walk
/// over budget with nothing left to remove, and the loop's `break` on an exhausted cursor is
/// what makes that a stop rather than a spin.
fn over_budget_ids(
    store: &Store,
    budget: u64,
    at_most: usize,
    spare: Option<&str>,
) -> Result<Vec<String>> {
    let conn = store.conn();
    let mut total = census_on(&conn)?.live_cost;
    if total <= budget {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(BYTE_WALK_SQL)?;
    let mut rows = stmt.query(params![spare])?;

    let mut ids = Vec::new();
    while total > budget && ids.len() < at_most {
        let Some(row) = rows.next()? else { break };
        let id: String = row.get(0)?;
        let cost: i64 = row.get(1)?;
        total = total.saturating_sub(cost.max(0) as u64);
        ids.push(id);
    }
    Ok(ids)
}

/// Eviction off the capture path, on a thread of its own, until [`Store::stop_drain`].
///
/// It sleeps until there is work — launch; a capture whose own pass left a backlog or
/// gave way to this one ([`evict`]); a budget changed in Settings
/// ([`Store::wake_drain`]); or, while an age budget is on, `recheck` gone by, since a
/// clip ages past its date without anyone copying anything — and then runs passes until
/// one leaves no backlog, resting [`drain_rest`] between them. It was a pass every 2 s
/// forever, and every 25 ms during a backlog. `on_pass` hears every pass, so the caller
/// can emit `clip:removed` for its `removed_ids` and `history:trimmed` for its
/// `notice` — both empty on a pass that changed nothing.
///
/// Needed because a capture's own pass is bounded ([`EVICT_MAX_PER_PASS`]) and a
/// capture adds one clip of any size: the verifier copied sixty 1 MiB screenshots onto
/// 20,000 short clips at the budget and the store ended 59 MiB over, with 566 more
/// captures needed to fit.
///
/// Told to stop, it finishes the pass it is in — a dozen deletes, one transaction — and
/// returns without starting another; a rest or a sleep is cut short.
pub fn run_drain(
    store: &Store,
    policy: impl Fn() -> EvictionPolicy,
    mut on_pass: impl FnMut(&EvictionReport),
    gap: Duration,
    recheck: Duration,
) {
    let signal = store.drain_signal();
    loop {
        let ages = policy().purge_after_days > 0;
        if !signal.wait_for_work(ages.then_some(recheck)) {
            break;
        }
        // Cleared on the way out however the run ends — a panic in a pass included —
        // since a flag left set would have every capture leave its eviction to a drain
        // that is gone, and the history would grow without a bound.
        let _draining = signal.mark_draining();
        loop {
            let started = Instant::now();
            let pass = {
                let _one_pass_at_a_time = store.eviction_lock();
                let spare = signal.spared();
                evict_pass(store, &policy(), SystemTime::now(), spare.as_deref())
            };
            let backlog = match pass {
                Ok(report) => {
                    on_pass(&report);
                    report.backlog
                }
                Err(err) => {
                    // What it removed before it failed is gone all the same; say so.
                    if let StoreError::EvictionInterrupted { done, .. } = &err {
                        on_pass(done);
                    }
                    tracing::warn!("background eviction failed: {err}");
                    false
                }
            };
            // The rest is where a stop is heard between two passes.
            if !backlog || !signal.rest(drain_rest(gap, started.elapsed())) {
                break;
            }
        }
    }
}

/// How long the drain rests after a pass that took `pass`: twice as long as the pass,
/// and never less than `gap`, so it holds the store at most a third of the time
/// however slow a pass is at this depth. 32-clip passes 25 ms apart held it 79% of the
/// time at a million clips, and a panel open waited 49 ms for it (p50, the verifier)
/// against 1.4 ms with no backlog. Measured since (debug, `examples/depth_probe.rs`):
/// busy 33%, a panel open 1.4 ms at p50 and 51 ms at p90 — the p90 is a pass under way,
/// 56 ms there and most of it the byte walk's `COUNT(*)` — which the census
/// (migration 9) has since replaced with a one-row read.
pub fn drain_rest(gap: Duration, pass: Duration) -> Duration {
    gap.max(pass.saturating_mul(2))
}

/// How the capture path, Settings and shutdown reach [`run_drain`]. One per [`Store`];
/// see [`Store::stop_drain`] and [`Store::wake_drain`].
#[derive(Debug)]
pub struct DrainSignal {
    /// Set by [`Store::stop_drain`] and never cleared.
    stopped: AtomicBool,
    /// The drain is working through a backlog, mid-pass or resting between two, so a
    /// capture leaves the eviction to it ([`evict`]).
    draining: AtomicBool,
    /// Work is waiting. Starts set, so the drain makes one pass at launch: a budget
    /// lowered, or a history grown past one, while Dibs was not running.
    pending: std::sync::Mutex<bool>,
    changed: Condvar,
    /// The clip the last capture stored ([`evict_sparing`]), which every pass spares until
    /// the next capture names another — the drain's included, since a capture that gives way
    /// to the drain hands it the eviction that would have spared the copy (`TKT-057`).
    spared: std::sync::Mutex<Option<String>>,
}

impl Default for DrainSignal {
    fn default() -> Self {
        Self {
            stopped: AtomicBool::new(false),
            draining: AtomicBool::new(false),
            pending: std::sync::Mutex::new(true),
            changed: Condvar::new(),
            spared: std::sync::Mutex::new(None),
        }
    }
}

impl DrainSignal {
    /// Spare `id` from every pass until another capture names another clip.
    fn spare(&self, id: &str) {
        *self.spared.lock().unwrap_or_else(|p| p.into_inner()) = Some(id.to_owned());
    }

    /// The clip the last capture stored, if any capture has.
    fn spared(&self) -> Option<String> {
        self.spared.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub(crate) fn wake(&self) {
        *self.pending() = true;
        self.changed.notify_all();
    }

    pub(crate) fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        // Taken and released before the notify, so a drain between its check of the
        // flag and its wait cannot sleep through this.
        drop(self.pending());
        self.changed.notify_all();
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    fn is_draining(&self) -> bool {
        self.draining.load(Ordering::SeqCst)
    }

    /// Mark a run of passes, until the guard drops.
    fn mark_draining(&self) -> Draining<'_> {
        self.draining.store(true, Ordering::SeqCst);
        Draining(&self.draining)
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, bool> {
        self.pending.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Block until a wake, or `recheck` gone by; `false` once stopped.
    fn wait_for_work(&self, recheck: Option<Duration>) -> bool {
        let until = recheck.map(|d| Instant::now() + d);
        let mut pending = self.pending();
        loop {
            if self.is_stopped() {
                return false;
            }
            if *pending {
                *pending = false;
                return true;
            }
            pending = match until {
                None => self.changed.wait(pending).unwrap_or_else(|p| p.into_inner()),
                Some(until) => {
                    let now = Instant::now();
                    if now >= until {
                        return true;
                    }
                    self.changed.wait_timeout(pending, until - now).unwrap_or_else(|p| p.into_inner()).0
                }
            };
        }
    }

    /// Rest `pause` between two passes of a backlog; `false` if stopped first. A wake
    /// does not cut it short: captures are what wake the drain, and they are what the
    /// rest is for.
    fn rest(&self, pause: Duration) -> bool {
        let until = Instant::now() + pause;
        let mut pending = self.pending();
        loop {
            if self.is_stopped() {
                return false;
            }
            let now = Instant::now();
            if now >= until {
                return true;
            }
            pending = self.changed.wait_timeout(pending, until - now).unwrap_or_else(|p| p.into_inner()).0;
        }
    }

    /// Whether a wake is waiting, taking it.
    #[cfg(test)]
    pub(crate) fn take_wake(&self) -> bool {
        std::mem::take(&mut *self.pending())
    }
}

/// [`DrainSignal::mark_draining`]'s guard.
struct Draining<'a>(&'a AtomicBool);

impl Drop for Draining<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// The age budget's candidates, oldest first: `idx_clips_pinned_last_copied` read
/// backwards, which since migration 8 carries the id too, so no row is sorted.
/// A clip on a board is never a candidate, as a pin is not ([`on_a_board!`]).
const AGE_SQL: &str = concat!(
    "SELECT id FROM clips
                  WHERE pinned = 0 AND NOT ", on_a_board!("clips"), "
                    AND deleted_at IS NULL AND last_copied_at < ?1
                  ORDER BY last_copied_at ASC, id ASC
                  LIMIT ?2"
);

/// The count budget's overflow, oldest first, read the same way — never the spared `?2`.
///
/// The spared clip is filtered out rather than sorted first, because a sort key no index
/// holds turns this into a sort of the whole history on every capture (asserted by
/// `the_count_phase_walks_the_recency_index_rather_than_sorting_the_whole_history`). With
/// nothing spared, `id IS NOT NULL` is every row.
///
/// A clip on a board is never a candidate, as a pin is not ([`on_a_board!`]), and
/// [`live_unpinned_on`] leaves it out of the count the overflow is measured from.
const OVERFLOW_SQL: &str = concat!(
    "SELECT id FROM clips
                  WHERE pinned = 0 AND NOT ", on_a_board!("clips"), "
                    AND deleted_at IS NULL AND id IS NOT ?2
                  ORDER BY last_copied_at ASC, id ASC
                  LIMIT ?1"
);

/// The most clips one eviction pass may remove, across all three budgets — a
/// capture's pass and each of the drain's.
///
/// A pass holds the store's one connection for its deletes, so its length is how
/// long a copy waits to be recorded, or a panel to open. Measured by the verifier at
/// a million clips with secure-delete on (migration 8), a delete costs ~2.1 ms, and
/// one pass 4 MiB over the byte budget removed 5,690 clips in 12.1 s; thirty-two
/// clips a pass, 25 ms apart, then held the store 79% of the time while a backlog
/// drained. Twelve is a ~25 ms transaction there, in a pass measured at 56 ms (p50) —
/// the rest was the byte walk's `COUNT(*)`, 33 ms at that depth, which a pass of any
/// size paid until the census (migration 9) replaced it. A budget that needs more is met by
/// the passes after it (`EvictionReport::backlog`) — not by the next captures alone:
/// a capture adds one clip and may remove twelve, which drains a count or an age
/// backlog but not a byte one, because the clip it adds can be any size — sixty 1 MiB
/// copies over short text left the store 59 MiB over (the verifier, round 3). So
/// [`run_drain`] carries every backlog off the capture path. A budget lowered by a
/// long way (a million clips to "keep 999") is drained the same way, over minutes;
/// saying so before it starts is the confirmation DIBS-078 #9 already asks for.
pub const EVICT_MAX_PER_PASS: usize = 12;

/// Keep the first `allowance` of `ids` — they arrive oldest first, and one past the
/// allowance where there are more — and mark the backlog if anything was left.
fn take_allowance(
    mut ids: Vec<String>,
    allowance: &mut usize,
    report: &mut EvictionReport,
) -> Vec<String> {
    if ids.len() > *allowance {
        ids.truncate(*allowance);
        report.backlog = true;
    }
    *allowance -= ids.len();
    ids
}

fn collect_ids(
    stmt: &mut rusqlite::Statement<'_>,
    params: impl rusqlite::Params,
) -> Result<Vec<String>> {
    let rows = stmt.query_map(params, |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
}

fn absorb(report: &mut EvictionReport, other: EvictionReport) {
    report.removed_ids.extend(other.removed_ids);
    report.blobs_removed += other.blobs_removed;
    report.backlog |= other.backlog;
}

/// Clear the history — everything, or everything the user has not kept.
///
/// `keep_pinned` defaults the caller toward the safe answer, and the UI should
/// pass `true` unless the user asked for otherwise in those words. A pin is no
/// longer just "show this at the top": since naming implies pinning, a pinned
/// clip is very likely a credential the user deliberately saved and named, and
/// a hidden one — always pinned — is erased at once rather than held, so it is
/// the one part of a clear that ⌘Z cannot repair. Maccy draws the same
/// distinction with separate "Clear" and "Clear all" items, and it is the right
/// one — the destructive option should have to be chosen, not defaulted into.
///
/// Into the delete window, as one batch, so one ⌘Z puts the whole clear back
/// (`store::trash`). The window's purge erases rows and blobs together through
/// [`delete_ids`] — a row-only clear is how a database empties while the disk
/// stays full, and a clear that never erased would be Maccy's DL-07.
///
/// Live clips only: the previous clear's window is not this clear's to re-stamp.
///
/// A Clear killed part-way is finished at the next launch (`trash::clear_history`).
pub fn clear(store: &Store, keep_pinned: bool) -> Result<super::trash::Discarded> {
    super::trash::clear_history(store, keep_pinned, SystemTime::now())
}

/// Delete rows, then unlink their blobs.
///
/// **Rows first, files second, and never the other way round.** If the
/// transaction rolled back after the files were gone, the database would hold
/// clips the user can see and cannot paste. In the opposite order the worst case
/// is a leaked file, which [`sweep_at_launch`] reclaims.
///
/// A failed unlink is logged, not propagated: a file the OS will not let us
/// remove is not a reason to abandon an eviction pass that has already freed
/// the database.
///
/// `pub(super)` for `store::trash`, whose purge and hidden-clip path are the
/// two erasures that are not budgets.
pub(super) fn delete_ids(store: &Store, ids: &[String]) -> Result<EvictionReport> {
    erase(store, ids, None)
}

/// [`delete_ids`] for rows that are **still** in the delete window, stamped before
/// `cutoff`, at the moment of the `DELETE` — the purge's and the erase-now verbs' door.
///
/// The condition is on the statement rather than on the query that chose the ids, because
/// the store is one connection behind a mutex that is released between the two: a ⌘Z or a
/// re-copy landing in that gap would otherwise have its just-restored clip erased.
pub(super) fn erase_held_before(
    store: &Store,
    ids: &[String],
    cutoff: &str,
) -> Result<EvictionReport> {
    erase(store, ids, Some(cutoff))
}

/// The fewest rows an erasure ever takes the bulk path for — the floor of
/// [`bulk_erase_threshold`], which is where every small history sits.
pub(super) const BULK_ERASE_MIN: usize = 64;

/// How many live rows each extra row of the bulk threshold buys — see
/// [`bulk_erase_threshold`].
const ROWS_PER_BULK_THRESHOLD_ROW: u64 = 400;

/// From how many rows an erasure stops paying FTS5's per-row `secure-delete` and rebuilds the
/// search index once with `optimize` instead, for a table of `live_rows`.
///
/// **Relative to the history, because `optimize` is.** It rewrites the whole remaining index,
/// so the bulk path costs about the same whatever it erases, and that cost grows with the
/// history: ~0.13 s at 20k rows and ~0.55 s at 100k (verifier, re-measured), about 5.5 µs a
/// live row. The per-row path costs ~2.5 ms a clip at 100k. Break-even is the ratio — ~75–100
/// rows at 20k, ~220 at 100k — which is about `live_rows / 450`; `/ 400` rounds toward the bulk
/// path, the cheaper mistake (a too-early bulk costs at most one `optimize`; a too-late per-row
/// erase costs milliseconds a clip). The floor of 64 holds below ~25k rows, where both paths
/// are a fraction of a second and the per-row cost per clip is lower.
pub(super) fn bulk_erase_threshold(live_rows: u64) -> usize {
    let scaled = usize::try_from(live_rows / ROWS_PER_BULK_THRESHOLD_ROW).unwrap_or(usize::MAX);
    scaled.max(BULK_ERASE_MIN)
}

/// The one erasure body: rows, then files.
///
/// **Two ways to keep an erased clip's terms out of the search index, chosen by size.** FTS5's
/// `secure-delete` (on for this index since migration 8) removes a row's terms as the row goes,
/// which is right for a single delete or an eviction — and costs about a millisecond a row on
/// a 20k-clip history, growing with the index, so erasing a whole history row by row held the
/// store's lock for 22 s at 20k (measured; the verifier saw 25.5 s) and would hold it for
/// minutes at 100k, long enough for macOS to kill Dibs at logout mid-transaction with
/// nothing erased. So from [`bulk_erase_threshold`] rows the same transaction turns it off, deletes,
/// runs FTS5's `optimize` — which merges every segment into one, dropping the deleted rows'
/// terms rather than tombstoning them, and frees the old segment pages for `secure_delete` to
/// overwrite — and turns it back on. One transaction, so a crash can never leave the index
/// with `secure-delete` off.
fn erase(store: &Store, ids: &[String], held_before: Option<&str>) -> Result<EvictionReport> {
    if ids.is_empty() {
        return Ok(EvictionReport::default());
    }

    let mut paths: Vec<PathBuf> = Vec::new();
    let mut removed_ids = Vec::with_capacity(ids.len());

    {
        let mut guard = store.conn();
        let tx = guard.transaction()?;
        // Read in the same transaction as the erase, before it: the threshold is about the
        // index `optimize` would rewrite, which is this table as it stands — the census's
        // rows (migration 9). Below the floor the count cannot change the answer, so it is
        // not read.
        let bulk = ids.len() >= BULK_ERASE_MIN && {
            let rows = census_on(&tx)?.rows;
            ids.len() >= bulk_erase_threshold(rows)
        };
        if bulk {
            erase_in_bulk(&tx, ids, held_before, &mut removed_ids, &mut paths)?;
        } else {
            let mut select = tx.prepare(
                "SELECT file_path FROM clip_flavors WHERE clip_id = ?1 AND file_path IS NOT NULL",
            )?;
            let mut delete = tx.prepare(
                "DELETE FROM clips WHERE id = ?1
                   AND (?2 IS NULL OR (deleted_at IS NOT NULL AND deleted_at < ?2))",
            )?;

            for id in ids {
                let found = select
                    .query_map([id], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<String>>>()?;
                // Files only for a row this call removed: a row the guard spared keeps them.
                if delete.execute(params![id, held_before])? > 0 {
                    removed_ids.push(id.clone());
                    paths.extend(found.into_iter().map(PathBuf::from));
                }
            }
        }
        tx.commit()?;
    }

    let mut blobs_removed = 0;
    for path in &paths {
        match std::fs::remove_file(path) {
            Ok(()) => blobs_removed += 1,
            // Already gone is success: the goal is "no file here", not "we
            // were the one who removed it".
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!("could not unlink blob {}: {e}", path.display()),
        }
        remove_dir_if_empty(path.parent());
    }

    Ok(EvictionReport {
        removed_ids,
        blobs_removed,
        ..Default::default()
    })
}

/// [`erase`]'s bulk half, inside the caller's transaction: set-based rather than three
/// statements and a trigger per row, which was most of what was left after `secure-delete`
/// came off (2.3 s → see `erase`).
///
/// The ids go into a TEMP table, the guard is applied to them once — the caller holds the only
/// connection, so nothing can change between that and the deletes — and then the index rows,
/// the file paths and the clip rows are each one statement. The index rows go first so the
/// per-row delete trigger on `clips` finds nothing left to do.
fn erase_in_bulk(
    tx: &rusqlite::Transaction<'_>,
    ids: &[String],
    held_before: Option<&str>,
    removed_ids: &mut Vec<String>,
    paths: &mut Vec<PathBuf>,
) -> Result<()> {
    tx.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS erasing (id TEXT PRIMARY KEY, rid INTEGER);
         DELETE FROM temp.erasing;
         INSERT INTO clip_search(clip_search, rank) VALUES('secure-delete', 0);",
    )?;
    {
        let mut add = tx.prepare("INSERT OR IGNORE INTO temp.erasing (id) VALUES (?1)")?;
        for id in ids {
            add.execute([id])?;
        }
    }
    tx.execute(
        "DELETE FROM temp.erasing WHERE NOT EXISTS (
             SELECT 1 FROM clips c
              WHERE c.id = temp.erasing.id
                AND (?1 IS NULL OR (c.deleted_at IS NOT NULL AND c.deleted_at < ?1)))",
        [held_before],
    )?;
    tx.execute(
        "UPDATE temp.erasing SET rid = (SELECT rowid FROM clips WHERE clips.id = temp.erasing.id)",
        [],
    )?;
    {
        let mut stmt = tx.prepare("SELECT id FROM temp.erasing ORDER BY rowid")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        removed_ids.extend(rows.collect::<rusqlite::Result<Vec<String>>>()?);
        let mut stmt = tx.prepare(
            "SELECT file_path FROM clip_flavors
              WHERE file_path IS NOT NULL AND clip_id IN (SELECT id FROM temp.erasing)",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for path in rows {
            paths.push(PathBuf::from(path?));
        }
    }
    tx.execute_batch(
        "DELETE FROM clip_search WHERE rowid IN (SELECT rid FROM temp.erasing);
         DELETE FROM clips WHERE id IN (SELECT id FROM temp.erasing);
         DELETE FROM temp.erasing;
         INSERT INTO clip_search(clip_search) VALUES('optimize');
         INSERT INTO clip_search(clip_search, rank) VALUES('secure-delete', 1);",
    )?;
    Ok(())
}

/// A blob directory is per-clip, so once its last file is gone the directory is
/// litter. `remove_dir` only succeeds on an empty directory, which is exactly
/// the check we want and saves reading it first.
fn remove_dir_if_empty(dir: Option<&Path>) {
    if let Some(dir) = dir {
        let _ = std::fs::remove_dir(dir);
    }
}

/// Where a clip's on-disk flavors live: one directory per clip, under `root`.
///
/// A directory per clip rather than a flat namespace so that deleting a clip is
/// a bounded operation and an orphan sweep can attribute every file to a clip id
/// by its path alone.
pub fn blob_dir_for(root: &Path, clip_id: &str) -> PathBuf {
    root.join("blobs").join(clip_id)
}

/// The root every blob directory lives under.
pub fn blob_root(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("blobs")
}

/// Every blob file no `clip_flavors` row refers to, unlinked, with **none** of the launch
/// sweep's guards — for the tests that assert an erasure or an eviction left nothing for a
/// sweep to find. Production never calls it: [`sweep_at_launch`] is the only sweep that runs,
/// and it moves orphans aside rather than unlinking them, and only for a store that owns the
/// files beside it ([`sweep_blobs`]).
#[cfg(test)]
pub(crate) fn sweep_orphaned_blobs(store: &Store, app_data_dir: &Path) -> Result<usize> {
    let mut found = Vec::new();
    collect_files(&blob_root(app_data_dir), &mut found);
    let referenced = referenced_blob_keys(store)?;
    let mut removed = 0;
    for path in found {
        if blob_key(&path).is_some_and(|key| referenced.contains(&key)) {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
        remove_dir_if_empty(path.parent());
    }
    Ok(removed)
}

/// How recent a file the launch sweep leaves alone: ten minutes.
///
/// A capture writes its blobs and then inserts the row that names them, so for a
/// moment every blob it writes is an orphan by this module's definition — and the
/// sweep runs while capture runs, in this process and, through a handover
/// (`instance.rs`), in the predecessor still finishing its last copy. A capture
/// takes seconds at worst; the margin is the rest. An orphan younger than this,
/// from a crash just before launch, is swept at the next one.
pub const SWEEP_SPARES_FILES_NEWER_THAN: Duration = Duration::from_secs(10 * 60);

/// How long an orphan the sweep moved aside is kept before it is deleted: a week, the delete
/// window's own default (`clipboard.keepDeletedForDays`).
///
/// The sweep's verdict is "no row names this file", and it can be wrong about a history the
/// store cannot see — every guard in [`sweep_blobs`] exists because one such case was found. So
/// a file is moved into [`ORPHANS_DIR`] rather than unlinked: under a folder named for the
/// second it was moved, in its clip's directory, by its own name. A wrong verdict is then a
/// `mv` back into `blobs/` for a week, not a loss — unless the user erases everything first,
/// which takes the held files with the rest (`trash::forget_everything`).
pub const ORPHANS_KEPT_FOR: Duration = Duration::from_secs(7 * 86_400);

/// Where swept orphans wait out [`ORPHANS_KEPT_FOR`]: beside `blobs/`, never inside it, so a
/// held file is never judged again.
pub const ORPHANS_DIR: &str = "blobs-orphaned";

/// Left beside the database by the launch that opened a copy taken before a migration and put
/// back by hand (`migrations::is_a_copy_put_back`) — the newer-version alert's way back. Its
/// modification time is that launch's, and no blob file from before it is ever an orphan
/// ([`sweep_blobs`]).
///
/// **Why.** The copy's rows are the history as it was before the upgrade. Every clip captured
/// since is named only by the newer history the user moved somewhere else, as the alert told
/// them to, so to this store each of its files is named by nothing — and the sweep took them a
/// few launches later, when there were few enough to pass its share cap, and deleted them a week
/// after that. They are the newer history's files, and the user may put it back. Not "skip one
/// sweep": the next launch's would take them all the same. Every file from before the restore is
/// spared for good, which also spares that history's crash orphans — disk, not data.
pub const RESTORED_MARKER: &str = "restored-from-a-copy";

/// Write [`RESTORED_MARKER`] beside the store, now. Logged, never fatal: without it the only cost
/// is the sweep's, and the sweep's mass guard still stands.
pub(super) fn mark_restored(dir: &Path) {
    let said = format!(
        "{}\nThe history here was opened from a copy taken before a migration and put back by hand. \
         Blob files from before then are named by the history it replaced, and are never swept.\n",
        now_iso8601()
    );
    match crate::private_files::write(&dir.join(RESTORED_MARKER), said.as_bytes()) {
        Ok(_) => tracing::warn!(
            "the history was opened from a copy put back by hand; blob files from before now are \
             left out of the orphan sweep for good"
        ),
        Err(e) => tracing::error!("could not mark the history as opened from a copy: {e}"),
    }
}

/// When the history was last opened from a copy put back by hand, if it ever was.
fn restored_at(dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(dir.join(RESTORED_MARKER)).and_then(|m| m.modified()).ok()
}

/// The most orphans one sweep moves aside: 64, or a tenth of the files under the root if that
/// is more. Beyond it the sweep moves nothing and says so.
///
/// Orphans arrive a few at a time — a crash mid-capture leaves one clip's files, a killed
/// eviction pass at most `EVICT_MAX_PER_PASS` (12) clips' — so 64 is several interrupted writes
/// even in a small history, and a tenth scales that to a large one. A sweep that would take
/// more is far likelier looking at a database that no longer describes this folder than at
/// that many interrupted writes, and a moved file is a clip that no longer pastes. What it
/// costs: an erase of a whole history killed after its rows and before its unlinks is left
/// on disk, logged with its count.
pub const MASS_SWEEP_FLOOR: usize = 64;

/// What one sweep did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlobSweep {
    /// Nothing was touched, and why — logged, because a sweep that never runs is otherwise
    /// invisible.
    Skipped(String),
    /// `held` orphans moved into [`ORPHANS_DIR`]; `expired` of its folders deleted, having
    /// been kept for [`ORPHANS_KEPT_FOR`].
    Swept { held: usize, expired: usize },
}

/// Sweep the blob root once, on a thread of its own — what `lib.rs` runs at launch, once the
/// store is open and its migrations have run. See [`sweep_blobs`] for what it will and will
/// not touch.
///
/// It had no caller. Its doc comment, `capture::pipeline` and `lib.rs` all relied on it as the
/// backstop, and so every file it exists for stayed on disk for good: a crash between a blob's
/// write and its row, a `store_flavors` that died of a full disk part-way, and an erasure that
/// committed its rows and was killed before it unlinked — "clear history when Dibs quits"
/// cut short by a logout, or a hidden screenshot's erase. The byte budget counts clips, so none
/// of it was counted either. Off the main thread because the walk is a `read_dir` per clip with
/// a file.
pub fn sweep_at_launch(
    store: std::sync::Arc<Store>,
    app_data_dir: PathBuf,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    let cutoff = SystemTime::now()
        .checked_sub(SWEEP_SPARES_FILES_NEWER_THAN)
        .unwrap_or(UNIX_EPOCH);
    std::thread::Builder::new()
        .name("dibs-sweep".into())
        .spawn(move || match sweep_blobs(&store, &app_data_dir, cutoff, &SystemTime::now) {
            Ok(BlobSweep::Swept { held, expired }) if held + expired > 0 => tracing::info!(
                "moved {held} orphaned blob files to {ORPHANS_DIR}, deleted {expired} folders of them older than a week"
            ),
            Ok(BlobSweep::Swept { .. }) => {}
            Ok(BlobSweep::Skipped(why)) => tracing::warn!("orphaned blob files were not swept: {why}"),
            Err(e) => tracing::warn!("could not sweep orphaned blob files: {e}"),
        })
}

/// Move aside the blob files no row names, and delete what was moved aside a week ago.
///
/// **Only for a store that owns the files beside it.** After `recovery` moves a damaged
/// database aside and opens an empty one, every blob is unreferenced — the quarantined history
/// is what names them — and a sweep that trusted the empty store took every image and long
/// text it had, at that launch and every later one. The same holds for a store in memory
/// standing in for a history that could not be opened, a missing or zero-length `dibs.db`
/// that opened empty, and anything else that leaves the rows describing some other folder. So
/// it does nothing, and says why ([`BlobSweep::Skipped`]), when:
///
/// - the store is not [`Store::sweepable`], or does not live in `app_data_dir`;
/// - a quarantined database is beside it (`recovery::quarantine_beside`) — at the launch that
///   moved it aside and at every one after, until the user deals with it;
/// - no row names any file while files are there;
/// - more than [`MASS_SWEEP_FLOOR`], or a tenth of the files, would go.
///
/// And whatever else holds, a file from before the history was last opened from a copy put back
/// by hand ([`RESTORED_MARKER`]) is never an orphan: the history the copy replaced names it.
///
/// A file counts as old only if it was modified before both `cutoff` (the launch, less
/// [`SWEEP_SPARES_FILES_NEWER_THAN`]) and `clock()` less that margin, read as it is judged: a
/// wall clock set back after launch would otherwise make a blob written a second ago look as
/// old as the launch. A file whose age cannot be read is left alone.
///
/// A file is matched to its row by its place under the root — its clip's directory and its own
/// name — rather than by the absolute path the row stores, so a database back under another
/// root (a renamed home folder) still names its files. The root is walked before the database
/// is asked, so a file is judged only against rows committed after it was found.
pub fn sweep_blobs(
    store: &Store,
    app_data_dir: &Path,
    cutoff: SystemTime,
    clock: &dyn Fn() -> SystemTime,
) -> Result<BlobSweep> {
    if !store.sweepable() || store.dir() != Some(app_data_dir) {
        return Ok(BlobSweep::Skipped(
            "the store is not the history these files belong to — it is in memory, lives \
             elsewhere, or replaced a database that was moved aside"
                .into(),
        ));
    }
    if super::recovery::quarantine_beside(app_data_dir) {
        return Ok(BlobSweep::Skipped(
            "a quarantined database is beside them, and its rows may name them".into(),
        ));
    }

    let root = blob_root(app_data_dir);
    let mut found = Vec::new();
    collect_files(&root, &mut found);
    let referenced = referenced_blob_keys(store)?;
    if !found.is_empty() && referenced.is_empty() {
        return Ok(BlobSweep::Skipped(format!(
            "no row names any of the {} files under the blob root",
            found.len()
        )));
    }

    let restored = restored_at(app_data_dir);
    let orphans: Vec<&PathBuf> = found
        .iter()
        .filter(|path| !blob_key(path).is_some_and(|key| referenced.contains(&key)))
        .filter(|path| {
            let live = clock()
                .checked_sub(SWEEP_SPARES_FILES_NEWER_THAN)
                .unwrap_or(UNIX_EPOCH);
            // Not the link's target: `collect_files` already refused every symlink.
            std::fs::symlink_metadata(path)
                .and_then(|m| m.modified())
                .is_ok_and(|modified| {
                    modified <= cutoff.min(live) && restored.is_none_or(|restored| modified > restored)
                })
        })
        .collect();
    let allowed = MASS_SWEEP_FLOOR.max(found.len() / 10);
    if orphans.len() > allowed {
        return Ok(BlobSweep::Skipped(format!(
            "{} of the {} files under the blob root are named by no row, more than the {allowed} \
             a sweep moves",
            orphans.len(),
            found.len()
        )));
    }

    let now = clock();
    let held_dir = app_data_dir.join(ORPHANS_DIR).join(unix_seconds(now).to_string());
    let mut held = 0;
    for path in orphans {
        let (Some(clip), Some(name)) = (path.parent().and_then(Path::file_name), path.file_name())
        else {
            continue;
        };
        let target = held_dir.join(clip).join(name);
        if target.exists() {
            continue;
        }
        let moved = target
            .parent()
            .map_or(Ok(()), crate::private_files::create_dir_all)
            .and_then(|()| std::fs::rename(path, &target));
        match moved {
            Ok(()) => held += 1,
            Err(e) => tracing::warn!("could not move orphan {} aside: {e}", path.display()),
        }
        remove_dir_if_empty(path.parent());
    }

    Ok(BlobSweep::Swept {
        held,
        expired: expire_orphans(app_data_dir, now),
    })
}

/// Delete the folders of [`ORPHANS_DIR`] moved aside at least [`ORPHANS_KEPT_FOR`] before
/// `now`, by the second each is named for. A clock set back keeps them longer, never shorter.
/// A name that is not a second, or an entry that is not a directory, is not ours and stays.
fn expire_orphans(app_data_dir: &Path, now: SystemTime) -> usize {
    let Ok(entries) = std::fs::read_dir(app_data_dir.join(ORPHANS_DIR)) else {
        return 0;
    };
    let now = unix_seconds(now);
    let mut expired = 0;
    for entry in entries.flatten() {
        let Some(moved) = entry.file_name().to_str().and_then(|n| n.parse::<u64>().ok()) else {
            continue;
        };
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        if moved.saturating_add(ORPHANS_KEPT_FOR.as_secs()) <= now {
            match std::fs::remove_dir_all(entry.path()) {
                Ok(()) => expired += 1,
                Err(e) => tracing::warn!("could not delete {}: {e}", entry.path().display()),
            }
        }
    }
    expired
}

/// Delete every folder of [`ORPHANS_DIR`] now, whatever its age — for an erase of everything
/// (`trash::forget_everything`): a held file is a clip's bytes the user has asked to be gone.
/// Logged, never fatal; nothing there is not a problem.
pub(crate) fn forget_orphans(app_data_dir: &Path) {
    let held = app_data_dir.join(ORPHANS_DIR);
    match std::fs::remove_dir_all(&held) {
        Ok(()) => tracing::info!("removed the orphaned blob files held at {}", held.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!("could not remove {}: {e}", held.display()),
    }
}

/// Remove every blob file under `app_data_dir`'s root that no row of `store` names, and each
/// clip directory it empties — for an erase of everything (`trash::forget_everything`, and the
/// launch that finishes one), never for housekeeping. Returns how many files went.
///
/// **What it takes, and why that is the history the user asked to forget.** Once the erase has
/// removed every row, the files no row names are the ones only something else names: a
/// quarantined history's (`recovery`) — the sweep stands down while one is beside the store, so
/// they were never reclaimed — an erase cut short before its unlinks, a crash between a file and
/// its row. Each is a clip's bytes from before the erase.
///
/// **What it never takes: the live history's files.** A row that names a file keeps it, matched
/// as the sweep matches them ([`blob_key`]), and a capture's files are named by nothing until its
/// row commits — so the walk and the read of the rows happen under [`Store::blob_lock`], which a
/// capture holds from its first file to its row. A copy that landed during the erase is in the
/// rows by the time they are read, and one that starts after waits for the walk to end. None of
/// the sweep's guards apply: they exist because a sweep's verdict can be wrong about a history
/// it cannot see, and here the user has asked for every history to go. Never follows a symlink
/// (`collect_files`).
pub(crate) fn forget_unnamed_blobs(store: &Store, app_data_dir: &Path) -> Result<usize> {
    let _blobs = store.blob_lock();
    let mut found = Vec::new();
    collect_files(&blob_root(app_data_dir), &mut found);
    if found.is_empty() {
        return Ok(0);
    }
    let referenced = referenced_blob_keys(store)?;
    let mut removed = 0;
    for path in found {
        if blob_key(&path).is_some_and(|key| referenced.contains(&key)) {
            continue;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => removed += 1,
            Err(e) => tracing::warn!("could not remove {}: {e}", path.display()),
        }
        remove_dir_if_empty(path.parent());
    }
    Ok(removed)
}

fn unix_seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Every file the rows name, by [`blob_key`].
fn referenced_blob_keys(store: &Store) -> Result<HashSet<(std::ffi::OsString, std::ffi::OsString)>> {
    let conn = store.conn();
    let mut stmt = conn.prepare("SELECT file_path FROM clip_flavors WHERE file_path IS NOT NULL")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows
        .filter_map(std::result::Result::ok)
        .filter_map(|path| blob_key(Path::new(&path)))
        .collect())
}

/// Where a blob sits under the root — its clip's directory and its own name — which is
/// how the sweep matches a file to the row that names it.
fn blob_key(path: &Path) -> Option<(std::ffi::OsString, std::ffi::OsString)> {
    Some((path.parent()?.file_name()?.to_owned(), path.file_name()?.to_owned()))
}

/// Collect every regular file under `dir`, **never following a symlink**.
///
/// The distinction is the difference between a housekeeping sweep and a data
/// loss bug. The caller unlinks everything this returns that the database does
/// not reference, so whatever this walks into is deleted. `Path::is_dir()`
/// follows symlinks, so a link at `blobs/anything -> ~/Documents` would be
/// recursed into, and every file under it is by definition unreferenced.
///
/// `DirEntry::file_type()` is the fix: on Unix it comes from the directory entry
/// itself and describes the link, not its target. A symlink is skipped outright
/// — Dibs never creates one here, so anything we find is not ours.
fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        // Without a file type we cannot prove the entry is not a link, so leave
        // it alone. An un-swept orphan costs disk; a wrong unlink costs data.
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            tracing::warn!("skipping symlink in the blob tree: {}", entry.path().display());
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            collect_files(&path, out);
        } else if file_type.is_file() {
            out.push(path);
        }
    }
}

/// Every column [`row_to_clip`] reads, in order. One constant so a column
/// added to one query and forgotten in another is impossible.
///
/// The columns rather than a whole `SELECT`, because `store::search` appends a
/// thirteenth expression (the indexed body) to this same list and a fixed prefix
/// is what lets it: `row_to_clip` reads 0..12 wherever the row came from.
pub(super) const CLIP_COLUMNS: &str = "c.id, c.kind, c.hash, c.preview_text, c.source_bundle_id,
                                       c.source_name, c.first_copied_at, c.last_copied_at,
                                       c.copy_count, c.pinned, c.pin_alias, c.meta_json";

pub(super) fn row_to_clip(row: &rusqlite::Row<'_>) -> rusqlite::Result<Clip> {
    let kind: String = row.get(1)?;
    let meta_json: String = row.get(11)?;
    let parsed_meta = serde_json::from_str::<Value>(&meta_json).ok();
    let secrecy = secrecy_from_value(parsed_meta.as_ref());
    // Do not hand damaged metadata or the row's old preview to the webview. A synthesized secret
    // marker makes every full-row consumer agree with the compact gate until repair can decide
    // what the document meant.
    let (meta, preview_text) = if secrecy.malformed {
        (serde_json::json!({ META_SECRET_KEY: true }), String::new())
    } else {
        (
            parsed_meta.expect("a well-formed secrecy document has parsed metadata"),
            row.get(3)?,
        )
    };

    Ok(Clip {
        id: row.get(0)?,
        // A kind this build does not know means the database was written by a
        // newer one. Falling back to Text keeps the clip visible and pasteable
        // rather than hiding a row the user knows they copied.
        kind: ClipKind::from_str_opt(&kind).unwrap_or(ClipKind::Text),
        hash: row.get(2)?,
        preview_text,
        flavors: Vec::new(),
        source: ClipSource {
            bundle_id: row.get(4)?,
            app_name: row.get(5)?,
        },
        first_copied_at: row.get(6)?,
        last_copied_at: row.get(7)?,
        copy_count: row.get::<_, i64>(8)?.max(0) as u32,
        pinned: row.get::<_, i64>(9)? != 0,
        pin_alias: row.get(10)?,
        meta,
    })
}

/// A clip's flavours in the order the copy brought them, as `paste_sources` reads them — the order
/// the preview's types row lists and `get_clip_image` chooses by. By UTI, which is what the primary
/// key's index answers without the `ORDER BY`, the row listed every clip alphabetically.
pub(super) fn load_flavors(conn: &Connection, clip_id: &str) -> Result<Vec<ClipFlavor>> {
    let mut stmt = conn.prepare(
        "SELECT uti, byte_size, inline_blob IS NOT NULL FROM clip_flavors WHERE clip_id = ?1
          ORDER BY rowid",
    )?;
    let rows = stmt.query_map([clip_id], |row| {
        Ok(ClipFlavor {
            uti: row.get(0)?,
            byte_size: row.get::<_, i64>(1)?.max(0) as u64,
            inline: row.get::<_, i64>(2)? != 0,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<ClipFlavor>>>()?)
}

// ── timestamps ───────────────────────────────────────────────────────────────
//
// ISO 8601 UTC strings are the storage format (spec §5.1), so their formatter
// lives with the storage code. Hand-rolled rather than pulling in `chrono`: the
// whole requirement is "format seconds-since-epoch as
// YYYY-MM-DDTHH:MM:SSZ", the algorithm is 20 lines and fully testable, and a
// date-time crate is a large dependency to add to a version set for it.
//
// Fixed-width and second-resolution on purpose. Every comparison in this module
// is a *string* comparison — `last_copied_at < cutoff` — which is only
// equivalent to a chronological one while every timestamp has the same shape.
// Adding fractional seconds later would silently break ordering against rows
// written without them, so ties are broken on the uuidv7 id instead.

/// Now, as the string that goes in `first_copied_at` / `last_copied_at`.
pub fn now_iso8601() -> String {
    iso8601(SystemTime::now())
}

/// Format an instant as `YYYY-MM-DDTHH:MM:SSZ`.
///
/// Times before the epoch clamp to it: a clipboard clip cannot predate 1970,
/// and a machine with a badly wrong clock should produce a comparable timestamp
/// rather than a panic.
pub fn iso8601(t: SystemTime) -> String {
    let secs = t
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let time = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let (hh, mm, ss) = (time / 3600, (time % 3600) / 60, time % 60);
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

/// Days since the epoch → calendar date. Howard Hinnant's `civil_from_days`,
/// which is exact for every date in range and needs no lookup tables.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    // Shift the epoch to 0000-03-01 so leap days land at the end of the cycle.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // day of era, [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // March-based month, [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (y + i64::from(m <= 2), m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::INLINE_BLOB_MAX_BYTES;

    fn store() -> Store {
        Store::open_in_memory().unwrap()
    }

    fn source() -> ClipSource {
        ClipSource {
            bundle_id: Some("com.apple.Safari".into()),
            app_name: Some("Safari".into()),
        }
    }

    fn text_clip(hash: &str, text: &str, at: &str) -> NewClip {
        NewClip {
            id: new_id(),
            kind: ClipKind::Text,
            hash: hash.into(),
            preview_text: text.into(),
            source: source(),
            meta: serde_json::json!({}),
            flavors: vec![NewFlavor {
                uti: "public.utf8-plain-text".into(),
                bytes: FlavorBytes::Inline(text.as_bytes().to_vec()),
            }],
            copied_at: at.into(),
        }
    }

    /// AGENTS.md §1.4, and `ActionContext`'s precedent: a `{:?}` of a clip on its way into the
    /// store — in a log line, or inside a panic message an `unwrap` printed — names lengths,
    /// never content. The derived `Debug` printed `preview_text` and every inline byte, and the
    /// bytes in decimal, where no quote-based redaction can see them.
    #[test]
    fn a_clip_on_its_way_in_prints_lengths_never_content() {
        let mut clip = text_clip("h1", "hunter2", "2026-10-14T10:00:00Z");
        clip.meta = serde_json::json!({ "title": "a secret title" });
        clip.flavors.push(NewFlavor {
            uti: "public.png".into(),
            bytes: FlavorBytes::OnDisk {
                path: PathBuf::from("/blobs/ab/abcdef"),
                byte_size: 9,
            },
        });

        let printed = format!("{clip:?} {clip:#?}");

        for leaked in ["hunter2", "104, 117", "a secret title"] {
            assert!(!printed.contains(leaked), "{leaked:?} reached Debug: {printed}");
        }
        for kept in ["7 bytes", "public.utf8-plain-text", "/blobs/ab/abcdef", "title"] {
            assert!(printed.contains(kept), "{kept:?} missing from: {printed}");
        }
    }

    // ── inserting and reading back ───────────────────────────────────────

    #[test]
    fn an_inserted_clip_round_trips_with_its_flavors() {
        let s = store();
        let new = text_clip("h1", "hello", "2026-09-14T10:00:00Z");

        let inserted = insert(&s, &new).unwrap();
        let read_back = get(&s, &new.id).unwrap().unwrap();

        assert_eq!(read_back, inserted);
        assert_eq!(read_back.copy_count, 1);
        assert!(!read_back.pinned);
        assert_eq!(read_back.flavors.len(), 1);
        assert!(read_back.flavors[0].inline);
        assert_eq!(read_back.flavors[0].byte_size, 5);
    }

    #[test]
    fn secrecy_flags_do_not_read_a_clips_flavors_or_payload_fields() {
        // Ask follow-ups need a privacy verdict, not every UTI attached to each cited
        // clip. Dropping the flavor table makes a hidden `get` dependency observable.
        let s = store();
        let mut new = text_clip("h-flags", "never load this", "2026-09-14T10:00:00Z");
        new.source.bundle_id = Some("com.apple.Passwords".into());
        new.meta = serde_json::json!({
            META_SECRET_KEY: true,
            crate::capture::secrecy::META_MARKED_CONCEALED: true,
            crate::sync::derived::META_DERIVED_UNCERTAIN: true,
            crate::sync::derived::META_DERIVED_APPS: ["com.bitwarden.desktop"],
        });
        insert(&s, &new).unwrap();
        let ordinary = text_clip("h-ordinary", "ordinary", "2026-09-14T11:00:00Z");
        insert(&s, &ordinary).unwrap();
        s.conn().execute_batch("DROP TABLE clip_flavors").unwrap();

        let flags = secrecy_flags(&s, &new.id).unwrap().expect("the clip exists");
        assert_eq!(flags.id, new.id);
        assert!(flags.hidden);
        assert!(flags.marked_concealed);
        assert!(flags.derived_uncertain);
        assert_eq!(flags.derived_apps, ["com.bitwarden.desktop"]);
        assert!(flags.uncertain());
        let ordinary_flags = secrecy_flags(&s, &ordinary.id).unwrap().expect("the ordinary clip exists");
        assert!(!ordinary_flags.hidden);
        assert!(!ordinary_flags.uncertain());
        assert!(secrecy_flags(&s, "missing").unwrap().is_none());
    }

    /// HIDE-CONTRACT §3: a damaged metadata document must never turn a private row into an
    /// ordinary one. The flavor remains readable in SQLite, which is exactly why every gate has
    /// to fail closed before it considers sending, showing, indexing, or acting on the clip.
    #[test]
    fn malformed_secrecy_metadata_is_hidden_everywhere_it_is_interpreted() {
        let s = store();
        let ordinary = text_clip("h-damaged-secrecy", "PIN 4242", "2026-09-14T11:00:00Z");
        insert(&s, &ordinary).unwrap();

        let malformed = [
            "",
            "[]",
            r#"{"secret":"yes"}"#,
            r#"{"markedConcealed":1}"#,
            r#"{"derivedFromUncertain":[]}"#,
            r#"{"derivedFromApps":"com.example.private"}"#,
        ];
        for raw in malformed {
            s.conn()
                .execute("UPDATE clips SET meta_json = ?2 WHERE id = ?1", params![ordinary.id, raw])
                .unwrap();

            let flags = secrecy_flags(&s, &ordinary.id).unwrap().expect("the row remains");
            assert!(flags.hidden, "metadata {raw:?} became shown in the compact gate");
            assert!(!may_index_contents(raw), "metadata {raw:?} allowed the body into search");
            let clip = get(&s, &ordinary.id).unwrap().expect("the row remains readable");
            assert!(is_secret(&clip), "metadata {raw:?} became shown in the full-row gate");
            assert!(clip.preview_text.is_empty(), "metadata {raw:?} exposed its preview");
        }

        assert!(may_index_contents("{}"), "a normal metadata object is the control");
    }

    #[test]
    fn a_clip_is_found_by_its_hash() {
        let s = store();
        insert(&s, &text_clip("h1", "hello", "2026-09-14T10:00:00Z")).unwrap();

        assert!(find_by_hash(&s, "h1").unwrap().is_some());
        assert!(find_by_hash(&s, "nope").unwrap().is_none());
    }

    #[test]
    fn an_on_disk_flavor_records_its_path_and_is_not_inline() {
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let id = new_id();
        let path = blob_dir_for(dir.path(), &id).join("0.bin");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, vec![7u8; 128]).unwrap();

        insert(
            &s,
            &NewClip {
                id: id.clone(),
                kind: ClipKind::Image,
                hash: "h1".into(),
                preview_text: String::new(),
                source: source(),
                meta: serde_json::json!({}),
                flavors: vec![NewFlavor {
                    uti: "public.png".into(),
                    bytes: FlavorBytes::OnDisk {
                        path: path.clone(),
                        byte_size: 128,
                    },
                }],
                copied_at: "2026-09-14T10:00:00Z".into(),
            },
        )
        .unwrap();

        let clip = get(&s, &id).unwrap().unwrap();
        assert!(!clip.flavors[0].inline);
        // The file is charged its bytes and the row that names it; an empty preview indexes
        // nothing, and `{}` is two bytes of metadata.
        let cost = super::super::cost::clip(0, 2, [super::super::cost::flavor(128, true)], 0);
        assert_eq!(total_bytes(&s).unwrap(), cost);
    }

    #[test]
    fn a_duplicate_hash_is_rejected_by_the_schema_rather_than_stored_twice() {
        // The UNIQUE constraint is the backstop under step 5's dedupe: even if
        // the pipeline's lookup were skipped, the same bytes cannot appear
        // twice.
        let s = store();
        insert(&s, &text_clip("h1", "hello", "2026-09-14T10:00:00Z")).unwrap();

        let again = insert(&s, &text_clip("h1", "hello", "2026-09-14T11:00:00Z"));

        assert!(again.is_err());
        assert_eq!(count(&s).unwrap(), 1);
    }

    #[test]
    fn a_failed_flavor_insert_leaves_no_orphan_clip_row() {
        // One transaction: a clip the user can see and cannot paste is worse
        // than no clip at all.
        let s = store();
        let mut new = text_clip("h1", "hello", "2026-09-14T10:00:00Z");
        // Two flavors with the same UTI violates clip_flavors' primary key.
        new.flavors.push(new.flavors[0].clone());

        assert!(insert(&s, &new).is_err());
        assert_eq!(count(&s).unwrap(), 0);
    }

    // ── dedupe ───────────────────────────────────────────────────────────

    #[test]
    fn bumping_a_copy_raises_the_count_and_the_last_copied_time_only() {
        // Spec §7.1 step 5. first_copied_at must survive, because it is what
        // the shipped default sort order (§7.4) sorts on.
        let s = store();
        let new = text_clip("h1", "hello", "2026-09-14T10:00:00Z");
        insert(&s, &new).unwrap();

        let bumped = bump_copy(&s, &new.id, "2026-09-15T09:00:00Z", None)
            .unwrap()
            .unwrap();

        assert_eq!(bumped.copy_count, 2);
        assert_eq!(bumped.first_copied_at, "2026-09-14T10:00:00Z");
        assert_eq!(bumped.last_copied_at, "2026-09-15T09:00:00Z");
        assert_eq!(count(&s).unwrap(), 1, "a bump must never insert");
    }

    #[test]
    fn bumping_an_unknown_id_reports_it_rather_than_inserting() {
        let s = store();
        assert!(bump_copy(&s, "no-such-clip", "2026-09-15T09:00:00Z", None)
            .unwrap()
            .is_none());
        assert_eq!(count(&s).unwrap(), 0);
    }

    #[test]
    fn bumping_with_a_source_renames_the_row_and_nothing_else() {
        // A re-copy in another app names that app (`capture::provenance`), in the same UPDATE
        // as the count: the first copy's time, the pin and the name are the user's and stay.
        let s = store();
        let new = text_clip("h1", "hello", "2026-09-14T10:00:00Z");
        insert(&s, &new).unwrap();
        set_pinned(&s, &new.id, true).unwrap();
        set_alias(&s, &new.id, Some("greeting")).unwrap();
        let notes = ClipSource { bundle_id: Some("com.apple.Notes".into()), app_name: Some("Notes".into()) };

        let bumped = bump_copy(&s, &new.id, "2026-09-15T09:00:00Z", Some(&notes)).unwrap().unwrap();

        assert_eq!(bumped.source, notes);
        assert_eq!(bumped.copy_count, 2);
        assert_eq!(bumped.first_copied_at, "2026-09-14T10:00:00Z");
        assert_eq!(bumped.last_copied_at, "2026-09-15T09:00:00Z");
        assert!(bumped.pinned);
        assert_eq!(bumped.pin_alias.as_deref(), Some("greeting"));
        assert_eq!(get(&s, &new.id).unwrap().unwrap().source, notes, "read back, not just returned");
    }

    #[test]
    fn bumping_without_one_keeps_it() {
        let s = store();
        let new = text_clip("h1", "hello", "2026-09-14T10:00:00Z");
        insert(&s, &new).unwrap();

        let bumped = bump_copy(&s, &new.id, "2026-09-15T09:00:00Z", None).unwrap().unwrap();

        assert_eq!(bumped.source, source());
        assert_eq!(bumped.copy_count, 2);
    }

    // ── naming a clip ────────────────────────────────────────────────────

    #[test]
    fn naming_a_clip_stores_the_name_and_pins_it_in_one_step() {
        // The user's actual request: an API token that reads "prod token" rather
        // than as some random text. Pinning comes along because every eviction
        // budget spares pinned rows and only pinned rows.
        let s = store();
        let clip = text_clip("h1", "ghp_0123456789abcdef", "2026-09-14T10:00:00Z");
        insert(&s, &clip).unwrap();

        let named = set_label(&s, &clip.id, Some("prod token")).unwrap().unwrap();

        assert_eq!(named.meta[META_LABEL_KEY], "prod token");
        assert!(named.pinned, "a named clip that eviction can delete is a bug");
        // And it is really in the row, not just in the returned value.
        let read_back = get(&s, &clip.id).unwrap().unwrap();
        assert_eq!(read_back.meta[META_LABEL_KEY], "prod token");
        assert!(read_back.pinned);
    }

    #[test]
    fn a_named_clip_survives_every_eviction_budget() {
        // The reason naming implies pinning, asserted rather than argued. Each
        // of the three budgets is run at a setting that would remove this clip
        // if the pin had not come with the name — and a clip the user labelled
        // and then lost is exactly Maccy #1220.
        let s = store();
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let named = NewClip {
            flavors: vec![NewFlavor {
                uti: "public.png".into(),
                bytes: FlavorBytes::Inline(vec![0u8; 4000]),
            }],
            ..text_clip("named", "", &iso8601(now - Duration::from_secs(400 * 86_400)))
        };
        insert(&s, &named).unwrap();
        set_label(&s, &named.id, Some("the one I need every day")).unwrap();

        for i in 0..20 {
            insert(&s, &text_clip(&format!("h{i}"), "x", &iso8601(now))).unwrap();
        }

        evict_at(
            &s,
            &EvictionPolicy {
                max_items: 1,
                max_total_bytes: 100,
                purge_after_days: 1,
            },
            now,
        )
        .unwrap();

        assert!(
            get(&s, &named.id).unwrap().is_some(),
            "a named clip was evicted — by age, by count or by bytes"
        );
    }

    #[test]
    fn an_alias_also_pins_and_survives_eviction() {
        // The same coupling on the other setter. An ⌥-alias that points at a
        // clip eviction deleted is a keystroke that does nothing.
        let s = store();
        let clip = text_clip("aliased", "x", "2026-09-01T10:00:00Z");
        insert(&s, &clip).unwrap();

        let aliased = set_alias(&s, &clip.id, Some("f")).unwrap().unwrap();
        for i in 0..5 {
            insert(&s, &text_clip(&format!("h{i}"), "x", "2026-09-14T10:00:00Z")).unwrap();
        }
        evict(
            &s,
            &EvictionPolicy {
                max_items: 1,
                ..EvictionPolicy::UNLIMITED
            },
        )
        .unwrap();

        assert_eq!(aliased.pin_alias.as_deref(), Some("f"));
        assert!(aliased.pinned);
        assert!(get(&s, &clip.id).unwrap().is_some());
    }

    #[test]
    fn a_clip_hidden_by_an_older_build_loses_its_page_and_image_text() {
        // 0.1.10 hides a clip without knowing `sourceUrl` or `ocrText`, so a clip copied here,
        // hidden there and opened here again still carried both to the webview in `meta`.
        let s = Store::open_in_memory().unwrap();
        let mut hidden = text_clip("h-hidden", "reset code 4471", "2026-10-27T08:00:00Z");
        hidden.meta = serde_json::json!({
            "secret": true,
            "label": "bank reset",
            "sourceUrl": "https://bank.example.com/reset",
            "ocrText": "routing 021000021",
        });
        let hidden = insert(&s, &hidden).unwrap();
        let mut shown = text_clip("h-shown", "a page", "2026-10-27T08:00:00Z");
        shown.meta = serde_json::json!({ "sourceUrl": "https://example.com/a" });
        let shown = insert(&s, &shown).unwrap();

        assert_eq!(scrub_hidden_recall_meta(&s).unwrap(), 1);
        let after = get(&s, &hidden.id).unwrap().unwrap();
        assert_eq!(after.meta, serde_json::json!({ "secret": true, "label": "bank reset" }));
        assert_eq!(get(&s, &shown.id).unwrap().unwrap().meta["sourceUrl"], "https://example.com/a");
        assert_eq!(scrub_hidden_recall_meta(&s).unwrap(), 0, "a second pass finds nothing");
    }

    #[test]
    fn naming_a_clip_keeps_the_rest_of_its_meta() {
        // `meta` also holds an image's dimensions and its thumbnail. Replacing
        // the document instead of patching it would make a thumbnail vanish the
        // first time its clip was renamed — a bug nobody would connect to
        // renaming.
        let s = store();
        let clip = NewClip {
            kind: ClipKind::Image,
            meta: serde_json::json!({
                "width": 800,
                "height": 600,
                "thumbnail": "data:image/png;base64,AAAA",
            }),
            ..text_clip("h1", "", "2026-09-14T10:00:00Z")
        };
        insert(&s, &clip).unwrap();

        let named = set_label(&s, &clip.id, Some("the diagram")).unwrap().unwrap();

        assert_eq!(named.meta["width"], 800);
        assert_eq!(named.meta["thumbnail"], "data:image/png;base64,AAAA");
        assert_eq!(named.meta[META_LABEL_KEY], "the diagram");
    }

    #[test]
    fn clearing_a_name_removes_the_key_and_leaves_the_clip_pinned() {
        // The coupling runs one way only. A pin with no name is an ordinary pin
        // and the shipped default, so "remove the label" must not also throw
        // away the keep-this flag. And the key is *removed*, not nulled: a null
        // would be a second spelling of "no name".
        let s = store();
        let clip = text_clip("h1", "hello", "2026-09-14T10:00:00Z");
        insert(&s, &clip).unwrap();
        set_label(&s, &clip.id, Some("temporary")).unwrap();

        let cleared = set_label(&s, &clip.id, None).unwrap().unwrap();

        assert!(cleared.meta.get(META_LABEL_KEY).is_none());
        assert!(cleared.pinned, "clearing a name unpinned the clip");
    }

    #[test]
    fn clearing_an_alias_leaves_the_clip_pinned() {
        let s = store();
        let clip = text_clip("h1", "hello", "2026-09-14T10:00:00Z");
        insert(&s, &clip).unwrap();
        set_alias(&s, &clip.id, Some("f")).unwrap();

        let cleared = set_alias(&s, &clip.id, None).unwrap().unwrap();

        assert_eq!(cleared.pin_alias, None);
        assert!(cleared.pinned);
    }

    #[test]
    fn an_empty_or_blank_value_clears_rather_than_storing_a_blank_name() {
        // A blank commit is how `RenameField` expresses "remove the name", and
        // `Option` already has a spelling for it. A stored `""` would be a clip
        // that reads as named in SQL, renders as unnamed, and is pinned for a
        // reason nobody can see.
        let s = store();
        let clip = text_clip("h1", "hello", "2026-09-14T10:00:00Z");
        insert(&s, &clip).unwrap();

        for blank in ["", "   ", "\t\n "] {
            let labelled = set_label(&s, &clip.id, Some(blank)).unwrap().unwrap();
            assert!(
                labelled.meta.get(META_LABEL_KEY).is_none(),
                "{blank:?} was stored as a name"
            );
            assert!(!labelled.pinned, "{blank:?} pinned a clip while naming nothing");

            let aliased = set_alias(&s, &clip.id, Some(blank)).unwrap().unwrap();
            assert_eq!(aliased.pin_alias, None, "{blank:?} was stored as an alias");
            assert!(!aliased.pinned, "{blank:?} pinned a clip while aliasing nothing");
        }
    }

    #[test]
    fn a_name_is_trimmed_but_its_inner_spacing_is_the_users_own() {
        let s = store();
        let clip = text_clip("h1", "hello", "2026-09-14T10:00:00Z");
        insert(&s, &clip).unwrap();

        let named = set_label(&s, &clip.id, Some("  prod  token  "))
            .unwrap()
            .unwrap();

        assert_eq!(named.meta[META_LABEL_KEY], "prod  token");
    }

    #[test]
    fn a_pasted_document_cannot_become_a_name() {
        // A name rides in every row of every list query, so unbounded this is
        // how a rename field becomes a way to put megabytes on the IPC boundary
        // on every keystroke in the search box.
        let s = store();
        let clip = text_clip("h1", "hello", "2026-09-14T10:00:00Z");
        insert(&s, &clip).unwrap();
        let pasted = "é".repeat(10_000);

        let named = set_label(&s, &clip.id, Some(&pasted)).unwrap().unwrap();
        let aliased = set_alias(&s, &clip.id, Some(&pasted)).unwrap().unwrap();

        let stored = named.meta[META_LABEL_KEY].as_str().unwrap();
        assert_eq!(stored.chars().count(), NAME_MAX_CHARS);
        // Characters, not bytes: a 64-character cap on multi-byte text must not
        // silently become a 32-character one, and must never split a character.
        assert_eq!(stored.len(), NAME_MAX_CHARS * 2);
        assert_eq!(
            aliased.pin_alias.unwrap().chars().count(),
            NAME_MAX_CHARS,
            "the alias column is bounded too"
        );
    }

    #[test]
    fn naming_a_clip_that_is_no_longer_there_reports_it_rather_than_inserting() {
        // A rename can arrive after eviction removed the row. That is ordinary,
        // not an error — and it must not conjure a clip with no content.
        let s = store();

        assert!(set_label(&s, "no-such-clip", Some("name")).unwrap().is_none());
        assert!(set_alias(&s, "no-such-clip", Some("f")).unwrap().is_none());
        assert_eq!(count(&s).unwrap(), 0);
    }

    #[test]
    fn a_clip_whose_meta_is_unreadable_can_still_be_named() {
        // `meta_json` written by a newer build, or corrupted. The name is what
        // the user asked for; the metadata was derived and can be derived again,
        // so losing it is better than refusing the rename. `row_to_clip` makes
        // the same call.
        let s = store();
        let clip = text_clip("h1", "hello", "2026-09-14T10:00:00Z");
        insert(&s, &clip).unwrap();
        s.conn()
            .execute("UPDATE clips SET meta_json = 'not json' WHERE id = ?1", [&clip.id])
            .unwrap();

        let named = set_label(&s, &clip.id, Some("recovered")).unwrap().unwrap();

        assert_eq!(named.meta[META_LABEL_KEY], "recovered");
    }

    #[test]
    fn two_clips_may_carry_the_same_alias() {
        // Documenting a decision, not an oversight. Uniqueness is not enforced:
        // a UNIQUE index would make "call this one token as well" fail at the
        // database, and the only cost of a collision is that the ⌥<letter>
        // lookup takes the first match (`ClipboardSurface.tsx:427`) — one clip
        // loses a shortcut, nothing loses data. Enforcing it would need a
        // migration, which is not this module's to write.
        let s = store();
        let first = text_clip("h1", "one", "2026-09-14T10:00:00Z");
        let second = text_clip("h2", "two", "2026-09-14T10:00:01Z");
        insert(&s, &first).unwrap();
        insert(&s, &second).unwrap();

        set_alias(&s, &first.id, Some("t")).unwrap();
        let also = set_alias(&s, &second.id, Some("t")).unwrap().unwrap();

        assert_eq!(also.pin_alias.as_deref(), Some("t"));
        assert_eq!(
            get(&s, &first.id).unwrap().unwrap().pin_alias.as_deref(),
            Some("t"),
            "the second alias overwrote the first clip's"
        );
    }

    #[test]
    fn normalising_a_name_is_idempotent() {
        // Re-storing what came out of the store must not change it, or a name
        // would drift every time the row is edited.
        for name in ["prod token", "a", "🔑 prod", &"x".repeat(NAME_MAX_CHARS)] {
            let once = normalize_name(name).unwrap();
            assert_eq!(normalize_name(&once), Some(once.clone()), "{name:?}");
        }
    }

    // ── deletion takes the blobs with it ─────────────────────────────────

    #[test]
    fn deleting_a_clip_unlinks_its_on_disk_blob() {
        // ON DELETE CASCADE covers rows and nothing else. A row-only delete is
        // precisely how a database shrinks while the disk keeps growing —
        // Maccy #384's 10 GB.
        //
        // The premise moved with DIBS-M55: a delete now holds the clip, files and
        // all, for the user's window, so the unlink happens when that window ends
        // rather than in the delete's own call. What this still asserts is that it
        // *does* happen — the window is bounded, and past it the file and its
        // directory are gone. The name is kept because `spec-trace.tsv` (DIBS-081)
        // names this function, and the sentence is still true of a delete: it is
        // the delete that sends the blob off the disk, a week later.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (id, path) = insert_with_blob(&s, dir.path(), "h1", 1024, "2026-09-14T10:00:00Z");
        assert!(path.exists());

        let cost = total_bytes(&s).unwrap();
        assert_eq!(delete(&s, &id).unwrap().removed(), 1);
        assert_eq!(total_bytes(&s).unwrap(), 0, "a held clip is not live bytes");
        assert_eq!(census_on(&s.conn()).unwrap().held_cost, cost, "the window holds its cost");
        assert!(path.exists(), "inside the window the file is still there to restore");

        let after_the_window = SystemTime::now() + Duration::from_secs(8 * 86_400);
        let report = super::super::trash::purge_trash_at(&s, 7, after_the_window).unwrap();

        assert_eq!(report.blobs_removed, 1);
        assert!(!path.exists(), "the blob file outlived its clip");
        assert!(!path.parent().unwrap().exists(), "empty blob dir was left behind");
        assert_eq!(census_on(&s.conn()).unwrap().held_cost, 0, "and its cost with it");
    }

    #[test]
    fn the_bulk_erase_threshold_follows_the_history_it_would_rewrite() {
        // `optimize` rewrites the whole index, so the bulk path's cost grows with the history
        // and its break-even with it: ~75–100 rows at 20k, ~220 at 100k (measured). A fixed 64
        // ran a 0.55 s `optimize` at 100k to save what 64 per-row deletes cost, ~0.16 s.
        assert_eq!(bulk_erase_threshold(0), BULK_ERASE_MIN, "an empty history still has a floor");
        assert_eq!(bulk_erase_threshold(20_000), BULK_ERASE_MIN, "20k sits on the floor");
        assert_eq!(bulk_erase_threshold(100_000), 250, "100k: within the measured break-even");
        assert!((150..=300).contains(&bulk_erase_threshold(100_000)));
        assert_eq!(bulk_erase_threshold(1_000_000), 2_500);
        let mut last = 0;
        for rows in (0..2_000_000).step_by(10_007) {
            let t = bulk_erase_threshold(rows);
            assert!(t >= last, "the threshold fell as the history grew, at {rows}");
            last = t;
        }
        assert_eq!(bulk_erase_threshold(u64::MAX), usize::try_from(u64::MAX / 400).unwrap_or(usize::MAX));
    }

    #[test]
    fn deleting_a_clip_whose_blob_is_already_gone_still_succeeds() {
        // "No file here" is the goal, not "we unlinked it". A user who cleared
        // their blob directory by hand must not get a permanently unremovable
        // clip.
        //
        // Premise moved with DIBS-M55: a user's delete no longer unlinks anything
        // — it holds the clip, files and all — so through `delete` the missing file
        // is never touched and this test could not fail. The unlink now lives in
        // the erasure every other path shares (`delete_ids`: the window's purge,
        // eviction, a hidden clip's delete, forgetting on quit), so it is asserted
        // there. The name is kept because DIBS-081 criterion 2 cites it.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (id, path) = insert_with_blob(&s, dir.path(), "h1", 32, "2026-09-14T10:00:00Z");
        std::fs::remove_file(&path).unwrap();

        let report = delete_ids(&s, std::slice::from_ref(&id)).unwrap();

        assert_eq!(report.removed_ids, vec![id]);
        assert_eq!(report.blobs_removed, 0, "a file that was not there was counted");
        assert_eq!(count(&s).unwrap(), 0);
    }

    // ── eviction: count ──────────────────────────────────────────────────

    #[test]
    fn the_count_budget_keeps_the_most_recent_and_drops_the_rest() {
        let s = store();
        for i in 0..10 {
            insert(&s, &text_clip(&format!("h{i}"), "x", &format!("2026-09-14T10:00:{i:02}Z")))
                .unwrap();
        }

        let report = evict(
            &s,
            &EvictionPolicy {
                max_items: 3,
                ..EvictionPolicy::UNLIMITED
            },
        )
        .unwrap();

        assert_eq!(count(&s).unwrap(), 3);
        assert_eq!(report.by_count, 7);
        // The three kept are the three newest.
        assert!(find_by_hash(&s, "h9").unwrap().is_some());
        assert!(find_by_hash(&s, "h6").unwrap().is_none());
    }

    #[test]
    fn a_zero_count_budget_means_unlimited_rather_than_delete_everything() {
        // Spec §15.5.1. `0` is the setting's documented "unlimited", and the
        // off-by-one that reads it as a cap of zero would silently wipe every
        // clip on the next copy.
        let s = store();
        for i in 0..5 {
            insert(&s, &text_clip(&format!("h{i}"), "x", "2026-09-14T10:00:00Z")).unwrap();
        }

        let report = evict(&s, &EvictionPolicy::UNLIMITED).unwrap();

        assert!(report.is_empty());
        assert_eq!(count(&s).unwrap(), 5);
    }

    #[test]
    fn pinned_clips_are_exempt_from_the_count_budget_and_do_not_use_it_up() {
        // Exempt means both: not deleted, and not counted. If pins consumed the
        // budget, pinning `historySize` clips would leave room for no history
        // at all.
        let s = store();
        let mut pinned = Vec::new();
        for i in 0..4 {
            let clip = text_clip(&format!("p{i}"), "pinned", "2026-09-01T10:00:00Z");
            insert(&s, &clip).unwrap();
            set_pinned(&s, &clip.id, true).unwrap();
            pinned.push(clip.id);
        }
        for i in 0..6 {
            insert(&s, &text_clip(&format!("h{i}"), "x", &format!("2026-09-14T10:00:{i:02}Z")))
                .unwrap();
        }

        evict(
            &s,
            &EvictionPolicy {
                max_items: 2,
                ..EvictionPolicy::UNLIMITED
            },
        )
        .unwrap();

        for id in &pinned {
            assert!(get(&s, id).unwrap().is_some(), "a pinned clip was evicted");
        }
        assert_eq!(count(&s).unwrap(), 6, "4 pinned + 2 unpinned");
    }

    // ── eviction: bytes ──────────────────────────────────────────────────

    #[test]
    fn the_byte_budget_evicts_oldest_first_until_the_total_fits() {
        // Spec §15.5.2: a size budget, not just a count budget. This is the
        // half of Maccy #384 that a count cap cannot fix, because one 40 MB
        // screenshot outweighs a thousand text clips.
        //
        // Files, not inline bytes, since the budget began counting what the history
        // occupies: a page count moves in 4 KiB steps and an empty store is already
        // ~100 KiB of schema, so "five 1,000-byte clips against 2,500" stopped
        // describing anything. A file's bytes are counted exactly, which keeps the
        // arithmetic: two and a half files over, so three go.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        for i in 0..5 {
            insert_with_blob(&s, dir.path(), &format!("h{i}"), 100_000, &format!("2026-09-14T10:00:{i:02}Z"));
        }
        let budget = total_bytes(&s).unwrap() - 250_000;

        let report = evict(
            &s,
            &EvictionPolicy {
                max_total_bytes: budget,
                ..EvictionPolicy::UNLIMITED
            },
        )
        .unwrap();

        assert!(total_bytes(&s).unwrap() <= budget);
        assert_eq!(report.by_bytes, 3);
        assert!(find_by_hash(&s, "h0").unwrap().is_none(), "oldest goes first");
        assert!(find_by_hash(&s, "h2").unwrap().is_none());
        assert!(find_by_hash(&s, "h3").unwrap().is_some(), "and it stops once the total fits");
        assert!(find_by_hash(&s, "h4").unwrap().is_some());
    }

    #[test]
    fn a_pinned_clip_larger_than_the_whole_budget_is_kept_and_stops_the_walk() {
        // Correct rather than tidy: the alternative is deleting data the user
        // explicitly asked to keep in order to satisfy a number they can change.
        // A file, so the pin alone is over the budget by a known amount (see above).
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (big, _) = insert_with_blob(&s, dir.path(), "big", 1_000_000, "2026-09-01T10:00:00Z");
        set_pinned(&s, &big, true).unwrap();
        insert(&s, &text_clip("small", "x", "2026-09-14T10:00:00Z")).unwrap();

        let report = evict(
            &s,
            &EvictionPolicy {
                max_total_bytes: 500_000,
                ..EvictionPolicy::UNLIMITED
            },
        )
        .unwrap();

        assert!(get(&s, &big).unwrap().is_some());
        assert!(find_by_hash(&s, "small").unwrap().is_none(), "the unpinned clip went first");
        assert_eq!(report.by_bytes, 1, "and the walk stopped when nothing was left to take");
        assert!(total_bytes(&s).unwrap() > 500_000, "still over, and that is correct");
    }

    #[test]
    fn the_byte_walk_spares_the_clip_a_capture_just_stored_even_when_an_older_clip_is_stamped_later() {
        // TKT-057. The walk goes oldest-first by `last_copied_at`, so "the new clip is last" is
        // a property of the clock rather than of the code. A clock that was ahead when an older
        // clip was stored (and has since been corrected) puts that clip *after* the new one —
        // and the walk then deletes the copy the user has just made, which is the defect in a
        // new costume. Capture checks up front that the copy can fit; this makes the walk honour
        // that check whatever the timestamps say.
        //
        // Files rather than inline bytes since the budget began counting what the history
        // occupies (s-forever): an empty store is already ~100 KiB of schema pages, so "150
        // bytes against 300" stopped describing anything, and a file is counted exactly. So
        // the arithmetic is kept in files: the budget has room for the copy and not for both.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (stamped_ahead, _) = insert_with_blob(&s, dir.path(), "ahead", 200_000, "2027-01-01T00:00:00Z");
        let (just_copied, _) = insert_with_blob(&s, dir.path(), "new", 150_000, "2026-10-13T12:00:00Z");
        let budget = total_bytes(&s).unwrap() - 100_000;
        let policy = EvictionPolicy {
            max_total_bytes: budget,
            ..EvictionPolicy::UNLIMITED
        };

        let report = evict_sparing(&s, &policy, &just_copied).unwrap();

        assert!(
            !report.removed_ids.contains(&just_copied),
            "the capture's own clip is in the list it emits clip:removed for"
        );
        assert!(get(&s, &just_copied).unwrap().is_some());
        assert!(get(&s, &stamped_ahead).unwrap().is_none(), "the other clip pays instead");
        assert!(total_bytes(&s).unwrap() <= budget);
    }

    #[test]
    fn the_drain_spares_the_clip_a_capture_just_stored_when_that_capture_gave_way_to_it() {
        // TKT-057 through the drain. A capture's pass gives way to a drain at work (s-forever),
        // so the eviction that capture would have run is the drain's — and the drain did not
        // know which clip had just been stored. A clip stamped while the clock was ahead
        // outranks the copy in every walk, so the drain's pass took the copy instead.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (ahead, _) = insert_with_blob(&s, dir.path(), "ahead", 200_000, "2099-01-01T00:00:00Z");
        let (copy, _) = insert_with_blob(&s, dir.path(), "new", 150_000, "2026-10-13T12:00:00Z");
        let policy = EvictionPolicy {
            max_total_bytes: total_bytes(&s).unwrap() - 100_000,
            ..EvictionPolicy::UNLIMITED
        };
        s.drain_signal().draining.store(true, Ordering::SeqCst);
        assert!(
            evict_sparing(&s, &policy, &copy).unwrap().is_empty(),
            "the premise: the capture gave its pass to the drain"
        );
        s.drain_signal().draining.store(false, Ordering::SeqCst);

        drain_to_settled(&s, policy);

        assert!(get(&s, &copy).unwrap().is_some(), "the drain evicted the copy a capture had just stored");
        assert!(get(&s, &ahead).unwrap().is_none(), "the other clip pays instead");
        assert!(total_bytes(&s).unwrap() <= policy.max_total_bytes);
    }

    #[test]
    fn the_count_budget_spares_the_clip_a_capture_just_stored_even_when_an_older_clip_is_stamped_later() {
        // The same clock dependence one phase earlier: "keep the N newest" ranks by timestamp,
        // so at `historySize = 1` a clip stamped ahead is "newest" and the copy just made is the
        // overflow. Spared, it is one of the N, and the count still holds.
        let s = store();
        let stamped_ahead = text_clip("ahead", "from a fast clock", "2027-01-01T00:00:00Z");
        let just_copied = text_clip("new", "just copied", "2026-10-13T12:00:00Z");
        insert(&s, &stamped_ahead).unwrap();
        insert(&s, &just_copied).unwrap();
        let policy = EvictionPolicy {
            max_items: 1,
            ..EvictionPolicy::UNLIMITED
        };

        let report = evict_sparing(&s, &policy, &just_copied.id).unwrap();

        assert_eq!(report.removed_ids, std::slice::from_ref(&stamped_ahead.id));
        assert!(get(&s, &just_copied.id).unwrap().is_some());
        assert_eq!(count(&s).unwrap(), 1, "the count budget still holds");
    }

    #[test]
    fn a_spared_clip_takes_one_of_the_kept_places_and_the_newest_others_take_the_rest() {
        // Sparing is "one of the N", not "N plus one" and not "N minus one": the walk keeps the
        // spared clip and the N-1 newest of the others, whatever their stamps. Three clips from
        // a fast clock outrank the copy just made; at `historySize = 2` exactly the newest of
        // them stays beside it.
        let s = store();
        let ahead: Vec<NewClip> = (1..=3)
            .map(|day| {
                text_clip(
                    &format!("ahead{day}"),
                    &format!("from a fast clock, day {day}"),
                    &format!("2027-01-0{day}T00:00:00Z"),
                )
            })
            .collect();
        for clip in &ahead {
            insert(&s, clip).unwrap();
        }
        let just_copied = text_clip("new", "just copied", "2026-10-13T12:00:00Z");
        insert(&s, &just_copied).unwrap();
        let policy = EvictionPolicy {
            max_items: 2,
            ..EvictionPolicy::UNLIMITED
        };

        let report = evict_sparing(&s, &policy, &just_copied.id).unwrap();

        let mut removed = report.removed_ids.clone();
        removed.sort_unstable();
        let mut expected = vec![ahead[0].id.clone(), ahead[1].id.clone()];
        expected.sort_unstable();
        assert_eq!(removed, expected, "the two oldest of the others go, and nothing else");
        assert!(get(&s, &just_copied.id).unwrap().is_some());
        assert!(get(&s, &ahead[2].id).unwrap().is_some(), "the newest other keeps its place");
        assert_eq!(count(&s).unwrap(), 2);
    }

    #[test]
    fn sparing_a_clip_the_count_never_held_does_not_cost_the_history_a_place() {
        // The spared clip gives up one of the N kept places only if it is one of the unpinned
        // rows being counted. A pinned clip is outside the count already, so sparing it must
        // leave all N places to the unpinned clips — a bare `OFFSET n - 1` would delete one
        // clip the budget had room for.
        let s = store();
        let pinned = text_clip("pinned", "kept anyway", "2026-10-13T09:00:00Z");
        insert(&s, &pinned).unwrap();
        set_pinned(&s, &pinned.id, true).unwrap();
        let loose: Vec<NewClip> = (1..=3)
            .map(|n| text_clip(&format!("loose{n}"), "x", &format!("2026-10-13T10:00:0{n}Z")))
            .collect();
        for clip in &loose {
            insert(&s, clip).unwrap();
        }
        let policy = EvictionPolicy {
            max_items: 2,
            ..EvictionPolicy::UNLIMITED
        };

        let report = evict_sparing(&s, &policy, &pinned.id).unwrap();

        assert_eq!(report.removed_ids, std::slice::from_ref(&loose[0].id));
        assert_eq!(count(&s).unwrap(), 3, "the pin and the two newest unpinned clips");
    }

    #[test]
    fn the_count_phase_walks_the_recency_index_rather_than_sorting_the_whole_history() {
        // The count phase runs after every capture, over every unpinned clip, and
        // `clipboard.historySize` goes up to 1,000,000. A first version of the capture
        // exemption put `(id = ?) DESC` at the head of the ORDER BY, which no index can serve:
        // the plan became a full table scan and a temp b-tree over the whole history, measured
        // at 1.05 s against 0.59 s per capture with a million clips (`EXPLAIN QUERY PLAN` and
        // `.timer` on SQLite 3.51, `src-tauri/target/stream-scratch`). The precedent for
        // asserting a plan rather than a time is `store::search::statement_sql`: the plan is the
        // part that is about SQLite and not about one laptop.
        //
        // The recency index is `idx_clips_pinned_last_copied` since migration 8, which dropped
        // `idx_clips_last_copied` for the composite; and the statement is the bounded,
        // oldest-first overflow the merged pass reads (`OVERFLOW_SQL`), still filtering the
        // spared id rather than sorting on it. Bound with a real limit and a real id, so the
        // plan is the one a capture executes.
        let s = store();
        let conn = s.conn();
        let mut stmt = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {OVERFLOW_SQL}"))
            .unwrap();
        let plan: Vec<String> = stmt
            .query_map(params![13i64, "some-clip-id"], |r| r.get::<_, String>(3))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();

        assert!(
            plan.iter()
                .any(|step| step.contains("USING INDEX idx_clips_pinned_last_copied")),
            "the count phase does not walk the recency index: {plan:?}"
        );
        // Per step and trimmed: `USE TEMP B-TREE FOR LAST TERM OF ORDER BY` — the `id`
        // tie-break, which only sorts rows that share a timestamp — is the shipped plan and
        // contains this one's words.
        assert!(
            !plan
                .iter()
                .any(|step| step.trim() == "USE TEMP B-TREE FOR ORDER BY"),
            "the count phase sorts the whole history on every capture: {plan:?}"
        );
    }

    /// What one stored clip costs the byte budget (`store::cost`), read off its row.
    fn cost_of(s: &Store, id: &str) -> u64 {
        let cost: i64 = s
            .conn()
            .query_row("SELECT cost FROM clips WHERE id = ?1", [id], |r| r.get(0))
            .unwrap();
        cost as u64
    }

    #[test]
    fn the_byte_total_is_the_sum_of_the_live_clips_costs_and_the_window_holds_the_rest() {
        // The arithmetic the budget and every walk agree on: the total is Σ cost over the live
        // clips, the window's is Σ cost over the held, and a delete moves exactly the deleted
        // clip's cost from one to the other — nothing left behind, nothing raised. Under the
        // page model a delete could raise the total (the verifier, round 3).
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let mut ids = Vec::new();
        for i in 0..40 {
            let body = format!("{i} {}", "clip text ".repeat(i * 7));
            let clip = text_clip(&format!("t{i}"), &body, "2026-09-14T10:00:00Z");
            insert(&s, &clip).unwrap();
            ids.push(clip.id);
        }
        let (image, _) = insert_with_blob(&s, dir.path(), "img", 90_000, "2026-09-14T10:00:01Z");
        ids.push(image);
        let sum = |ids: &[String]| ids.iter().map(|id| cost_of(&s, id)).sum::<u64>();
        assert_eq!(total_bytes(&s).unwrap(), sum(&ids));

        for (n, id) in ids.iter().enumerate().filter(|(n, _)| n % 3 == 0) {
            let before = total_bytes(&s).unwrap();
            delete(&s, id).unwrap();
            assert_eq!(before - total_bytes(&s).unwrap(), cost_of(&s, id), "delete {n}");
        }
        let pick = |held: bool| -> Vec<String> {
            ids.iter().enumerate().filter(|(n, _)| (n % 3 == 0) == held).map(|(_, id)| id.clone()).collect()
        };
        let (held, live) = (pick(true), pick(false));
        assert_eq!(total_bytes(&s).unwrap(), sum(&live));
        let census = census_on(&s.conn()).unwrap();
        assert_eq!(census.held_cost, sum(&held));
    }

    #[test]
    fn a_clear_takes_exactly_its_clips_costs_out_of_the_byte_total() {
        // What a Clear does to the total, on a history of long text clips: every unpinned row
        // held, so the total is the pins' costs, to the byte, and the window holds the rest. A
        // total that kept the window's clips left the walks only the copies made after the
        // Clear to take (`trash::tests::a_clear_costs_no_copy_after_it_its_place_under_the_byte_budget`).
        let s = store();
        for i in 0..2_000 {
            let body = format!("{i} {}", "a line of ordinary prose about the marmalade jar. ".repeat(60));
            insert(&s, &text_clip(&format!("t{i}"), &body, "2026-09-14T10:00:00Z")).unwrap();
        }
        let pin = text_clip("pin", "a pinned note", "2026-09-14T10:00:01Z");
        insert(&s, &pin).unwrap();
        set_pinned(&s, &pin.id, true).unwrap();
        let before = total_bytes(&s).unwrap();

        clear(&s, true).unwrap();

        let census = census_on(&s.conn()).unwrap();
        assert_eq!(census.held, 2_000);
        assert_eq!(total_bytes(&s).unwrap(), cost_of(&s, &pin.id), "the pin is all that is live");
        assert_eq!(census.held_cost + census.live_cost, before, "nothing lost, nothing added");
    }

    #[test]
    fn pinned_bytes_charges_the_pins_what_the_byte_total_charges_them_and_nothing_for_a_held_pin() {
        // The part of the budget eviction can never free, which is what capture subtracts to
        // learn how much room a new copy has — so it must charge a pin exactly what the total
        // does: its cost. It summed the flavours once, against a total that counted more, and
        // that left the room too large and let in a copy its own eviction pass could not fit
        // (TKT-057). A pin in the delete window keeps `pinned = 1` and must cost nothing: it is
        // not in the total either. It carries a file of its own, so charging it would show.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let (file_pin, _) = insert_with_blob(&s, dir.path(), "filepin", 100_000, "2026-09-14T10:00:00Z");
        let text_pin = text_clip("textpin", "a pinned note", "2026-09-14T10:00:01Z");
        insert(&s, &text_pin).unwrap();
        let (held_pin, _) = insert_with_blob(&s, dir.path(), "heldpin", 50_000, "2026-09-14T10:00:02Z");
        for id in [&file_pin, &text_pin.id, &held_pin] {
            set_pinned(&s, id, true).unwrap();
        }
        for i in 0..5 {
            insert(&s, &text_clip(&format!("loose{i}"), "unpinned text", "2026-09-14T10:00:03Z")).unwrap();
        }
        delete(&s, &held_pin).unwrap();

        let pins = pinned_bytes(&s).unwrap();
        assert_eq!(pins, cost_of(&s, &file_pin) + cost_of(&s, &text_pin.id), "the two live pins");

        // And it is what the total loses when they go — the same number from the other side.
        let before = total_bytes(&s).unwrap();
        delete(&s, &file_pin).unwrap();
        delete(&s, &text_pin.id).unwrap();
        assert_eq!(before - total_bytes(&s).unwrap(), pins);
    }

    // ── eviction: age ────────────────────────────────────────────────────

    #[test]
    fn the_age_budget_purges_clips_older_than_the_cutoff() {
        // Spec §15.5.3 / Maccy #368, #1464.
        let s = store();
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let old = iso8601(now - Duration::from_secs(40 * 86_400));
        let recent = iso8601(now - Duration::from_secs(2 * 86_400));
        insert(&s, &text_clip("old", "x", &old)).unwrap();
        insert(&s, &text_clip("recent", "x", &recent)).unwrap();

        let report = evict_at(
            &s,
            &EvictionPolicy {
                purge_after_days: 30,
                ..EvictionPolicy::UNLIMITED
            },
            now,
        )
        .unwrap();

        assert_eq!(report.by_age, 1);
        assert!(find_by_hash(&s, "old").unwrap().is_none());
        assert!(find_by_hash(&s, "recent").unwrap().is_some());
    }

    #[test]
    fn the_age_budget_measures_the_last_copy_not_the_first() {
        // A clip copied again today is in active use, whatever its age. Purging
        // on first_copied_at would delete the snippet a user pastes every
        // morning.
        let s = store();
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let ancient = iso8601(now - Duration::from_secs(400 * 86_400));
        let clip = text_clip("ancient", "x", &ancient);
        insert(&s, &clip).unwrap();
        bump_copy(&s, &clip.id, &iso8601(now), None).unwrap();

        let report = evict_at(
            &s,
            &EvictionPolicy {
                purge_after_days: 30,
                ..EvictionPolicy::UNLIMITED
            },
            now,
        )
        .unwrap();

        assert!(report.is_empty());
        assert!(get(&s, &clip.id).unwrap().is_some());
    }

    #[test]
    fn a_pin_sent_twice_is_one_pin_and_an_unpin_sent_twice_one_unpin() {
        // The UI re-check, #9: told its pin "may still finish", the user presses ⌥P again — and a flip
        // sent twice was a pin then an unpin. The panel sends the state it means (`pin_to`), so the
        // same request again changes nothing more, and the clip handed back is as it stands.
        let s = store();
        let clip = text_clip("meant", "x", "2026-10-30T10:00:00Z");
        insert(&s, &clip).unwrap();
        for _ in 0..2 {
            assert!(pin_to(&s, &clip.id, true).unwrap().expect("the clip is there").pinned);
        }
        assert!(get(&s, &clip.id).unwrap().unwrap().pinned);
        for _ in 0..2 {
            assert!(!pin_to(&s, &clip.id, false).unwrap().expect("the clip is there").pinned);
        }
        assert!(!get(&s, &clip.id).unwrap().unwrap().pinned);
        assert!(pin_to(&s, "gone", true).unwrap().is_none());
    }

    #[test]
    fn two_toggles_at_once_are_two_flips_never_one_pin_twice() {
        // Final hunt 040 #3: `toggle_pin` runs off the main thread since 0.4.0, and it read the
        // clip, then wrote `!pinned`, then read it again, each under its own lock. ⌥P twice — or a
        // double-click on the ★ — was two toggles that both read "unpinned": pinned twice, and the
        // second press, meant to undo the first, did nothing. A toggle is one statement now, so N
        // toggles from two threads at once are N flips: the clip ends as it started, and every
        // flip reports the state it made, half of them pinned.
        let s = store();
        let clip = text_clip("toggled", "x", "2026-10-30T10:00:00Z");
        insert(&s, &clip).unwrap();
        const EACH: usize = 1_000;
        let start = std::sync::Barrier::new(2);
        let pinned_reports: usize = std::thread::scope(|scope| {
            let flip = || {
                start.wait();
                (0..EACH)
                    .filter(|_| toggle_pinned(&s, &clip.id).unwrap().expect("the clip is there").pinned)
                    .count()
            };
            let a = scope.spawn(flip);
            let b = scope.spawn(flip);
            a.join().unwrap() + b.join().unwrap()
        });
        assert!(!get(&s, &clip.id).unwrap().unwrap().pinned, "an even number of flips ends unpinned");
        assert_eq!(pinned_reports, EACH, "each flip reports what it made, so half say pinned");
        assert!(toggle_pinned(&s, "gone").unwrap().is_none());
    }

    #[test]
    fn pinned_clips_are_exempt_from_the_age_budget() {
        let s = store();
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let clip = text_clip("old", "x", &iso8601(now - Duration::from_secs(400 * 86_400)));
        insert(&s, &clip).unwrap();
        set_pinned(&s, &clip.id, true).unwrap();

        evict_at(
            &s,
            &EvictionPolicy {
                purge_after_days: 1,
                ..EvictionPolicy::UNLIMITED
            },
            now,
        )
        .unwrap();

        assert!(get(&s, &clip.id).unwrap().is_some());
    }

    #[test]
    fn a_zero_day_budget_never_purges() {
        let s = store();
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        insert(
            &s,
            &text_clip("old", "x", &iso8601(now - Duration::from_secs(9999 * 86_400))),
        )
        .unwrap();

        assert!(evict_at(&s, &EvictionPolicy::UNLIMITED, now).unwrap().is_empty());
        assert_eq!(count(&s).unwrap(), 1);
    }

    // ── the policy comes from settings ───────────────────────────────────

    #[test]
    fn the_shipped_policy_matches_the_documented_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());

        let policy = EvictionPolicy::from_settings(&settings);

        // No count ceiling — the default was 999, Maccy's, and is unlimited since
        // the history was measured flat at a million clips (`settings/schema.rs`) —
        // and §15.5.2's 2 GiB, the size budget Maccy has no equivalent of, which is
        // therefore the one bound a default history has. Asserted together because
        // they are one promise: "keep everything" is only responsible beside a
        // budget that counts what everything occupies.
        assert_eq!(policy.max_items, 0);
        assert_eq!(policy.max_total_bytes, 2 * 1024 * 1024 * 1024);
        assert_eq!(policy.purge_after_days, 0);
    }

    // ── orphan sweeping ──────────────────────────────────────────────────

    /// A store on disk in `dir`, as the launch opens one — the only kind a sweep runs for.
    fn store_in(dir: &Path) -> Store {
        Store::open(&dir.join("dibs.db")).unwrap()
    }

    /// The launch sweep, now.
    fn sweep_now(s: &Store, dir: &Path) -> BlobSweep {
        sweep_blobs(s, dir, SystemTime::now() - SWEEP_SPARES_FILES_NEWER_THAN, &SystemTime::now).unwrap()
    }

    /// Back-date a file, as a crash in an earlier session leaves it.
    fn written_an_hour_ago(path: &Path) {
        let then = SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::options().write(true).open(path).unwrap().set_modified(then).unwrap();
    }

    /// A blob file no row names, written an hour ago.
    fn old_orphan(dir: &Path, clip: &str) -> PathBuf {
        let path = blob_dir_for(dir, clip).join("0-public-png.bin");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"left by a crash").unwrap();
        written_an_hour_ago(&path);
        path
    }

    /// Every file the sweep has moved aside.
    fn held(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        collect_files(&dir.join(ORPHANS_DIR), &mut out);
        out
    }

    #[test]
    fn the_sweeper_removes_unreferenced_blobs_and_keeps_referenced_ones() {
        // A crash between writing a blob and committing its row leaves a file nothing will ever
        // read. Only a sweep can find it. "Removes" from the blob root: it is moved aside for a
        // week, by its clip's directory and name, so a wrong verdict is a `mv` back.
        let dir = tempfile::tempdir().unwrap();
        let s = store_in(dir.path());
        let (_id, kept) = insert_with_blob(&s, dir.path(), "h1", 64, "2026-09-14T10:00:00Z");
        written_an_hour_ago(&kept);
        let orphan = old_orphan(dir.path(), "01923000-0000-7000-8000-000000000000");

        let swept = sweep_now(&s, dir.path());

        assert_eq!(swept, BlobSweep::Swept { held: 1, expired: 0 });
        assert!(!orphan.exists());
        let moved = held(dir.path());
        assert_eq!(moved.len(), 1);
        assert!(moved[0].ends_with("01923000-0000-7000-8000-000000000000/0-public-png.bin"));
        assert_eq!(std::fs::read(&moved[0]).unwrap(), b"left by a crash");
        assert!(kept.exists(), "a referenced blob must survive the sweep");
    }

    #[test]
    fn sweeping_a_directory_that_does_not_exist_yet_is_not_an_error() {
        // First launch: nothing has been captured, so there is no blob root.
        let dir = tempfile::tempdir().unwrap();
        let s = store_in(dir.path());
        assert_eq!(sweep_now(&s, dir.path()), BlobSweep::Swept { held: 0, expired: 0 });
    }

    #[test]
    fn the_launch_sweep_reclaims_an_old_orphan_and_spares_a_referenced_blob_and_a_capture_in_flight() {
        // DIBS-068: the sweep existed, was tested, and nothing in the shipped app called it, so a
        // crash's orphan stayed on disk for good. Now the launch path runs it on its own thread —
        // while capture runs, so the blob a capture has written and not yet named in a row is
        // the one it must not take.
        let dir = tempfile::tempdir().unwrap();
        let s = std::sync::Arc::new(store_in(dir.path()));
        let (_id, kept) = insert_with_blob(&s, dir.path(), "h1", 64, "2026-09-14T10:00:00Z");
        written_an_hour_ago(&kept);
        let orphan = old_orphan(dir.path(), "01923000-0000-7000-8000-000000000000");
        let in_flight = blob_dir_for(dir.path(), "01923000-0000-7000-8000-000000000001").join("0.bin");
        std::fs::create_dir_all(in_flight.parent().unwrap()).unwrap();
        std::fs::write(&in_flight, b"its row is not committed yet").unwrap();

        sweep_at_launch(s.clone(), dir.path().to_path_buf()).unwrap().join().unwrap();

        assert!(!orphan.exists(), "the crash's orphan outlived the launch");
        assert!(!orphan.parent().unwrap().exists(), "its directory was left as litter");
        assert_eq!(held(dir.path()).len(), 1);
        assert!(kept.exists(), "a referenced blob was swept");
        assert!(in_flight.exists(), "a capture's blob was swept before its row landed");
    }

    /// The newer-version alert's way back: move the history away and rename the copy taken before
    /// the migration into its place. The copy's rows are the history as it was before the upgrade,
    /// so every file captured since — named only by the history the user moved away — was an orphan
    /// to the sweep, moved aside a launch or two later and deleted a week after that. From the
    /// launch that opens the copy, no file from before it is the sweep's; one written after is.
    #[test]
    fn blob_files_from_before_a_copy_was_put_back_are_never_swept_and_later_ones_still_are() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let copy = dir.path().join("dibs.db.pre-v99");
        let hours_ago = |path: &Path, hours: u64| {
            let then = SystemTime::now() - Duration::from_secs(hours * 3600);
            std::fs::File::options().write(true).open(path).unwrap().set_modified(then).unwrap();
        };
        let (before, since) = {
            let s = store_in(dir.path());
            let (_, before) = insert_with_blob(&s, dir.path(), "before", 64, "2026-09-14T10:00:00Z");
            // What `back_up_before_migrating` makes: `VACUUM INTO`, a rollback-journal file.
            s.conn().execute("VACUUM INTO ?1", [copy.to_string_lossy()]).unwrap();
            let (_, since) = insert_with_blob(&s, dir.path(), "since", 64, "2026-09-20T10:00:00Z");
            (before, since)
        };
        hours_ago(&before, 4);
        hours_ago(&since, 3);
        std::fs::rename(&db, dir.path().join("moved-somewhere-else.db")).unwrap();
        for sidecar in ["dibs.db-wal", "dibs.db-shm"] {
            let _ = std::fs::remove_file(dir.path().join(sidecar));
        }
        std::fs::rename(&copy, &db).unwrap();

        let s = store_in(dir.path());
        let marker = dir.path().join(RESTORED_MARKER);
        assert!(marker.exists(), "opening a copy put back by hand left no mark");
        // The launch that opened it was two hours ago, and a crash since left a file of its own.
        hours_ago(&marker, 2);
        let after = old_orphan(dir.path(), "01923000-0000-7000-8000-0000000000af");

        assert_eq!(sweep_now(&s, dir.path()), BlobSweep::Swept { held: 1, expired: 0 });
        assert!(since.exists(), "a file only the history moved away names was swept");
        assert!(before.exists(), "a file the copy names was swept");
        assert!(!after.exists(), "an orphan from after the copy was put back is still the sweep's");

        // And only a copy is marked: a history this build has opened is in WAL mode.
        std::fs::remove_file(&marker).unwrap();
        drop(s);
        drop(store_in(dir.path()));
        assert!(!marker.exists(), "an ordinary launch marked the history as a copy put back");
    }

    #[test]
    fn a_blob_is_matched_to_its_row_by_its_place_under_the_root_not_by_the_roots_path() {
        // A database back under another root — a renamed home folder, a restore — names its files
        // by paths that no longer start where the sweep walks. Matching whole paths swept every one
        // of them: recoverable data deleted to save disk.
        let dir = tempfile::tempdir().unwrap();
        let s = store_in(dir.path());
        let (id, here) = insert_with_blob(&s, dir.path(), "h1", 64, "2026-09-14T10:00:00Z");
        written_an_hour_ago(&here);
        let elsewhere = Path::new("/Users/before-the-rename/Library/Application Support/dibs");
        let stored = blob_dir_for(elsewhere, &id).join(here.file_name().unwrap());
        s.conn()
            .execute(
                "UPDATE clip_flavors SET file_path = ?1 WHERE clip_id = ?2",
                params![stored.to_string_lossy(), id],
            )
            .unwrap();

        assert_eq!(sweep_now(&s, dir.path()), BlobSweep::Swept { held: 0, expired: 0 });
        assert!(here.exists());
    }

    #[test]
    fn a_quarantined_history_s_files_are_never_swept_at_that_launch_or_any_later_one() {
        // The re-check's data loss. `recovery` moved a damaged database aside and opened an empty
        // one; every blob was then named by no row — the quarantined history is what names them —
        // and the sweep took every image and long text it had, at that launch and every one after.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        std::fs::write(&db, vec![0xA5u8; 4096]).unwrap();
        let files = [old_orphan(dir.path(), "clip-a"), old_orphan(dir.path(), "clip-b")];

        let recovered = crate::store::recovery::open_or_recover(&db).unwrap();
        assert!(recovered.recovery().is_some(), "the premise: the database was quarantined");
        assert!(!recovered.sweepable());
        assert!(matches!(sweep_now(&recovered, dir.path()), BlobSweep::Skipped(_)));
        drop(recovered);

        // The next launch opens the new, healthy database: the quarantine beside it still holds.
        let later = store_in(dir.path());
        assert!(later.recovery().is_none() && later.sweepable(), "the premise: a clean open");
        assert!(matches!(sweep_now(&later, dir.path()), BlobSweep::Skipped(_)));

        assert!(files.iter().all(|f| f.exists()), "a quarantined history's files were swept");
        assert!(held(dir.path()).is_empty());
    }

    #[test]
    fn a_store_in_memory_never_sweeps() {
        // What the launch runs on when the history cannot be opened at all, and what every test
        // store is: its rows describe no folder.
        let dir = tempfile::tempdir().unwrap();
        let orphan = old_orphan(dir.path(), "clip-a");
        let s = store();

        assert!(!s.sweepable());
        assert!(matches!(sweep_now(&s, dir.path()), BlobSweep::Skipped(_)));
        assert!(orphan.exists());
    }

    #[test]
    fn a_missing_or_empty_database_does_not_take_the_files_it_cannot_name() {
        // A `dibs.db` deleted, or left zero-length, opens as a new empty history beside the old
        // blobs. No row names any file, which is the shape of a database that is not theirs.
        for empty in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            if empty {
                std::fs::write(dir.path().join("dibs.db"), b"").unwrap();
            }
            let files = [old_orphan(dir.path(), "clip-a"), old_orphan(dir.path(), "clip-b")];
            let s = store_in(dir.path());

            assert!(matches!(sweep_now(&s, dir.path()), BlobSweep::Skipped(_)), "empty: {empty}");
            assert!(files.iter().all(|f| f.exists()), "empty: {empty}");
        }
    }

    #[test]
    fn a_sweep_that_would_take_more_than_its_allowance_moves_nothing() {
        // Orphans arrive a few at a time. 65 with one clip referenced is past MASS_SWEEP_FLOOR,
        // and more like a database that no longer describes this folder; at 64 it is a sweep.
        let dir = tempfile::tempdir().unwrap();
        let s = store_in(dir.path());
        let (_id, kept) = insert_with_blob(&s, dir.path(), "h1", 64, "2026-09-14T10:00:00Z");
        written_an_hour_ago(&kept);
        let orphans: Vec<PathBuf> =
            (0..=MASS_SWEEP_FLOOR).map(|i| old_orphan(dir.path(), &format!("clip-{i}"))).collect();

        assert!(matches!(sweep_now(&s, dir.path()), BlobSweep::Skipped(_)));
        assert!(orphans.iter().all(|f| f.exists()), "a mass sweep moved something");

        std::fs::remove_file(&orphans[0]).unwrap();
        assert_eq!(sweep_now(&s, dir.path()), BlobSweep::Swept { held: MASS_SWEEP_FLOOR, expired: 0 });
    }

    #[test]
    fn orphans_moved_aside_are_deleted_after_a_week_and_not_before() {
        let dir = tempfile::tempdir().unwrap();
        let s = store_in(dir.path());
        let now = SystemTime::now();
        let folder = |age_days: u64| {
            let at = unix_seconds(now) - age_days * 86_400;
            let file = dir.path().join(ORPHANS_DIR).join(at.to_string()).join("clip").join("0.bin");
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, b"held").unwrap();
            file
        };
        let (expired, kept) = (folder(8), folder(6));

        let swept = sweep_blobs(&s, dir.path(), now, &|| now).unwrap();

        assert_eq!(swept, BlobSweep::Swept { held: 0, expired: 1 });
        assert!(!expired.exists());
        assert!(kept.exists());
    }

    #[test]
    fn a_clock_set_back_after_launch_does_not_make_a_new_blob_look_old() {
        // The cutoff is taken at launch. With the clock an hour fast then and corrected since, a
        // blob a capture wrote a second ago is older than the launch by the clock that stamped it.
        let dir = tempfile::tempdir().unwrap();
        let s = store_in(dir.path());
        let (_id, kept) = insert_with_blob(&s, dir.path(), "h1", 64, "2026-09-14T10:00:00Z");
        written_an_hour_ago(&kept);
        let fresh = blob_dir_for(dir.path(), "clip-in-flight").join("0.bin");
        std::fs::create_dir_all(fresh.parent().unwrap()).unwrap();
        std::fs::write(&fresh, b"just written").unwrap();
        let launched_an_hour_fast = SystemTime::now() + Duration::from_secs(3600);

        let swept = sweep_blobs(&s, dir.path(), launched_an_hour_fast, &SystemTime::now).unwrap();

        assert_eq!(swept, BlobSweep::Swept { held: 0, expired: 0 });
        assert!(fresh.exists());
    }

    // ── the regression test for Maccy's #2 complaint ─────────────────────

    #[test]
    fn ten_thousand_clips_settle_at_the_cap_with_no_blobs_left_behind() {
        // Spec §15.5.2 demands this be a regression test rather than a hope:
        // users report a 10 GB database and ~1 GB RSS because nothing is ever
        // purged. 10,000 inserts against a 999 cap, with on-disk blobs, asserts
        // all three halves of the fix — the count settles, the bytes settle,
        // and the files that backed the evicted rows are gone from disk.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let policy = EvictionPolicy {
            max_items: 999,
            max_total_bytes: 8 * 1024 * 1024,
            purge_after_days: 0,
        };

        let mut blob_paths = Vec::new();

        for i in 0..10_000u32 {
            // Every hundredth clip is a large one, so the byte budget and the
            // on-disk path are both exercised rather than just the count.
            if i % 100 == 0 {
                let (_id, path) = insert_with_blob(
                    &s,
                    dir.path(),
                    &format!("h{i}"),
                    INLINE_BLOB_MAX_BYTES + 1,
                    &format!("2026-09-14T{:02}:{:02}:{:02}Z", i / 3600, (i / 60) % 60, i % 60),
                );
                blob_paths.push(path);
            } else {
                insert(
                    &s,
                    &text_clip(
                        &format!("h{i}"),
                        "a clip like any other",
                        &format!("2026-09-14T{:02}:{:02}:{:02}Z", i / 3600, (i / 60) % 60, i % 60),
                    ),
                )
                .unwrap();
            }

            // Evict on every insert, as the pipeline does. Steady state is the
            // property under test; a single sweep at the end would prove much
            // less.
            evict(&s, &policy).unwrap();

            assert!(
                count(&s).unwrap() <= policy.max_items,
                "count exceeded the cap at insert {i}"
            );
        }

        assert_eq!(count(&s).unwrap(), policy.max_items, "count did not settle at the cap");
        assert!(
            total_bytes(&s).unwrap() <= policy.max_total_bytes,
            "byte budget was exceeded"
        );

        // Every blob whose clip was evicted must be off the disk. This is the
        // assertion that would have caught Maccy's 10 GB.
        let surviving_blobs = blob_paths.iter().filter(|p| p.exists()).count();
        let referenced: i64 = {
            let conn = s.conn();
            conn.query_row(
                "SELECT COUNT(*) FROM clip_flavors WHERE file_path IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(
            surviving_blobs as i64, referenced,
            "orphaned blob files were left on disk"
        );

        // And nothing is left for the sweeper to find, which means eviction
        // cleaned up rather than relying on the sweep.
        assert_eq!(sweep_orphaned_blobs(&s, dir.path()).unwrap(), 0);

        // **Spec §15.5.2's RSS half is deliberately not asserted here, and this
        // comment is the whole of the reason.**
        //
        // It used to be: `resident_kib()` before the loop, again after, and
        // `assert!(growth_mib < 256)` — inside an `if let (Some, Some)`. Four
        // things were wrong with it at once, and together they made a green run
        // evidence of nothing:
        //
        // 1. **The store is `Store::open_in_memory()`** (the `store()` helper
        //    above). So the number was growth of an in-RAM SQLite database, not
        //    of the app's on-disk one. With the cap off it would have measured
        //    the pager holding the entire history.
        // 2. **The process is shared.** This is one of ~1,200 tests in one
        //    binary under `-j 2`, so the RSS read includes every other test's
        //    allocations, and `saturating_sub` meant a concurrent test *freeing*
        //    memory read as zero growth — passing for the wrong reason.
        // 3. **It skipped rather than failed.** An unreadable `ps` was
        //    indistinguishable from a pass, which is this repository's own named
        //    failure mode (`secrets.rs`, `actions/ranking_fixture.rs`).
        // 4. **Start-versus-end is not a peak.** An FTS5 segment merge spike in
        //    the middle of the loop was invisible between two endpoints.
        //
        // The measurement now lives in `examples/depth_probe.rs`, which is its
        // own process doing nothing else, opens a real on-disk store under
        // `std::env::temp_dir()`, samples RSS *during* the loop and reports the
        // peak, and exits non-zero when the read fails. Measured there at
        // 10,000 inserts with both eviction budgets off: 8.3 MiB of peak growth
        // on an all-text mix and 15.5 MiB on a mix with screenshots, against the
        // 256 MiB this test used to allow.
        //
        // What stays here is everything above: the count settles at the cap, the
        // bytes settle under the byte budget, and the blobs behind evicted rows
        // leave the disk. Those are assertions about a count cap a user CHOOSES —
        // 999 was the shipped default when this was written and is now just the
        // number a Maccy user may type in. The default has no count cap, and its
        // steady state is
        // `ten_thousand_clips_under_the_shipped_defaults_settle_at_the_byte_budget`.
    }

    fn insert_with_blob(
        s: &Store,
        root: &Path,
        hash: &str,
        size: u64,
        at: &str,
    ) -> (String, PathBuf) {
        let id = new_id();
        let path = blob_dir_for(root, &id).join("0.bin");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, vec![0u8; size as usize]).unwrap();
        insert(
            s,
            &NewClip {
                id: id.clone(),
                kind: ClipKind::Image,
                hash: hash.into(),
                preview_text: String::new(),
                source: source(),
                meta: serde_json::json!({}),
                flavors: vec![NewFlavor {
                    uti: "public.png".into(),
                    bytes: FlavorBytes::OnDisk {
                        path: path.clone(),
                        byte_size: size,
                    },
                }],
                copied_at: at.into(),
            },
        )
        .unwrap();
        (id, path)
    }

    // ── timestamps ───────────────────────────────────────────────────────

    #[test]
    fn iso8601_formats_known_instants_exactly() {
        assert_eq!(iso8601(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        assert_eq!(
            iso8601(UNIX_EPOCH + Duration::from_secs(1_600_000_000)),
            "2020-09-13T12:26:40Z"
        );
        // A leap day, which is where a hand-rolled calendar conversion breaks
        // if it breaks at all.
        assert_eq!(
            iso8601(UNIX_EPOCH + Duration::from_secs(1_709_164_800)),
            "2024-02-29T00:00:00Z"
        );
        // A century that is not a leap year.
        assert_eq!(
            iso8601(UNIX_EPOCH + Duration::from_secs(4_107_542_400)),
            "2100-03-01T00:00:00Z"
        );
    }

    #[test]
    fn iso8601_strings_sort_chronologically() {
        // Every age comparison in this module is a string comparison. That is
        // only valid while the format is fixed-width — which is why there are
        // no fractional seconds.
        let mut stamps: Vec<String> = [0u64, 86_399, 86_400, 1_600_000_000, 1_800_000_000]
            .iter()
            .map(|s| iso8601(UNIX_EPOCH + Duration::from_secs(*s)))
            .collect();
        let sorted = stamps.clone();
        stamps.sort();
        assert_eq!(stamps, sorted);
        assert_eq!(stamps[0].len(), stamps[4].len(), "widths must match");
    }

    #[test]
    fn a_clock_before_the_epoch_clamps_rather_than_panicking() {
        let before = UNIX_EPOCH - Duration::from_secs(1);
        assert_eq!(iso8601(before), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn ids_are_time_sortable_so_ties_within_one_second_still_order() {
        let ids: Vec<String> = (0..50).map(|_| new_id()).collect();
        let mut sorted = ids.clone();
        sorted.sort();
        assert_eq!(ids, sorted, "uuidv7 ids must sort in creation order");
    }

    // ── Secrets ──────────────────────────────────────────────────────────

    /// A text clip, inserted, with `text` doubling as its hash so each test's fixture is
    /// unique without a counter.
    fn secret_fixture(s: &Store, text: &str) -> Clip {
        insert(s, &text_clip(text, text, "2026-09-17T10:00:00Z")).unwrap()
    }

    /// Rows whose **preview** contains `needle` — what the list draws, and what a
    /// masked row would leak to the highlighter.
    ///
    /// This was the search predicate when these tests were written
    /// (`preview_text LIKE '%…%'` in `list_clips`). Search has since moved to
    /// `clip_search`, so findability is [`indexed_matching`]'s job and this helper is
    /// now the narrower claim it always really made: the column the row renders no
    /// longer holds the secret.
    fn matching(s: &Store, needle: &str) -> Vec<String> {
        let conn = s.conn();
        let mut stmt = conn
            .prepare("SELECT preview_text FROM clips WHERE preview_text LIKE ?1")
            .unwrap();
        let rows = stmt
            .query_map([format!("%{needle}%")], |r| r.get::<_, String>(0))
            .unwrap();
        rows.map(|r| r.unwrap()).collect()
    }

    /// Clip ids a search for `needle` would actually return, straight from the index
    /// `store::search` queries.
    ///
    /// A trigram phrase rather than `store::search::search`, deliberately: these tests
    /// are about what is *in the index*, and going through the search would let a
    /// passing assertion mean "the query path filtered it out" instead of "the text is
    /// not there". For a secret, the difference between those two is the whole
    /// guarantee.
    fn indexed_matching(s: &Store, needle: &str) -> Vec<String> {
        let conn = s.conn();
        let mut stmt = conn
            .prepare(
                "SELECT c.id FROM clip_search JOIN clips c ON c.rowid = clip_search.rowid
                  WHERE clip_search MATCH ?1",
            )
            .unwrap();
        let rows = stmt
            .query_map([format!("\"{needle}\"")], |r| r.get::<_, String>(0))
            .unwrap();
        rows.map(|r| r.unwrap()).collect()
    }

    #[test]
    fn an_inserted_clips_whole_text_is_indexed_and_not_just_its_preview() {
        // The 4 KiB cliff at its source. `preview_text` stops at
        // PREVIEW_TEXT_MAX_BYTES, so indexing that column — as migration 1's
        // `clips_fts` did — is what made a word 5 KiB into a document unfindable.
        let s = store();
        let mut text = "filler ".repeat(1024);
        assert!(text.len() > crate::contracts::PREVIEW_TEXT_MAX_BYTES);
        text.push_str("marmalade");
        let clip = insert(&s, &{
            let mut new = text_clip("deep", &text, "2026-09-17T10:00:00Z");
            new.preview_text =
                truncate_on_char_boundary(&text, crate::contracts::PREVIEW_TEXT_MAX_BYTES)
                    .to_owned();
            new
        })
        .unwrap();

        assert!(matching(&s, "marmalade").is_empty(), "the preview cannot hold it");
        assert_eq!(indexed_matching(&s, "marmalade"), vec![clip.id]);
    }

    #[test]
    fn a_clip_that_arrives_already_hidden_is_never_indexed_by_its_contents() {
        // The one door the `clip_search_secret` trigger does not cover: it fires on
        // UPDATE, and an INSERT of an already-hidden row — which M4's sync merge will
        // eventually do — would otherwise index the very text the flag exists to hide.
        let s = store();
        let clip = insert(&s, &{
            let mut new = text_clip("tok", "ghp_averyrealsecrettoken", "2026-09-17T10:00:00Z");
            new.preview_text = "prod deploy token".into();
            new.meta = serde_json::json!({ META_SECRET_KEY: true, META_LABEL_KEY: "prod deploy token" });
            new
        })
        .unwrap();

        assert!(indexed_matching(&s, "averyrealsecrettoken").is_empty());
        assert_eq!(indexed_matching(&s, "deploy"), vec![clip.id]);
    }

    #[test]
    fn marking_a_clip_secret_replaces_its_preview_with_its_name() {
        // The masking has to happen in the *data*, not only in the renderer: the row draws
        // `preview_text` and every search filters on it, so a secret whose preview still
        // held the token would be both visible and findable however carefully the UI hid
        // it. It would also leak through the highlighter, which paints match spans over the
        // preview — matched characters of a password, drawn on screen.
        let s = store();
        let clip = secret_fixture(&s, "ghp_averyrealsecrettoken");
        set_label(&s, &clip.id, Some("prod deploy token")).unwrap();

        let hidden = set_secret(&s, &clip.id, true).unwrap().unwrap();

        assert!(is_secret(&hidden));
        assert_eq!(hidden.preview_text, "prod deploy token");
        assert!(!hidden.preview_text.contains("ghp_"));
    }

    #[test]
    fn a_secret_stops_matching_a_search_for_its_contents_but_keeps_matching_its_name() {
        let s = store();
        let clip = secret_fixture(&s, "ghp_averyrealsecrettoken");
        set_label(&s, &clip.id, Some("prod deploy token")).unwrap();
        assert_eq!(matching(&s, "averyrealsecrettoken").len(), 1);

        set_secret(&s, &clip.id, true).unwrap();

        assert!(
            matching(&s, "averyrealsecrettoken").is_empty(),
            "the token is still reachable by searching for it"
        );
        // Findable by name — the whole reason the preview becomes the name rather than
        // going blank. A blank preview cannot be reached by any query at all, and "Dibs
        // lost my token" is worse than showing a name.
        assert_eq!(matching(&s, "deploy").len(), 1);
    }

    #[test]
    fn hiding_a_clip_takes_its_contents_out_of_the_search_index_as_well() {
        // The assertion above checks the column the row *draws*; this one checks the
        // structure a search actually queries. They are different tables now, and the
        // index is the one with teeth: a hidden clip that can still be found by typing
        // its contents is a security regression, not a search feature.
        let s = store();
        let clip = secret_fixture(&s, "ghp_averyrealsecrettoken");
        set_label(&s, &clip.id, Some("prod deploy token")).unwrap();
        assert_eq!(indexed_matching(&s, "averyrealsecrettoken"), vec![clip.id.clone()]);

        set_secret(&s, &clip.id, true).unwrap();

        assert!(
            indexed_matching(&s, "averyrealsecrettoken").is_empty(),
            "the token is still in the search index"
        );
        assert_eq!(indexed_matching(&s, "deploy"), vec![clip.id.clone()]);

        // And revealing puts it back, from the flavour rather than from a shadow copy.
        set_secret(&s, &clip.id, false).unwrap();
        assert_eq!(indexed_matching(&s, "averyrealsecrettoken"), vec![clip.id]);
    }

    #[test]
    fn a_secret_still_pastes_its_real_contents() {
        // `clip_flavors` is deliberately untouched. A secret you cannot paste is not a
        // secret, it is a deleted clip.
        let s = store();
        let clip = secret_fixture(&s, "ghp_averyrealsecrettoken");
        set_secret(&s, &clip.id, true).unwrap();

        assert_eq!(
            plain_text(&s, &clip.id).unwrap().as_deref(),
            Some("ghp_averyrealsecrettoken")
        );
    }

    #[test]
    fn unmarking_restores_the_contents_from_the_flavor() {
        // No shadow copy: marking something secret must not *add* a copy of it to the
        // database, so the text comes back from the flavour that was always there.
        let s = store();
        let clip = secret_fixture(&s, "ghp_averyrealsecrettoken");
        set_label(&s, &clip.id, Some("prod deploy token")).unwrap();

        set_secret(&s, &clip.id, true).unwrap();
        let shown = set_secret(&s, &clip.id, false).unwrap().unwrap();

        assert!(!is_secret(&shown));
        assert_eq!(shown.preview_text, "ghp_averyrealsecrettoken");
        assert_eq!(matching(&s, "averyrealsecrettoken").len(), 1);
    }

    #[test]
    fn a_secret_with_no_name_hides_everything_rather_than_refusing() {
        // Naming first is the better flow and the UI says so, but refusing to hide an
        // unnamed clip would mean the one moment a user reaches for this — a token already
        // on screen in front of someone — is the moment it does not work.
        let s = store();
        let clip = secret_fixture(&s, "ghp_averyrealsecrettoken");

        let hidden = set_secret(&s, &clip.id, true).unwrap().unwrap();

        assert_eq!(hidden.preview_text, "");
        assert!(is_secret(&hidden));
        assert!(matching(&s, "ghp_").is_empty());
    }

    #[test]
    fn marking_a_secret_pins_it_so_eviction_cannot_take_it() {
        // Every eviction budget deletes `pinned = 0` rows and only those. A secret the user
        // deliberately marked, silently lost to their next 999 copies, is the same class of
        // bug as Maccy's disappearing pins arriving through a new door.
        let s = store();
        let clip = secret_fixture(&s, "ghp_averyrealsecrettoken");
        assert!(!clip.pinned);

        let hidden = set_secret(&s, &clip.id, true).unwrap().unwrap();

        assert!(hidden.pinned, "a secret was left unprotected from eviction");
    }

    #[test]
    fn unmarking_a_secret_does_not_unpin_it() {
        // One-directional, exactly like clearing a name: a pin with no secret is an
        // ordinary pin, and revealing a clip must not also discard the keep-this flag.
        let s = store();
        let clip = secret_fixture(&s, "ghp_averyrealsecrettoken");
        set_secret(&s, &clip.id, true).unwrap();

        let shown = set_secret(&s, &clip.id, false).unwrap().unwrap();

        assert!(shown.pinned);
    }

    #[test]
    fn marking_a_secret_keeps_the_rest_of_the_metadata() {
        // Read-modify-write, not replace. `meta` also holds dimensions, line counts and
        // thumbnails, and a thumbnail that vanished the first time a clip was hidden is a
        // bug nobody would connect to hiding.
        let s = store();
        let mut new = text_clip("h-meta", "some text", "2026-09-17T10:00:00Z");
        new.meta = serde_json::json!({ "lineCount": 3, "thumbnail": "data:…" });
        let clip = insert(&s, &new).unwrap();

        let hidden = set_secret(&s, &clip.id, true).unwrap().unwrap();

        assert_eq!(hidden.meta.get("lineCount"), Some(&serde_json::json!(3)));
        assert_eq!(hidden.meta.get("thumbnail"), clip.meta.get("thumbnail"));
    }

    #[test]
    fn a_name_given_after_hiding_is_what_the_row_shows_next_time() {
        // The two features compose in both orders. Hiding first then naming has to work,
        // because "hide this *now*" is the urgent half and naming is the tidy-up.
        let s = store();
        let clip = secret_fixture(&s, "ghp_averyrealsecrettoken");
        set_secret(&s, &clip.id, true).unwrap();

        set_label(&s, &clip.id, Some("prod deploy token")).unwrap();
        // `set_label` does not touch `preview_text`, so re-hiding is what adopts the name.
        let hidden = set_secret(&s, &clip.id, true).unwrap().unwrap();

        assert_eq!(hidden.preview_text, "prod deploy token");
    }

    #[test]
    fn a_restored_secret_is_truncated_like_a_captured_one() {
        // `truncate_on_char_boundary` here is a copy of the capture pipeline's rule; this is
        // what keeps the two agreeing. Multi-byte on purpose, so a naive byte slice would
        // panic rather than merely differ.
        let s = store();
        let long = "é".repeat(crate::contracts::PREVIEW_TEXT_MAX_BYTES);
        let mut new = text_clip("h-long", &long, "2026-09-17T10:00:00Z");
        // The capture pipeline truncates before it stores; this fixture inserts directly,
        // so it does the same thing here to make the comparison meaningful.
        new.preview_text = truncate_on_char_boundary(&long, crate::contracts::PREVIEW_TEXT_MAX_BYTES).to_owned();
        let clip = insert(&s, &new).unwrap();
        let captured = clip.preview_text.clone();

        set_secret(&s, &clip.id, true).unwrap();
        let shown = set_secret(&s, &clip.id, false).unwrap().unwrap();

        assert_eq!(shown.preview_text, captured);
        assert!(shown.preview_text.len() <= crate::contracts::PREVIEW_TEXT_MAX_BYTES);
    }

    #[test]
    fn hiding_a_clip_that_is_gone_is_not_an_error() {
        // Same reasoning as `bump_copy` and `set_label`: by the time the keystroke arrives,
        // eviction may legitimately have removed the row.
        let s = store();
        assert!(set_secret(&s, "nope", true).unwrap().is_none());
    }

    #[test]
    fn a_clip_is_not_secret_until_it_is_marked() {
        let s = store();
        assert!(!is_secret(&secret_fixture(&s, "ordinary text")));
    }

    // ── eviction: the byte budget's zero sentinel ─────────────────────────
    //
    // Filed here rather than beside its byte-budget siblings on purpose: the
    // tests above are cited by `path:line` from outside this repository, and a
    // test inserted mid-module moves every citation below it.

    #[test]
    fn a_zero_byte_budget_means_unlimited_rather_than_delete_everything() {
        // Spec §15.5.2. `0` is what `clipboard.maxTotalBytes` documents as
        // unlimited, and `over_budget_ids` walks while `total > budget` — so
        // without `if policy.max_total_bytes > 0`, a budget of zero does not
        // mean unlimited, it means *delete every unpinned clip there is*, since
        // no number of deletions makes a non-empty store fit inside zero. The
        // other two sentinels each have this test already
        // (`a_zero_count_budget_means_unlimited_rather_than_delete_everything`
        // and `a_zero_day_budget_never_purges`); the byte budget was the one
        // guard whose removal no test would have noticed.
        let s = store();

        // Pinned, and larger than nothing, so this fixture also holds the pin
        // exemption on the unlimited path — the one setting
        // `a_named_clip_survives_every_eviction_budget` does not run at.
        let pinned = text_clip("keep", "the one I pinned", "2026-09-01T10:00:00Z");
        insert(&s, &pinned).unwrap();
        set_pinned(&s, &pinned.id, true).unwrap();

        for i in 0..4 {
            insert(
                &s,
                &NewClip {
                    flavors: vec![NewFlavor {
                        uti: "public.utf8-plain-text".into(),
                        bytes: FlavorBytes::Inline(vec![b'x'; 1000]),
                    }],
                    ..text_clip(&format!("h{i}"), "x", &format!("2026-09-14T10:00:{i:02}Z"))
                },
            )
            .unwrap();
        }
        let before = total_bytes(&s).unwrap();
        // A store of zero bytes already fits inside a budget of zero, so it
        // would pass whether the sentinel is honoured or not.
        assert!(before > 0, "this fixture has to be over zero to prove anything");

        let report = evict(
            &s,
            &EvictionPolicy {
                max_items: 0,
                max_total_bytes: 0,
                purge_after_days: 0,
            },
        )
        .unwrap();

        assert_eq!(
            report.by_bytes, 0,
            "a budget of 0 evicted by bytes; {} of 5 clips survived",
            count(&s).unwrap()
        );
        assert_eq!(count(&s).unwrap(), 5, "1 pinned + 4 unpinned, none of them evicted");
        assert_eq!(total_bytes(&s).unwrap(), before);
        assert!(get(&s, &pinned.id).unwrap().is_some());
    }

    // ── the byte budget counts what the history occupies ─────────────────
    //
    // Filed at the end of the module rather than beside the byte-budget tests
    // above, because those are cited by `path:line` from the spec repository and
    // tests inserted mid-module move every citation below them.

    #[test]
    fn a_text_clip_costs_the_byte_budget_every_copy_the_database_keeps_of_it() {
        // `clipboard.maxTotalBytes` was enforced against the flavours alone. A text
        // clip is stored three times — the flavour, `preview_text`, the search
        // index's own content — plus a trigram index several times the text, plus a
        // uuid key, a hash and their indexes. Measured by `examples/depth_probe.rs`
        // (6a51157): 13.85x the flavour bytes for an all-text history, so the shipped
        // 2 GiB admitted about 27 GiB of disk.
        let s = store();
        let empty = total_bytes(&s).unwrap();
        let text = "a line of prose about marmalade, long enough to index. ".repeat(40);
        for i in 0..200 {
            insert(&s, &text_clip(&format!("t{i}"), &format!("{text}{i}"), "2026-09-14T10:00:00Z"))
                .unwrap();
        }
        let flavours: u64 = {
            let conn = s.conn();
            conn.query_row("SELECT SUM(byte_size) FROM clip_flavors", [], |r| r.get::<_, i64>(0))
                .unwrap() as u64
        };

        let grew = total_bytes(&s).unwrap() - empty;
        assert!(
            grew >= 3 * flavours,
            "200 text clips grew the budget's total by {grew} bytes for {flavours} bytes of \
             flavour — fewer than the three copies of the text the database holds"
        );
    }

    #[test]
    fn a_thumbnail_counts_toward_the_byte_budget_though_it_is_not_a_flavour() {
        // DIBS-079 criterion 7. A thumbnail lives in `clips.meta_json`, which no sum
        // over `clip_flavors` can see, so it was the hole `capture/thumbnail.rs`
        // documented: bounded, but uncounted.
        //
        // Ten of them and a margin, because the total moves in whole 4 KiB pages and
        // a small row can land in space a page already had: one thumbnail and its
        // flavour measured as exactly three pages. Before, ten grew it by 10 KiB.
        let s = store();
        let before = total_bytes(&s).unwrap();
        let thumbnail = format!("data:image/png;base64,{}", "A".repeat(16 * 1024));
        for i in 0..10 {
            insert(
                &s,
                &NewClip {
                    kind: ClipKind::Image,
                    meta: serde_json::json!({ "thumbnail": thumbnail }),
                    flavors: vec![NewFlavor {
                        uti: "public.png".into(),
                        bytes: FlavorBytes::Inline(vec![0u8; 1024]),
                    }],
                    ..text_clip(&format!("img{i}"), "", "2026-09-14T10:00:00Z")
                },
            )
            .unwrap();
        }

        let grew = total_bytes(&s).unwrap() - before;
        assert!(
            grew >= 10 * 15 * 1024,
            "ten 16 KiB thumbnails with 1 KiB flavours grew the total by {grew}"
        );
    }

    #[test]
    fn a_pass_that_stops_at_its_allowance_still_over_hands_the_rest_to_the_drain() {
        // A pass is bounded (`EVICT_MAX_PER_PASS`), so a history over by more than that many
        // clips is left over — a backlog, which the drain must carry rather than the next copy
        // whenever that comes, while the trim notice says "more will go" (the verifier, at the
        // merge). One with nothing left to take — every clip pinned — is not, or the drain
        // would spin.
        let s = store();
        for i in 0..300 {
            insert(&s, &text_clip(&format!("h{i}"), "a short clip", &format!("2026-09-14T10:{:02}:{:02}Z", i / 60, i % 60)))
                .unwrap();
        }
        let each = cost_of(&s, &find_by_hash(&s, "h0").unwrap().unwrap().id);
        let policy = EvictionPolicy {
            max_total_bytes: total_bytes(&s).unwrap() - 40 * each,
            ..EvictionPolicy::UNLIMITED
        };
        s.drain_signal().take_wake();

        let report = evict(&s, &policy).unwrap();

        assert_eq!(report.by_bytes, EVICT_MAX_PER_PASS, "the pass stops at its allowance");
        assert!(total_bytes(&s).unwrap() > policy.max_total_bytes, "the premise: still over");
        assert!(report.backlog, "still over with clips to take, and no backlog said");
        assert!(s.drain_signal().take_wake(), "the drain was not told");

        // An allowance spent by the count budget leaves the byte budget's backlog said too.
        let both = EvictionPolicy {
            max_items: 300 - 12 - EVICT_MAX_PER_PASS as u64,
            ..policy
        };
        let report = evict_at(&s, &both, SystemTime::now()).unwrap();
        assert_eq!((report.by_count, report.by_bytes), (EVICT_MAX_PER_PASS, 0));
        assert!(report.backlog, "over its byte budget, with the allowance gone to the count");

        // Nothing left to take: no backlog, or the drain would pass forever.
        let pinned = store();
        let id = text_clip("p", "pinned, so never taken", "2026-09-14T10:00:00Z");
        insert(&pinned, &id).unwrap();
        set_pinned(&pinned, &id.id, true).unwrap();
        let none = evict(&pinned, &EvictionPolicy { max_total_bytes: 1, ..EvictionPolicy::UNLIMITED }).unwrap();
        assert!(!none.backlog, "a history nothing can be taken from is a backlog");
    }

    #[test]
    fn a_history_one_byte_over_its_budget_gives_up_one_clip_not_a_run_of_them() {
        // The steady state of a history at its budget: each capture pushes it over by about
        // one clip. Removing one frees its cost exactly, so one byte over is one clip, the
        // oldest — and the history is then at or under the budget, which it was not while the
        // budget measured pages: removing a small clip freed no page of its own, the walk
        // re-measured, and each capture at the budget cost 1.31 evictions (the verifier,
        // round 3).
        let s = store();
        for i in 0..300 {
            insert(&s, &text_clip(&format!("h{i}"), "a short clip", &format!("2026-09-14T10:{:02}:{:02}Z", i / 60, i % 60)))
                .unwrap();
        }
        let before = total_bytes(&s).unwrap();
        let oldest = find_by_hash(&s, "h0").unwrap().unwrap().id;
        let oldest_cost = cost_of(&s, &oldest);
        let budget = before - 1;

        let report = evict(
            &s,
            &EvictionPolicy {
                max_total_bytes: budget,
                ..EvictionPolicy::UNLIMITED
            },
        )
        .unwrap();

        assert_eq!(report.removed_ids, vec![oldest.clone()], "one byte over is the oldest clip");
        assert_eq!(total_bytes(&s).unwrap(), before - oldest_cost);
        assert!(total_bytes(&s).unwrap() <= budget);
        assert!(!report.backlog);
    }

    #[test]
    fn the_byte_walk_reads_the_oldest_clips_off_an_index_and_can_stop() {
        // With the 999-item cap gone the byte budget is the only budget left, and a
        // history at its budget runs this walk after EVERY capture. It used to be
        // `GROUP BY c.id ORDER BY c.last_copied_at`, which materialises and sorts
        // every unpinned clip before it can name the first: measured at 100,000 clips
        // (debug) that was 133 ms per capture to remove one clip. Read in order off
        // `idx_clips_pinned_last_copied`, it costs the clips it removes.
        //
        // `LAST TERM` is allowed: the id tiebreak sorts each run of equal copy times
        // as it reaches it, which is lazy (migration 8). A whole-statement sorter is
        // not.
        let s = store();
        let conn = s.conn();
        let steps: Vec<String> = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {BYTE_WALK_SQL}"))
            .unwrap()
            // The id a capture spares (`evict_sparing`), so the plan is the capture's.
            .query_map(["some-clip-id"], |r| r.get::<_, String>(3))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert!(
            steps.iter().any(|step| step.contains("INDEX idx_clips_pinned_last_copied")),
            "the walk is not read off the history's order: {steps:?}"
        );
        // At most the lazy per-run sort of clips last copied in the same second
        // (migration 8); never a sorter over the statement.
        assert!(
            !steps.iter().any(|step| step == "USE TEMP B-TREE FOR ORDER BY"),
            "the walk sorts before removing anything: {steps:?}"
        );
        assert!(
            !steps.iter().any(|step| step.contains("GROUP BY")),
            "the walk groups the whole history before removing anything: {steps:?}"
        );
    }

    #[test]
    fn ten_thousand_clips_under_the_shipped_defaults_settle_at_the_byte_budget() {
        // The default history has no count ceiling, so the byte budget is the only
        // thing between it and spec §15.5.2's 10 GB database. This is the steady
        // state the defaults promise, shaped like the capped test above: the shipped
        // policy (count unlimited, age off, bytes on), its 2 GiB scaled to what ten
        // thousand test clips can reach, one clip in a hundred carrying a file past
        // the spill boundary, and an eviction after every insert as the pipeline
        // runs it. The total holds at the budget to within one clip; the count stops
        // growing; and no file outlives its clip.
        let settings_dir = tempfile::tempdir().unwrap();
        let shipped = EvictionPolicy::from_settings(&Settings::load(settings_dir.path()));
        assert_eq!(shipped.max_items, 0, "the premise: the shipped defaults cap no count");
        let budget: u64 = 4 * 1024 * 1024;
        let policy = EvictionPolicy {
            max_total_bytes: budget,
            ..shipped
        };
        // One clip past the spill boundary, which costs more than one bounded pass can free
        // in short clips (`EVICT_MAX_PER_PASS`): the next inserts' passes carry the rest, as
        // the drain would.
        let slack = INLINE_BLOB_MAX_BYTES + 64 * 1024;

        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let mut blob_paths = Vec::new();
        let mut counts = Vec::new();
        for i in 0..10_000u32 {
            let at = format!("2026-09-14T{:02}:{:02}:{:02}Z", i / 3600, (i / 60) % 60, i % 60);
            if i % 100 == 0 {
                let (_id, path) =
                    insert_with_blob(&s, dir.path(), &format!("h{i}"), INLINE_BLOB_MAX_BYTES + 1, &at);
                blob_paths.push(path);
            } else {
                insert(&s, &text_clip(&format!("h{i}"), "a clip like any other", &at)).unwrap();
            }
            evict(&s, &policy).unwrap();

            let total = total_bytes(&s).unwrap();
            assert!(
                total <= budget + slack,
                "insert {i}: the history holds {total} bytes against a budget of {budget}"
            );
            if i % 1000 == 999 {
                counts.push(count(&s).unwrap());
            }
        }

        // Settled, not drifting: the last four thousand inserts neither grew the
        // history nor ate into it, so the budget is a steady state and not a slow
        // leak or a slow purge.
        let (settled, last) = (counts[5], counts[9]);
        assert!(
            last * 10 >= settled * 9 && last * 10 <= settled * 11,
            "the count did not settle: {counts:?}"
        );

        let surviving_blobs = blob_paths.iter().filter(|p| p.exists()).count();
        let referenced: i64 = s
            .conn()
            .query_row("SELECT COUNT(*) FROM clip_flavors WHERE file_path IS NOT NULL", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(surviving_blobs as i64, referenced, "orphaned blob files were left on disk");
        assert_eq!(sweep_orphaned_blobs(&s, dir.path()).unwrap(), 0);
    }
    #[test]
    fn one_eviction_removes_a_bounded_number_of_clips_oldest_first_and_the_next_carries_on() {
        // The verifier measured a single capture 4 MiB over the budget at a million
        // clips removing 5,690 clips in 12.1 s (secure-delete makes each delete
        // ~2 ms there), holding the store's one connection the whole time — so copies
        // made meanwhile could be missed. One screenshot captured at the budget over a
        // history of short text does exactly that. And the other two budgets are the
        // same shape when a user lowers them: "keep 999" over a million clips was one
        // pass deleting 999,001.
        //
        // So one eviction removes at most `EVICT_MAX_PER_PASS` clips, oldest first,
        // whichever budget asks, says there is more (`backlog`), and the next capture's
        // pass carries on.
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let fill = |s: &Store| -> Vec<String> {
            (0..100u64)
                .map(|i| {
                    // 120 days old down to 21: the newest ten are inside thirty days.
                    let clip = text_clip(&format!("h{i}"), "x", &iso8601(now - Duration::from_secs((120 - i) * 86_400)));
                    insert(s, &clip).unwrap();
                    clip.id
                })
                .collect()
        };
        let policies = [
            ("age", EvictionPolicy { purge_after_days: 30, ..EvictionPolicy::UNLIMITED }),
            ("count", EvictionPolicy { max_items: 10, ..EvictionPolicy::UNLIMITED }),
            ("bytes", EvictionPolicy { max_total_bytes: 1, ..EvictionPolicy::UNLIMITED }),
        ];
        for (name, policy) in policies {
            let s = store();
            let ids = fill(&s);
            let first = evict_at(&s, &policy, now).unwrap();
            assert_eq!(first.removed_ids.len(), EVICT_MAX_PER_PASS, "{name}: one pass removed {}", first.removed_ids.len());
            assert!(first.backlog, "{name}: a pass that stopped short must say so");
            assert_eq!(first.removed_ids, ids[..EVICT_MAX_PER_PASS].to_vec(), "{name}: oldest first");

            let mut passes = 1;
            while evict_at(&s, &policy, now).unwrap().backlog {
                passes += 1;
                assert!(passes < 10, "{name}: the backlog never drained");
            }
            let left = count(&s).unwrap();
            let want = match name {
                "age" => 10,   // the clips copied within thirty days
                "count" => 10,
                _ => 0,        // a one-byte budget keeps nothing unpinned
            };
            assert_eq!(left, want, "{name}: after the backlog drained");
        }
    }
    #[test]
    fn notes_and_conversations_do_not_cost_the_clipboard_history_its_budget() {
        // `total_bytes` counted every page in use in `dibs.db` — and notes, their
        // index, AI conversations and latches live there too — while the tooltip says
        // "Everything the history occupies". So a long note or a long chat moved the
        // budget, and past it the eviction removed CLIPS to pay for text the user had
        // written elsewhere, with nothing on screen to say why. Now the history's own
        // tables are counted and the rest is subtracted page for page.
        let s = store();
        for i in 0..20 {
            insert(&s, &text_clip(&format!("h{i}"), "a clip", "2026-09-14T10:00:00Z")).unwrap();
        }
        let before = total_bytes(&s).unwrap();

        let note = crate::store::notes::create(&s).unwrap();
        crate::store::notes::update(&s, &note.id, "long", &"a paragraph of a note. ".repeat(10_000))
            .unwrap();
        let chat = crate::store::conversations::create(&s, "anthropic", "a-model", "a chat").unwrap();
        crate::store::conversations::append_message(
            &s,
            &chat.id,
            crate::ai::provider::Role::Assistant,
            &"a long answer. ".repeat(10_000),
            None,
        )
        .unwrap();

        assert_eq!(
            total_bytes(&s).unwrap(),
            before,
            "~380 KB of notes and conversation moved the clipboard history's byte budget"
        );
    }
    #[test]
    fn every_eviction_phase_reads_its_oldest_clips_straight_off_an_index() {
        // Every phase is bounded to `EVICT_MAX_PER_PASS` clips, and a bound is only
        // a bound if the rows arrive in order and the read can stop: a sorter of any
        // kind reads the whole run first. Real values bound, as `search::tests::plan`
        // does, so the plan is the one that executes.
        let s = store();
        let conn = s.conn();
        let plan = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> Vec<String> {
            conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map(params, |r| r.get::<_, String>(3))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };
        for (name, steps) in [
            ("age", plan(AGE_SQL, &[&"2026-09-01T00:00:00Z", &33i64])),
            ("count", plan(OVERFLOW_SQL, &[&33i64, &"some-clip-id"])),
            ("bytes", plan(BYTE_WALK_SQL, &[&"some-clip-id"])),
        ] {
            assert!(
                steps.iter().any(|step| step.contains("INDEX idx_clips_pinned_last_copied")),
                "{name}: not read off the history's order: {steps:?}"
            );
            assert!(
                !steps.iter().any(|step| step == "USE TEMP B-TREE FOR ORDER BY"),
                "{name} sorts the whole history: {steps:?}"
            );
        }
    }
    /// Run the drain until a pass reports no backlog, and say how many passes it took.
    fn drain_to_settled(s: &Store, policy: EvictionPolicy) -> usize {
        let passes = std::cell::Cell::new(0usize);
        run_drain(
            s,
            || policy,
            |report| {
                passes.set(passes.get() + 1);
                if !report.backlog || passes.get() > 10_000 {
                    s.stop_drain();
                }
            },
            Duration::ZERO,
            Duration::ZERO,
        );
        passes.get()
    }

    /// `clips` short text clips, a second apart, and a budget none of them fits: every
    /// pass is a full one, and `clips / EVICT_MAX_PER_PASS` of them are needed.
    fn a_backlog_of(s: &Store, clips: u32) -> EvictionPolicy {
        for i in 0..clips {
            let at = format!("2026-09-14T{:02}:{:02}:{:02}Z", i / 3600, (i / 60) % 60, i % 60);
            insert(s, &text_clip(&format!("b{i}"), "a short clip", &at)).unwrap();
        }
        EvictionPolicy { max_total_bytes: 1, ..EvictionPolicy::UNLIMITED }
    }

    /// What a drain on its own thread reports: one message per pass, until it returns.
    /// Panics if it is still running `within` after its last pass.
    fn passes_until_it_returns(rx: &std::sync::mpsc::Receiver<usize>, within: Duration) -> Vec<usize> {
        let mut passes = Vec::new();
        loop {
            match rx.recv_timeout(within) {
                Ok(removed) => passes.push(removed),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return passes,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    panic!("the drain is still running after {} passes: {passes:?}", passes.len())
                }
            }
        }
    }

    #[test]
    fn told_to_stop_the_drain_finishes_the_pass_it_is_in_and_starts_no_other() {
        // `stop` was `|| false`: nothing ended the drain, so a handover to another copy
        // of Dibs, or the app's exit, could find it part-way through a backlog and
        // starting pass after pass of deletes on a history this process no longer owns.
        // The stop is asked for during the third pass (`policy` is read as each begins).
        let s = std::sync::Arc::new(store());
        let policy = a_backlog_of(&s, 200);
        let (tx, rx) = std::sync::mpsc::channel();
        let drain = {
            let s = s.clone();
            std::thread::spawn(move || {
                let passes = std::cell::Cell::new(0usize);
                run_drain(
                    &s,
                    || {
                        if passes.get() == 2 {
                            s.stop_drain();
                        }
                        policy
                    },
                    |report| {
                        passes.set(passes.get() + 1);
                        tx.send(report.removed_ids.len()).unwrap();
                    },
                    Duration::ZERO,
                    Duration::ZERO,
                );
            })
        };
        let passes = passes_until_it_returns(&rx, Duration::from_secs(10));
        drain.join().unwrap();
        assert_eq!(passes, vec![EVICT_MAX_PER_PASS; 3], "the pass under way finished whole, and no other began");
        assert_eq!(count(&s).unwrap(), 200 - 3 * EVICT_MAX_PER_PASS as u64);
    }

    #[test]
    fn a_drain_with_nothing_to_do_sleeps_until_woken_and_stops_when_told() {
        // It passed every 2 s for as long as Dibs ran — every budget read again on an
        // idle Mac. It passes at launch, then when woken: by a capture whose pass left a
        // backlog, or by a budget changed in Settings.
        let s = std::sync::Arc::new(store());
        insert(&s, &text_clip("a", "one clip", "2026-09-14T10:00:00Z")).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let drain = {
            let s = s.clone();
            std::thread::spawn(move || {
                run_drain(
                    &s,
                    || EvictionPolicy::UNLIMITED,
                    |report| tx.send(report.removed_ids.len()).unwrap(),
                    Duration::ZERO,
                    Duration::ZERO,
                );
            })
        };
        rx.recv_timeout(Duration::from_secs(10)).expect("the pass at launch");
        assert!(
            rx.recv_timeout(Duration::from_millis(200)).is_err(),
            "it passed again with nothing to do and nobody asking"
        );
        s.wake_drain();
        rx.recv_timeout(Duration::from_secs(10)).expect("a wake is a pass");
        s.stop_drain();
        assert_eq!(passes_until_it_returns(&rx, Duration::from_secs(10)), Vec::<usize>::new());
        drain.join().unwrap();
    }

    #[test]
    fn with_an_age_budget_on_the_drain_looks_again_without_being_woken() {
        // A clip ages past its date with nobody copying anything, so an age budget is the
        // one that needs the drain to look again unasked (an hour, in the app).
        let s = std::sync::Arc::new(store());
        insert(&s, &text_clip("a", "one clip", "2026-09-14T10:00:00Z")).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let drain = {
            let s = s.clone();
            std::thread::spawn(move || {
                run_drain(
                    &s,
                    || EvictionPolicy { purge_after_days: 3_650, ..EvictionPolicy::UNLIMITED },
                    |report| tx.send(report.removed_ids.len()).unwrap(),
                    Duration::ZERO,
                    Duration::from_millis(20),
                );
            })
        };
        rx.recv_timeout(Duration::from_secs(10)).expect("the pass at launch");
        rx.recv_timeout(Duration::from_secs(10)).expect("a second look, unasked");
        s.stop_drain();
        passes_until_it_returns(&rx, Duration::from_secs(10));
        drain.join().unwrap();
    }

    #[test]
    fn a_capture_leaves_a_backlog_to_the_drain_working_on_it_and_wakes_it() {
        // While a 64 MiB backlog drained, a capture took 148 ms (p50) against 1.4 ms with
        // none (the verifier, at a million clips): it queued behind the drain's pass and
        // then ran one of its own over the same oldest rows.
        let s = store();
        let policy = a_backlog_of(&s, 100);
        let signal = s.drain_signal();
        assert!(signal.take_wake(), "a new store's drain has its launch pass to make");

        // Mid-pass: the drain holds the lock. Held on another thread until the capture
        // returns, or five seconds, so a capture that waited for it fails rather than hangs.
        std::thread::scope(|scope| {
            let (held_tx, held) = std::sync::mpsc::channel();
            let (release, release_rx) = std::sync::mpsc::channel::<()>();
            let drain_store = &s;
            scope.spawn(move || {
                let _drain_mid_pass = drain_store.eviction_lock();
                held_tx.send(()).unwrap();
                let _ = release_rx.recv_timeout(Duration::from_secs(5));
            });
            held.recv().unwrap();
            let report = evict(&s, &policy).unwrap();
            let _ = release.send(());
            assert!(report.is_empty(), "the capture waited out the drain's pass and ran its own");
        });
        assert!(signal.take_wake(), "the drain was told about the clip just added");

        // Resting between two passes: the lock is free, and the backlog is the drain's.
        signal.draining.store(true, Ordering::SeqCst);
        assert!(evict(&s, &policy).unwrap().is_empty(), "a capture between the drain's passes ran its own");
        assert!(signal.take_wake());
        signal.draining.store(false, Ordering::SeqCst);

        // No drain at work: the capture's own pass, which hands on what it leaves.
        let own = evict(&s, &policy).unwrap();
        assert_eq!(own.removed_ids.len(), EVICT_MAX_PER_PASS);
        assert!(own.backlog);
        assert!(signal.take_wake(), "a backlog the capture's pass left is the drain's to carry");
        assert_eq!(count(&s).unwrap(), 100 - EVICT_MAX_PER_PASS as u64, "only the capture's own pass removed anything");
    }

    #[test]
    fn a_drain_that_dies_part_way_through_a_backlog_hands_eviction_back_to_the_captures() {
        // A capture gives way while the drain is working through a backlog. A drain that
        // died doing so must not leave that standing, or no capture would evict again
        // and the history would grow without a bound.
        let s = std::sync::Arc::new(store());
        let policy = a_backlog_of(&s, 50);
        let drain = {
            let s = s.clone();
            std::thread::spawn(move || {
                run_drain(&s, || policy, |_| panic!("a pass that fails"), Duration::ZERO, Duration::ZERO);
            })
        };
        assert!(drain.join().is_err(), "the premise: the drain died");
        let own = evict(&s, &policy).unwrap();
        assert_eq!(own.removed_ids.len(), EVICT_MAX_PER_PASS, "the capture left its pass to a drain that is gone");
    }

    #[test]
    fn the_drain_rests_twice_as_long_as_its_pass_took_and_never_less_than_the_gap() {
        let gap = Duration::from_millis(25);
        assert_eq!(drain_rest(gap, Duration::from_millis(5)), gap);
        assert_eq!(drain_rest(gap, Duration::from_millis(40)), Duration::from_millis(80));
    }

    #[test]
    fn a_burst_of_large_copies_over_short_text_is_cleared_off_the_capture_path() {
        // A capture adds one clip of any size and its own pass removes at most a dozen:
        // the verifier copied sixty 1 MiB screenshots onto 20,000 short clips at the
        // budget and the store ended 59 MiB over, needing 566 more captures to fit.
        // `run_drain`, on a thread of its own, keeps passing until the backlog is gone.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        for i in 0..2_000u32 {
            insert(&s, &text_clip(&format!("t{i}"), "a short clip", &format!("2026-09-14T{:02}:{:02}:{:02}Z", i / 3600, (i / 60) % 60, i % 60))).unwrap();
        }
        let policy = EvictionPolicy { max_total_bytes: total_bytes(&s).unwrap(), ..EvictionPolicy::UNLIMITED };
        for i in 0..20u32 {
            insert_with_blob(&s, dir.path(), &format!("shot{i}"), 200_000, &format!("2026-09-15T10:00:{i:02}Z"));
            evict(&s, &policy).unwrap();
        }
        // The premise: the captures' own passes could not keep up.
        assert!(total_bytes(&s).unwrap() > policy.max_total_bytes, "the burst never put the store over");

        drain_to_settled(&s, policy);

        assert!(
            total_bytes(&s).unwrap() <= policy.max_total_bytes,
            "the drain left the store {} bytes over",
            total_bytes(&s).unwrap() - policy.max_total_bytes
        );
    }

    #[test]
    fn the_trim_notice_adds_up_says_when_the_history_fits_again_and_starts_over_once_dismissed() {
        // The banner shows what the ledger holds, and an event that says nothing new
        // is noise — so: each removal adds up; the pass that finds the history under
        // its budget again says so even though it removed nothing (a banner left
        // reading "more will go" was the verifier's finding); a pass that changes
        // nothing says nothing; and a dismissed notice starts from zero.
        let s = store();
        for i in 0..100u32 {
            insert(&s, &text_clip(&format!("t{i}"), "a short clip", &format!("2026-09-14T10:{:02}:{:02}Z", i / 60, i % 60))).unwrap();
        }
        let over = EvictionPolicy { max_total_bytes: 1, ..EvictionPolicy::UNLIMITED };
        let first = evict(&s, &over).unwrap().notice.expect("a byte trim says so");
        assert_eq!(first.removed, EVICT_MAX_PER_PASS);
        assert!(first.over);
        let second = evict(&s, &over).unwrap().notice.unwrap();
        assert_eq!(second.removed, 2 * EVICT_MAX_PER_PASS, "the notice adds the passes up");

        let roomy = EvictionPolicy { max_total_bytes: 1 << 40, ..EvictionPolicy::UNLIMITED };
        let fits = evict(&s, &roomy).unwrap().notice.expect("the history fitting again is news");
        assert!(!fits.over);
        assert_eq!(fits.removed, second.removed);
        assert_eq!(evict(&s, &roomy).unwrap().notice, None, "nothing changed, nothing said");
        assert_eq!(s.trims().current(), Some(fits), "kept for a window that opens later");

        s.trims().dismiss();
        assert_eq!(s.trims().current(), None);
        let fresh = evict(&s, &over).unwrap().notice.unwrap();
        assert_eq!(fresh.removed, EVICT_MAX_PER_PASS, "a dismissed notice starts over");
    }

    /// 0.5.0: the mark that keeps a clip on this Mac (`capture::secrecy::META_MARKED_CONCEALED`) is
    /// added beside what `meta` already holds — a name, a page — never in place of it, and the
    /// clip's cost moves by exactly the bytes the mark adds (`store::cost` charges metadata by its
    /// length). A clip that is gone is `None`, as every writer here answers.
    #[test]
    fn marking_a_clip_concealed_keeps_its_meta_and_moves_its_cost_by_the_mark() {
        let s = store();
        let mut new = text_clip("h-mark", "copied in private", "2026-11-04T10:00:00Z");
        new.meta = serde_json::json!({ "label": "kept name" });
        let clip = insert(&s, &new).unwrap();
        let (cost, meta_len) = (cost_of(&s, &clip.id), clip.meta.to_string().len() as u64);

        let marked = mark_concealed(&s, &clip.id).unwrap().expect("still here");

        assert_eq!(marked.meta["markedConcealed"], serde_json::json!(true));
        assert_eq!(marked.meta["label"], serde_json::json!("kept name"), "the rest of meta was lost");
        assert_eq!(cost_of(&s, &clip.id), cost + (marked.meta.to_string().len() as u64 - meta_len));
        assert_eq!(mark_concealed(&s, "no-such-clip").unwrap(), None);
    }

    /// Owner decision (2026-11-05), the bug hunt's F2-2 leftover: a command run given a clip kept
    /// what it printed in `commands.db` for 30 days after the clip was hidden. `set_secret` is the
    /// hook every hide goes through (the hub, sync's apply, a made clip inheriting a hide), so it
    /// is here that the shell hears of it — with no shell running, in the file beside the history.
    /// A run given another clip is the control, and showing the clip again brings nothing back.
    #[test]
    fn hiding_a_clip_takes_what_the_commands_it_was_given_printed_out_of_the_shell_history() {
        use crate::shell::store::{RunRecord, ShellStore, HIDDEN_OUTPUT};
        let dir = tempfile::tempdir().unwrap();
        let s = store_in(dir.path());
        let hidden = insert(&s, &text_clip("h-run", "ghp_the-token-piped-in", "2026-11-05T10:00:00Z")).unwrap();
        let other = insert(&s, &text_clip("h-other", "an ordinary line", "2026-11-05T10:00:01Z")).unwrap();
        // No shell has made commands.db yet: a hide makes none.
        set_secret(&s, &other.id, true).unwrap();
        assert!(!dir.path().join(crate::shell::store::FILE_NAME).exists(), "a hide made the shell's history");
        set_secret(&s, &other.id, false).unwrap();

        let shell = ShellStore::open(dir.path()).unwrap();
        let run = |id: &str, given: String, out: &str| RunRecord {
            id: id.into(),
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
        shell.record(&run("r1", format!("clip:{}", hidden.id), "ghp_the-token-piped-in\n"), shell.epoch()).unwrap();
        shell.record(&run("r2", format!("clip:{}", other.id), "an ordinary line\n"), shell.epoch()).unwrap();
        drop(shell);

        set_secret(&s, &hidden.id, true).unwrap();
        let shell = ShellStore::open(dir.path()).unwrap();
        assert_eq!(shell.run("r1").unwrap().unwrap().stdout, HIDDEN_OUTPUT, "the hidden clip's run kept its output");
        assert_eq!(shell.run("r2").unwrap().unwrap().stdout, "an ordinary line\n", "another clip's run lost its output");
        drop(shell);
        set_secret(&s, &hidden.id, false).unwrap();
        assert_eq!(ShellStore::open(dir.path()).unwrap().run("r1").unwrap().unwrap().stdout, HIDDEN_OUTPUT, "showing it brought it back");
    }
}
