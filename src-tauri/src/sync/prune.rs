//! What this Mac keeps of a clip every Mac has deleted: its stamps, and none of its text.
//!
//! # WHY THIS EXISTS — the ruling of 2026-10-29 on "Erase everything"
//!
//! An erase tombstones every clip, and the other Macs obey; but the tombstones alone left this
//! Mac's own sync state holding what was erased. Measured at `a8427d9` (the integration's probe):
//! after "Erase everything" the clip's text was still in `sync_content`, and still in the
//! lattice's `sync_lattice` row as the claim's preview — sealed, but on this Mac's disk, after the
//! user asked for it to be gone. A delete leaves the same behind, and a delete is what an erase is.
//!
//! So a hash whose tombstone stands over every claim keeps its STAMPS and loses its TEXT:
//!
//! * every claim's preview stamped at or below the tombstone is emptied ([`prune_hash`]);
//! * its label stamped at or below the tombstone becomes `Cleared` at the same stamp;
//! * its cached content row and any blob still queued for it are dropped by the engine
//!   (`engine.rs`, in the commit that folds the tombstone).
//!
//! # WHY THAT KEEPS CONVERGENCE — the tombstone must win
//!
//! The view already ignores everything at or below a tombstone (`merge::resolve`: a claim survives
//! only above it, a register only above it, a life only above it), so nothing a clip SHOWS changes
//! — on this Mac or any other. What has to hold is that pruning cannot make two Macs disagree, or
//! bring an erased clip back, however its records arrive afterwards — re-read from the start after
//! a folder move, delivered late by iCloud, or read for the first time by a Mac that joins later.
//! That is one algebraic property, asserted over every state S1's generators make
//! (`tests/sync_convergence.rs`):
//!
//! ```text
//! prune(join(prune(a), b)) == prune(join(a, b))          for every a, b
//! ```
//!
//! It holds because each pruned value keeps the STAMP it had, and the tombstone only rises: a
//! register at or below a tombstone stays at or below every later one, so whichever side of a join
//! it comes from, the final prune empties it again; and a register above the tombstone is never
//! touched, so it wins or loses exactly as it would have. With it, a Mac that prunes after every
//! fold holds `prune(fold of everything it has read)` — the same element whatever order, batching
//! or restarts brought the records, and the same as any other Mac that has read them. The 3-5 Mac
//! simulation runs with pruning on and asserts exactly that, and that the views equal the unpruned
//! history's on every clip, tombstone, letter and item.
//!
//! What a pruned register still says is ITS STAMP, which the clock needs (`merge::highest_lattice_
//! stamp` reads every stamp, so a Mac never re-issues one it folded) and which the "suppressed below
//! a tombstone" notes report. The only value a reader can see change is a dead hash's carried label
//! in `ResolvedState::pending` — `Cleared` where it was the erased name — and every Mac shows the
//! same `Cleared`.
//!
//! # WHAT IT DOES NOT TOUCH
//!
//! The Nest. This Mac's published segments keep the records they were sealed with until the Nest is
//! retired ("Erase synced data") — segment compaction is deferred, see `sync/mod.rs` — so a Mac
//! that reads them later folds the text in and prunes it out again in the same commit. Items
//! (notes, settings, notices) — an erase keeps notes. A clip that is alive: nothing above a
//! tombstone is pruned.

use std::collections::BTreeSet;

use super::merge::{FieldValue, HashState, MergeState};
use super::persist::{PersistError, SyncDb};

/// Whether a hash's tombstone stands over every claim: nothing of it is shown anywhere.
pub fn is_dead(slot: &HashState) -> bool {
    slot.tombstone
        .as_ref()
        .is_some_and(|t| slot.claims.values().all(|c| c.existence_lamport() <= t.existence_lamport))
}

