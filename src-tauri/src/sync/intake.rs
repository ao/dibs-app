//! The queue's front door: what a local change becomes before any round sees it.
//!
//! A hook reports what the user did ([`LocalChange`]); [`queue`] decides, against the lattice as
//! this Mac last committed it and the changes still queued, whether it is queued, unchanged, or
//! kept on this Mac — and queues it durably. The round stamps what is queued (`engine.rs`, step 4)
//! and asks [`local::admit`] once more against the lattice as it is then.
//!
//! # A HIDE OR A DELETE TAKES BACK WHAT IS STILL QUEUED — AND A HIDE, WHAT WAITS TO LEAVE
//!
//! A clip copied and hidden — or deleted — before the round that would have published it must
//! publish nothing: not its text, not a name it was given in between. So hiding or deleting a clip
//! first drops every queued change that would introduce it or edit it. It is then queued itself if
//! the Nest may have heard of the clip — the lattice holds it, as committed, or the queue held
//! something for it — and kept here otherwise, so a hide of a clip that never synced names it to
//! nobody. Whether there is anything to tell is decided again when it is stamped. A note's removal,
//! a board's and a snippet's do the same for their item: a note made and deleted before a round is
//! never published, and a save queued before the delete never lands after it.
//!
//! A hide goes further (security #2): a capture already STAMPED, waiting in the outbox because
//! publishing was blocked — a full disk, a folder gone, a cloned disk — is rewritten to a stub that
//! carries no text, and its large flavours waiting to be published leave the queue of blobs. Before,
//! the hide followed the capture out, and the capture took the text with it the moment the folder
//! came back. (A delete needs none of this here: the round that stamps its tombstone prunes what the
//! tombstone covers, the outbox included, `engine::merge_stamp_commit`.)
//!
//! "The queue held something" closes a race rather than a case: a round already stamping the
//! capture when the hide arrives has read the queue, and only a hide queued anyway reaches the
//! other Macs after it. That round's commit then finds the capture gone from the queue, and writes
//! what it stamped for it as the stub the hide would have made of it (`Engine::round`, TAKEN BACK
//! MEANWHILE): its text never leaves either. And "as committed" reads the database, not a copy of
//! the lattice taken at the end of the last round: between a round's commit and the end of that
//! round the capture is out of the queue and in the lattice, and a copy would know neither.
//! Measured by `a_clip_hidden_before_its_first_round_never_leaves_the_mac` and
//! `a_clip_hidden_while_the_round_stamps_its_copy_never_leaves_the_mac`.
//!
//! # WHAT IS JUDGED AGAINST
//!
//! The lattice a change is judged against is a [`Held`]: the engine's own, in memory, for a change
//! the engine queues; the database's rows, as the last round committed them, for one a hook queues
//! (`persist::SyncDb`) — so the service's door holds no copy of the lattice, and never one a round
//! behind. The changes still queued are read once and kept ([`QueueCache`]) as an index, so a change
//! queued beside a seed of a long history costs what it costs beside an empty queue (re-check c).
//!
//! # WHY THIS IS NOT THE ENGINE'S
//!
//! The service queues from the app's hooks on a connection of its own, while a round — which reads
//! and writes a synced folder and can take seconds on iCloud Drive — holds the engine. A copy made
//! during a round waits for nothing. The engine queues through here too ([`Engine::record`]), so
//! there is one front door.
//!
//! [`Engine::record`]: super::engine::Engine::record

use std::collections::BTreeSet;

use super::codec::FlavorBody;
use super::local::{self, Held, LocalChange, LocalClip, Policy, QueueIndex, QueuedValue, Refusal};
use super::merge::ItemKey;
use super::persist::{PersistError, SyncDb};
use super::SyncError;

/// What became of a local change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    Queued,
    /// It stays on this Mac, and why.
    KeptHere(Refusal),
    /// Nothing changed that the Nest does not already hold.
    Unchanged,
}

/// What [`queue`] needs to know about one queued change, without holding its content: a seed of a
/// large history queues tens of thousands of clips, and this is all of each that is kept in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    seq: i64,
    /// The clip it introduces to the Nest, if any: a capture, a seed, an un-hide that publishes.
    introduces: Option<String>,
    /// The clip it edits, if any — a pin, a name, a letter, an un-hide, a hidden clip's seed.
    edits: Option<String>,
    values: Vec<QueuedValue>,
}