/// [`is_dead`] on THIS Mac: its tombstone, or the stamp this Mac erased it at on its own
/// (`horizon`, "erased here" — "Clear history on quit", or "Erase everything" with sync off),
/// stands over every claim.
pub fn is_dead_here(slot: &HashState, horizon: u64) -> bool {
    is_dead(slot) || (horizon > 0 && slot.claims.values().all(|c| c.existence_lamport() <= horizon))
}

/// Empty what `slot` holds at or below its tombstone. Returns whether anything changed.
pub fn prune_hash(slot: &mut HashState) -> bool {
    prune_hash_below(slot, 0)
}

/// [`prune_hash`] at or below the higher of the tombstone and `horizon` — the stamp this Mac
/// erased the hash at on its own, which only this Mac holds; 0 for none. A fixed horizon keeps the property
/// the tombstone has (`prune(join(prune(a), b)) == prune(join(a, b))`): it never falls, so what
/// it empties stays at or below it whichever side of a join it comes from — asserted over
/// arbitrary states with random horizons in `tests/sync_convergence.rs`.
pub fn prune_hash_below(slot: &mut HashState, horizon: u64) -> bool {
    // A tombstone at stamp 0 still stands over claims at 0; a horizon of 0 is none.
    let Some(tombstone) = slot.tombstone.as_ref().map(|t| t.existence_lamport).into_iter().chain((horizon > 0).then_some(horizon)).max()
    else {
        return false;
    };
    let mut changed = false;
    for claim in slot.claims.values_mut() {
        if claim.preview.stamp.counter <= tombstone && !claim.preview.value.is_empty() {
            claim.preview.value.clear();
            changed = true;
        }
    }
    if slot.label.stamp.counter <= tombstone && matches!(slot.label.value, FieldValue::Set(_)) {
        slot.label.value = FieldValue::Cleared;
        changed = true;
    }
    changed
}

/// [`prune_hash`] over every hash. Returns the hashes that changed.
pub fn prune(state: &mut MergeState) -> BTreeSet<String> {
    let mut changed = BTreeSet::new();
    for (hash, slot) in state.hashes.iter_mut() {
        if prune_hash(slot) {
            changed.insert(hash.clone());
        }
    }
    changed
}

/// `prune` of a copy — for a property or a reference that must not touch its input.
pub fn pruned(state: &MergeState) -> MergeState {
    let mut out = state.clone();
    prune(&mut out);
    out
}

/// What [`prune_hashes`] found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pruned {
    /// The hashes that are dead, whether or not anything was left to empty — the engine drops
    /// their cached content too.
    pub dead: BTreeSet<String>,
    /// Whether any text was emptied, so the old rows' pages are worth overwriting now.
    pub changed: bool,
}

/// [`prune_hash_below`] over `hashes` only — a round's commit, which touched these — each at the
/// horizon this Mac erased it at on its own (`horizon(hash)`, 0 for none).
pub fn prune_hashes<'a>(state: &mut MergeState, hashes: impl IntoIterator<Item = &'a String>, horizon: &dyn Fn(&str) -> u64) -> Pruned {
    let mut out = Pruned::default();
    for hash in hashes {
        if let Some(slot) = state.hashes.get_mut(hash) {
            let here = horizon(hash);
            out.changed |= prune_hash_below(slot, here);
            if is_dead_here(slot, here) {
                out.dead.insert(hash.clone());
            }
        }
    }
    out
}

/// `prune` at a horizon of `horizon(hash)` for each hash, of a copy — for a property.
pub fn pruned_below(state: &MergeState, horizon: &dyn Fn(&str) -> u64) -> MergeState {
    let mut out = state.clone();
    for (hash, slot) in out.hashes.iter_mut() {
        prune_hash_below(slot, horizon(hash));
    }
    out
}