impl Summary {
    fn of(seq: i64, change: &LocalChange) -> Self {
        let introduces = match change {
            LocalChange::Seeded { clip, .. } if clip.secret => None,
            LocalChange::Captured { clip } | LocalChange::Seeded { clip, .. } => Some(clip.hash.clone()),
            LocalChange::Hidden { hash, secret: false, clip: Some(_) } => Some(hash.clone()),
            _ => None,
        };
        let edits = match change {
            LocalChange::Pinned { hash, .. }
            | LocalChange::Renamed { hash, .. }
            | LocalChange::Aliased { hash, .. }
            | LocalChange::Hidden { hash, secret: false, .. } => Some(hash.clone()),
            LocalChange::Seeded { clip, .. } if clip.secret => Some(clip.hash.clone()),
            _ => None,
        };
        Self { seq, introduces, edits, values: QueuedValue::of(change) }
    }

    /// Introduces or edits `hash`: what a hide or a delete of it takes back.
    fn concerns(&self, hash: &str) -> bool {
        self.introduces.as_deref() == Some(hash) || self.edits.as_deref() == Some(hash)
    }

    /// Sets a field of the item `(collection, id)`: what a hide or a removal of it takes back.
    fn edits_item(&self, collection: &str, id: &str) -> bool {
        self.values
            .iter()
            .any(|v| matches!(v, QueuedValue::Field { collection: c, id: i, value: Some(_), .. } if c == collection && i == id))
    }
}

/// The queue as [`queue`] reads it, loaded on first need and kept in step with what it queues:
/// the summaries in order, and the index `local::narrow` reads, built from them when first needed.
#[derive(Debug, Default)]
pub struct QueueCache {
    loaded: Option<Vec<Summary>>,
    index: Option<QueueIndex>,
}

impl QueueCache {
    fn get(&mut self, db: &SyncDb<'_>) -> Result<&mut Vec<Summary>, SyncError> {
        if self.loaded.is_none() {
            let queued = db.intents().map_err(sql)?;
            let summaries = queued
                .intents
                .iter()
                .filter_map(|(seq, plain)| serde_json::from_slice::<LocalChange>(plain).ok().map(|c| Summary::of(*seq, &c)))
                .collect();
            self.loaded = Some(summaries);
            self.index = None;
        }
        Ok(self.loaded.get_or_insert_with(Vec::new))
    }

    fn index(&mut self, db: &SyncDb<'_>) -> Result<&QueueIndex, SyncError> {
        if self.index.is_none() {
            let index = QueueIndex::of(self.get(db)?.iter().flat_map(|s| s.values.iter()));
            self.index = Some(index);
        }
        Ok(self.index.get_or_insert_with(QueueIndex::default))
    }

    /// Drop the queued changes `doomed` names, here and in the database.
    fn take_back(&mut self, db: &SyncDb<'_>, doomed: &[i64]) -> Result<(), SyncError> {
        if doomed.is_empty() {
            return Ok(());
        }
        db.drop_intents(doomed).map_err(sql)?;
        if let Some(loaded) = self.loaded.as_mut() {
            loaded.retain(|s| !doomed.contains(&s.seq));
        }
        self.index = None;
        Ok(())
    }

    /// Forget what was loaded: something other than this cache changed the queue.
    pub fn invalidate(&mut self) {
        self.loaded = None;
        self.index = None;
    }

    /// After a round: it stamped — and dropped — the oldest part of the queue, so what is loaded
    /// keeps what is still there, and is read again only if that does not add up.
    pub fn after_round(&mut self, db: &SyncDb<'_>) {
        let Some(loaded) = self.loaded.as_mut() else { return };
        match db.intent_span() {
            Ok((first, count)) => {
                let before = loaded.len();
                loaded.retain(|s| first.is_some_and(|f| s.seq >= f));
                if loaded.len() != count {
                    self.invalidate();
                } else if loaded.len() != before {
                    self.index = None;
                }
            }
            Err(_) => self.invalidate(),
        }
    }
}

fn sql(e: PersistError) -> SyncError {
    match e {
        PersistError::Crypto(c) => SyncError::Crypto(c),
        PersistError::Sql(why) => SyncError::SecretStore(format!("the sync state: {why}")),
    }
}

fn push(db: &SyncDb<'_>, cache: &mut QueueCache, change: &LocalChange) -> Result<(), SyncError> {
    let plain = serde_json::to_vec(change).map_err(|e| SyncError::SecretStore(e.to_string()))?;
    let seq = db.push_intent(&plain).map_err(sql)?;
    if let Some(loaded) = cache.loaded.as_mut() {
        let summary = Summary::of(seq, change);
        if let Some(index) = cache.index.as_mut() {
            for value in &summary.values {
                index.push(value);
            }
        }
        loaded.push(summary);
    }
    Ok(())
}