/// The highest stamp anything about this hash carries: the horizon an erase on this Mac alone
/// takes for it, which covers every claim and every register this Mac has folded.
pub fn highest_stamp(slot: &HashState) -> u64 {
    let claims = slot.claims.values().map(|c| c.existence_lamport().max(c.preview.stamp.counter)).max().unwrap_or(0);
    [
        claims,
        slot.tombstone.as_ref().map_or(0, |t| t.existence_lamport),
        slot.pinned.stamp.counter,
        slot.pin_alias.stamp.counter,
        slot.label.stamp.counter,
        slot.secret.stamp.counter,
    ]
    .into_iter()
    .max()
    .unwrap_or(0)
}

/// Rewrite every record waiting in the outbox for a clip in `hashes` as a STUB: the stamps, ids,
/// counts and types it had, with no preview and no flavour — what the lattice of every Mac holds of
/// it once pruned, so the record keeps the Macs converging and carries none of the text. A Mac that
/// receives one for a clip it never had shows nothing (`apply::plan`). Returns whether any was
/// rewritten.
///
/// The NAME: a rename becomes a clear at its stamp, which is what this Mac's pruned register holds,
/// so every Mac's register agrees. A copy's name is the empty name when the hash is `tombstoned`:
/// every Mac prunes that to the same clear at or below the tombstone. A copy erased on this Mac
/// alone carries no name at all: no other Mac prunes it, and an empty name there would be a name —
/// one that pins the clip (`store_history`'s `set_pinned`). Its own register here holds the clear;
/// the other Macs hold whatever they had, which is what this Mac's erase must not touch.
///
/// A HIDE rewrites them too (security #2, `sync::intake`): a clip copied and stamped while
/// publishing was blocked — a full disk, a folder gone — and then hidden had its text published the
/// moment the folder came back. Rewritten when the hide is queued, its record leaves as a stub, and
/// the hide's own record makes the other Macs hide whatever they hold.
///
/// A republished segment's bytes already differ every time (each seal takes a fresh salt), so a
/// reader never takes a segment's bytes to be fixed before it has read them.
pub fn rewrite_outbox(db: &SyncDb<'_>, hashes: &BTreeSet<String>, tombstoned: &dyn Fn(&str) -> bool) -> Result<bool, PersistError> {
    use super::codec::{self, ClipContent};
    use super::merge::{Field, Literal, Record};
    use super::record;
    let mut any = false;
    for (seq, framed) in db.outbox_entries()? {
        let Some((&kind, payload)) = framed.split_first() else { continue };
        let wire = record::Record { kind, flags: 0, payload: payload.to_vec(), ordinal: 0, interpreted: true };
        let decoded = codec::decode(&wire);
        let stub = match decoded.record {
            Record::Insert(mut insert) if hashes.contains(&insert.hash) => {
                let meta: serde_json::Value = serde_json::from_str(&insert.meta_json).unwrap_or_default();
                let label = meta.get("label").and_then(serde_json::Value::as_str);
                let has_text = !insert.preview.is_empty()
                    || decoded.content.as_ref().is_some_and(|c| !c.flavors.is_empty())
                    || label.is_some_and(|l| !l.is_empty());
                if !has_text {
                    continue;
                }
                insert.preview.clear();
                // A hide stays a hide.
                let mut stub = serde_json::Map::new();
                if label.is_some() && tombstoned(&insert.hash) {
                    stub.insert("label".into(), "".into());
                }
                if meta.get("secret").and_then(serde_json::Value::as_bool) == Some(true) {
                    stub.insert("secret".into(), true.into());
                }
                insert.meta_json = serde_json::Value::Object(stub).to_string();
                codec::encode(&Record::Insert(insert), Some(&ClipContent::default()))
            }
            Record::FieldEdit(mut edit)
                if hashes.contains(&edit.hash)
                    && edit.field == Field::Label
                    && matches!(&edit.value, Some(Literal::Text(_))) =>
            {
                edit.value = None;
                codec::encode(&Record::FieldEdit(edit), None)
            }
            _ => continue,
        };
        let Ok(write) = stub else { continue };
        let mut framed = vec![write.kind];
        framed.extend_from_slice(&write.payload);
        db.replace_outbox(seq, &framed)?;
        any = true;
    }
    Ok(any)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::merge::{
        accumulate, join, resolve, FieldEdit, Field, Insert, Literal, Provenance, Record, RecordId, Tombstone,
    };

    fn insert(hash: &str, id: &str, stamp: u64, preview: &str, meta: &str) -> Record {
        Record::Insert(Box::new(Insert {
            hash: hash.into(),
            id: id.into(),
            copy_count: 1,
            incarnation: 0,
            first_copied_at: "2026-10-01T00:00:00.000Z".into(),
            last_copied_at: "2026-10-01T00:00:00.000Z".into(),
            existence_lamport: stamp,
            utis: ["public.utf8-plain-text".to_owned()].into_iter().collect(),
            preview: preview.into(),
            provenance: Provenance::default(),
            pinned: false,
            pin_alias: None,
            meta_json: meta.into(),
        }))
    }

    fn tomb(hash: &str, stamp: u64) -> Record {
        Record::Tombstone(Tombstone { hash: hash.into(), deleted_at: "2026-10-02T00:00:00.000Z".into(), existence_lamport: stamp })
    }

    fn at(device: &str, n: u32) -> RecordId {
        RecordId::new(device, 0, n)
    }

    #[test]
    fn an_erased_clip_keeps_its_stamps_and_loses_its_text() {
        let mut state = accumulate(&[
            (at("aaa", 0), insert("H", "a", 3, "PROBE-ERASED-TEXT", r#"{"label":"bank PIN"}"#)),
            (at("bbb", 0), tomb("H", 5)),
        ]);
        let before = resolve(&state);
        let changed = prune(&mut state);
        assert_eq!(changed.into_iter().collect::<Vec<_>>(), vec!["H".to_owned()]);
        let slot = &state.hashes["H"];
        assert!(slot.claims.values().all(|c| c.preview.value.is_empty()));
        assert_eq!(slot.label.value, FieldValue::Cleared);
        assert_eq!(slot.label.stamp.counter, 3, "the stamp is kept");
        let after = resolve(&state);
        assert_eq!(after.clips, before.clips);
        assert_eq!(after.tombstones, before.tombstones);
        assert_eq!(after.notes, before.notes, "the suppression notes name stamps, not values");
        assert!(!format!("{:?}", state.hashes["H"].label).contains("bank PIN"));
    }

    #[test]
    fn a_clip_copied_again_above_the_tombstone_keeps_what_the_new_copy_said() {
        let mut state = accumulate(&[
            (at("aaa", 0), insert("H", "a", 3, "old", "{}")),
            (at("bbb", 0), tomb("H", 5)),
            (at("aaa", 1), insert("H", "a", 7, "new", r#"{"label":"kept"}"#)),
        ]);
        let before = resolve(&state);
        prune(&mut state);
        assert!(!is_dead(&state.hashes["H"]));
        assert_eq!(state.hashes["H"].claims["a"].preview.value, "new");
        assert_eq!(resolve(&state), before, "a live clip is not touched");
    }

    #[test]
    fn a_re_read_of_the_erased_records_is_pruned_again_and_the_tombstone_still_wins() {
        let records = vec![
            (at("aaa", 0), insert("H", "a", 3, "secret text", r#"{"label":"name"}"#)),
            (at("aaa", 1), Record::FieldEdit(FieldEdit { hash: "H".into(), field: Field::Label, value: Some(Literal::Text("renamed".into())), counter: 4 })),
            (at("bbb", 0), tomb("H", 5)),
        ];
        let mut here = accumulate(&records);
        prune(&mut here);
        // The folder moved, the resume points were forgotten, every record is read again.
        let mut again = join(&here, &accumulate(&records));
        prune(&mut again);
        assert_eq!(again, here);
        assert!(resolve(&again).clips.is_empty());
        // And a Mac that joins later and reads everything holds the same.
        let mut later = accumulate(&records);
        prune(&mut later);
        assert_eq!(later, here);
    }
}