/// A hidden clip as a seed queues it: its hash and that it is hidden, and nothing of its content
/// — what the round needs to tell the Nest its hide, if the Nest shows it then (re-check g,
/// `local::to_records`).
pub fn seed_of_hidden(clip: &LocalClip) -> LocalClip {
    LocalClip {
        hash: clip.hash.clone(),
        id: clip.id.clone(),
        utis: Vec::new(),
        preview: String::new(),
        source_bundle_id: String::new(),
        source_name: String::new(),
        first_copied_at: clip.first_copied_at.clone(),
        last_copied_at: clip.last_copied_at.clone(),
        pinned: false,
        pin_alias: None,
        label: None,
        secret: true,
        flavors: Vec::new(),
        facts: Default::default(),
    }
}

/// A hide takes back what waits to leave for `hash` (the module comment): its records in the
/// outbox become stubs with no text, and its large flavours leave the queue of blobs. Inside the
/// caller's transaction.
fn withdraw(db: &SyncDb<'_>, hash: &str) -> Result<(), PersistError> {
    let hashes: BTreeSet<String> = [hash.to_owned()].into_iter().collect();
    super::prune::rewrite_outbox(db, &hashes, &|_| false)?;
    let Some(stored) = db.state("pending_blobs")? else { return Ok(()) };
    let Ok(mut queued) = serde_json::from_str::<Vec<serde_json::Value>>(&stored) else { return Ok(()) };
    let names: BTreeSet<String> = db
        .content(hash)?
        .map(|content| {
            content
                .flavors
                .into_iter()
                .filter_map(|f| match f.body {
                    FlavorBody::Blob { name } => Some(name),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    let before = queued.len();
    queued.retain(|b| {
        let of_it = b.get("hash").and_then(serde_json::Value::as_str) == Some(hash);
        let named = b.get("name").and_then(serde_json::Value::as_str).is_some_and(|n| names.contains(n));
        !(of_it || named)
    });
    if queued.len() != before {
        db.set_state("pending_blobs", &serde_json::to_string(&queued).unwrap_or_default())?;
    }
    Ok(())
}

/// Queue one local change, or say why not. `held` is the lattice as this Mac last committed it.
pub fn queue(db: &SyncDb<'_>, policy: &Policy, held: &dyn Held, change: &LocalChange, cache: &mut QueueCache) -> Result<Admission, SyncError> {
    let committed = |hash: &str| -> Result<bool, SyncError> { Ok(db.knows_hash(hash).map_err(sql)? || held.hash(hash).is_some()) };

    // A hide or a delete: take back what is queued for the clip, then queue it if the Nest may
    // have heard of it (the module comment says why) — and a hide, what waits to leave. An undone
    // import takes back its seed the same way (F5-2).
    if let LocalChange::Hidden { hash, secret: true, .. } | LocalChange::Deleted { hash, .. } | LocalChange::ImportUndone { hash, .. } =
        change
    {
        let doomed: Vec<i64> = cache.get(db)?.iter().filter(|s| s.concerns(hash)).map(|s| s.seq).collect();
        cache.take_back(db, &doomed)?;
        if doomed.is_empty() && !committed(hash)? {
            return Ok(Admission::KeptHere(Refusal::NothingToTell));
        }
        if matches!(change, LocalChange::Hidden { .. }) {
            db.durably(|db| withdraw(db, hash)).map_err(sql)?;
        }
        push(db, cache, change)?;
        return Ok(Admission::Queued);
    }

    // "Erase everything" takes back every clip still queued — every capture, seed, revival and
    // edit not yet stamped — so a clip copied and erased before a round publishes nothing at all.
    // Its tombstones are built at the round from the lattice, which a clip that never left this
    // Mac is not in, so it is named to nobody. Notes and settings stay queued: an erase keeps notes.
    if let LocalChange::ErasedEverything { .. } | LocalChange::ErasedCarried { .. } = change {
        let doomed: Vec<i64> =
            cache.get(db)?.iter().filter(|s| s.introduces.is_some() || s.edits.is_some()).map(|s| s.seq).collect();
        cache.take_back(db, &doomed)?;
        push(db, cache, change)?;
        return Ok(Admission::Queued);
    }

    // A hidden clip's seed: queued as its hash alone, whatever the Nest holds now, and told — as a
    // hide — at the round, if the Nest shows it then (re-check g).
    if let LocalChange::Seeded { clip, copies, imported } = change {
        if clip.secret {
            push(db, cache, &LocalChange::Seeded { clip: seed_of_hidden(clip), copies: *copies, imported: *imported })?;
            return Ok(Admission::KeptHere(Refusal::Hidden));
        }
    }

    // A board or a snippet gone, or a snippet hidden: take back what is still queued for it — a
    // snippet made and hidden before a round publishes nothing, not even its name, and a board
    // made and deleted before one names nothing to anyone. What the Nest already holds is told
    // below, by `narrow` (design §5.4).
    let taken_back = match change {
        LocalChange::BoardChanged { id, now: None, .. } => Some((local::BOARDS, id.as_str())),
        LocalChange::SnippetChanged { id, now: None, .. } => Some((local::SNIPPETS, id.as_str())),
        LocalChange::SnippetChanged { id, now: Some(now), .. } if now.secret => Some((local::SNIPPETS, id.as_str())),
        _ => None,
    };
    if let Some((collection, id)) = taken_back {
        let doomed: Vec<i64> = cache.get(db)?.iter().filter(|s| s.edits_item(collection, id)).map(|s| s.seq).collect();
        cache.take_back(db, &doomed)?;
    }

    // A note deleted: what is still queued of it goes first — a note made and deleted before a
    // round stamped it, sync on or off in between, is never published, and a save queued before its
    // delete never lands after it (rc-s1). Then the removal is queued if the Nest may have heard of
    // the note: the lattice holds it, or the queue held something for it, which a round may be
    // stamping now. A note the Nest never heard of is named to nobody.
    if let LocalChange::NoteRemoved { id } = change {
        let doomed: Vec<i64> = cache.get(db)?.iter().filter(|s| s.edits_item(local::NOTES, id)).map(|s| s.seq).collect();
        cache.take_back(db, &doomed)?;
        if doomed.is_empty() && held.get(&ItemKey::new(local::NOTES, id)).is_none() {
            return Ok(Admission::Unchanged);
        }
        push(db, cache, change)?;
        return Ok(Admission::Queued);
    }

    // An edit of a clip the lattice has never heard of is admitted only if a queued capture
    // introduces it — read from the queue only then.
    let edited = match change {
        LocalChange::Pinned { hash, .. }
        | LocalChange::Renamed { hash, .. }
        | LocalChange::Aliased { hash, .. }
        | LocalChange::Hidden { hash, .. } => Some(hash.as_str()),
        _ => None,
    };
    let edited_is_known = match edited {
        Some(hash) => committed(hash)? || cache.get(db)?.iter().any(|s| s.introduces.as_deref() == Some(hash)),
        None => false,
    };
    let known = |hash: &str| held.hash(hash).is_some() || (edited_is_known && edited == Some(hash));
    if let Err(refusal) = local::admit(change, policy, &known) {
        return Ok(Admission::KeptHere(refusal));
    }

    // What changed is decided NOW, against what the Nest will hold. See `local::narrow`.
    let change = match change {
        LocalChange::NoteSaved { .. }
        | LocalChange::SettingChanged { .. }
        | LocalChange::BoardChanged { .. }
        | LocalChange::SnippetChanged { .. } => match local::narrow(change.clone(), held, cache.index(db)?) {
            Some(change) => change,
            None => return Ok(Admission::Unchanged),
        },
        other => other.clone(),
    };
    push(db, cache, &change)?;
    Ok(Admission::Queued)
}

/// The notes, boards and snippets, as `(collection, id)`, a queued change sets a field of: what
/// the reconcile asks the store about, for one deleted while sync could not hear
/// (`service::SyncService::reconcile_page`).
pub fn queued_items(db: &SyncDb<'_>, cache: &mut QueueCache) -> Result<BTreeSet<(String, String)>, SyncError> {
    Ok(cache
        .get(db)?
        .iter()
        .flat_map(|s| s.values.iter())
        .filter_map(|v| match v {
            QueuedValue::Field { collection, id, value: Some(_), .. }
                if collection == local::BOARDS || collection == local::SNIPPETS || collection == local::NOTES =>
            {
                Some((collection.clone(), id.clone()))
            }
            _ => None,
        })
        .collect())
}

/// Drop every queued change that introduces or edits a clip — a capture, a seed, a pin, a name, a
/// letter, an un-hide — keeping notes and settings: what an erase on this Mac takes back from the
/// queue, whose rows hold a clip's text sealed. Returns how many went.
pub fn drop_clip_intents(db: &SyncDb<'_>) -> Result<usize, PersistError> {
    let queued = db.intents()?;
    let doomed: Vec<i64> = queued
        .intents
        .iter()
        .filter_map(|(seq, plain)| serde_json::from_slice::<LocalChange>(plain).ok().map(|c| (*seq, Summary::of(*seq, &c))))
        .filter(|(_, s)| s.introduces.is_some() || s.edits.is_some())
        .map(|(seq, _)| seq)
        .collect();
    db.drop_intents(&doomed)?;
    Ok(doomed.len())
}

/// Queue many changes in one durable transaction, all of them or none; and `done`, if given, is
/// written to `sync_state` in the same transaction, so "this history was seeded" is true exactly
/// when it was. `cache` is the caller's, kept in step — so a seed queued a page at a time
/// (`service::SyncService`) reads the queue once, not once a page.
pub fn queue_batch(
    db: &SyncDb<'_>,
    policy: &Policy,
    held: &dyn Held,
    changes: &[LocalChange],
    cache: &mut QueueCache,
    done: Option<(&str, &str)>,
) -> Result<Vec<Admission>, SyncError> {
    let outcome = db.durably(|db| {
        let admissions = changes
            .iter()
            .map(|c| queue(db, policy, held, c, cache).map_err(|e| PersistError::Sql(e.to_string())))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some((key, value)) = done {
            db.set_state(key, value)?;
        }
        Ok(admissions)
    });
    if outcome.is_err() {
        // Rolled back: what the cache added for it was never queued.
        cache.invalidate();
    }
    outcome.map_err(sql)
}

/// [`queue_batch`] with a cache of its own: the engine's seed, all in one transaction.
pub fn queue_many(
    db: &SyncDb<'_>,
    policy: &Policy,
    held: &dyn Held,
    changes: &[LocalChange],
    done: Option<(&str, &str)>,
) -> Result<Vec<Admission>, SyncError> {
    queue_batch(db, policy, held, changes, &mut QueueCache::default(), done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::crypto::NestKey;
    use crate::sync::merge::MergeState;
    use crate::sync::local::{BoardNow, LocalClip, LocalFlavor, MemberNow, VISITED};

    fn clip(n: usize) -> LocalClip {
        let text = format!("clip number {n}");
        LocalClip {
            hash: format!("sha-{n:05}"),
            id: format!("id-{n:05}"),
            utis: vec!["public.utf8-plain-text".into()],
            preview: text.clone(),
            source_bundle_id: String::new(),
            source_name: String::new(),
            first_copied_at: "2026-10-28T09:00:00.000Z".into(),
            last_copied_at: "2026-10-28T09:00:00.000Z".into(),
            pinned: false,
            pin_alias: None,
            label: None,
            secret: false,
            flavors: vec![LocalFlavor { uti: "public.utf8-plain-text".into(), size: text.len() as u64, inline_hex: Some(hex::encode(&text)), path: None }],
            facts: Default::default(),
        }
    }

    /// What queueing twenty notes and a board of fifty clips costs, in queued values looked at,
    /// beside `queued` clips already in the queue (a seed under way).
    fn visits_beside(queued: usize) -> usize {
        let conn = rusqlite::Connection::open_in_memory().expect("memory");
        SyncDb::create_tables(&conn).expect("tables");
        let key = NestKey::generate().expect("random");
        let db = SyncDb::new(&conn, key.at_rest());
        let lattice = MergeState::default();
        let policy = Policy::default();
        let mut cache = QueueCache::default();
        for n in 0..queued {
            queue(&db, &policy, &lattice, &LocalChange::Captured { clip: clip(n) }, &mut cache).expect("queues");
        }
        VISITED.with(|v| v.set(0));
        for n in 0..20 {
            let note = LocalChange::NoteSaved { id: format!("note-{n}"), title: Some("title".into()), body: Some("body".into()), pinned: Some(false) };
            queue(&db, &policy, &lattice, &note, &mut cache).expect("queues");
        }
        let members = (0..50).map(|n| MemberNow { hash: format!("sha-{n:05}"), position: format!("{n:03}"), secret: false }).collect();
        let board = LocalChange::BoardChanged { id: "board-1".into(), now: Some(BoardNow { name: "Acme".into(), position: "M".into(), members }), seed: true };
        queue(&db, &policy, &lattice, &board, &mut cache).expect("queues");
        VISITED.with(|v| v.get())
    }

    /// Recheck (c), upgrade #6: a note or a board queued while a large seed is still in the queue is
    /// judged against the queue in time that does not grow with it — the queue's values were copied
    /// for every change, and scanned again for every member of a board: minutes at the caps.
    #[test]
    fn a_change_queued_beside_a_large_seed_does_not_scan_the_whole_queue() {
        let (small, large) = (visits_beside(200), visits_beside(800));
        assert!(large <= small + small / 4 + 64, "queueing the same changes looked at {small} queued values beside 200 clips and {large} beside 800");
    }
}
