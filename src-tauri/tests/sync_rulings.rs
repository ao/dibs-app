//! The orchestrator's rulings of 2026-10-28 on S1's open questions, one test each.
//!
//! Written against the merge's PUBLIC surface as it stood at S1's head (`f4bc630`) — `merge`,
//! `Insert`, `Tombstone`, `RecordId::new`, the resolved clip's fields — so the same file compiles
//! against that tree and against this one, and the red-first evidence is the same test failing
//! there and passing here, rather than two tests that happen to share a name.
//!
//! The fourth ruling (the Lamport counter is persisted durably before publishing) is a property of
//! the engine and of the simulation, not of the merge; it is asserted where it can break:
//! `tests/sync_convergence.rs`'s simulation fails the step at which a Mac re-issues a stamp after a
//! crash, and `src/sync/engine.rs`'s tests crash an engine between its durable commit and its
//! publish.

use std::collections::BTreeSet;

use dibs_lib::sync::merge::{merge, Insert, MergeState, Provenance, Record, RecordId, Tombstone};

const T_MARCH: &str = "2026-03-01T09:00:00.000Z";
const T_DELETED: &str = "2026-03-02T09:00:00.000Z";
const T_OCTOBER: &str = "2026-10-01T09:00:00.000Z";
const T_OCTOBER_LATER: &str = "2026-10-02T09:00:00.000Z";
const PLAIN: &str = "public.utf8-plain-text";
const HTML: &str = "public.html";

fn insert(id: &str, stamp: u64, incarnation: u64, count: u64, first: &str, last: &str, utis: &[&str]) -> Record {
    Record::Insert(Box::new(Insert {
        hash: "H".to_owned(),
        id: id.to_owned(),
        copy_count: count,
        incarnation,
        first_copied_at: first.to_owned(),
        last_copied_at: last.to_owned(),
        existence_lamport: stamp,
        utis: utis.iter().map(|u| (*u).to_owned()).collect(),
        preview: "a preview".to_owned(),
        provenance: Provenance::default(),
        pinned: false,
        pin_alias: None,
        meta_json: "{}".to_owned(),
    }))
}

fn tombstone(stamp: u64) -> Record {
    Record::Tombstone(Tombstone { hash: "H".to_owned(), deleted_at: T_DELETED.to_owned(), existence_lamport: stamp })
}

/// RULING 1: a live clip's `copy_count` is at least 1.
///
/// The path to 0 is ordinary: Mac C had not read B's delete at 7 when it re-copied at 9, so its
/// count is filed under incarnation 0; the clip survives (9 > 7) and resolves at incarnation 7,
/// where the vector holds nothing. The row would read "copied 0 times".
#[test]
fn a_live_clip_is_never_copied_zero_times() {
    let records = vec![
        (RecordId::new("aaa", 0, 0), insert("a", 3, 0, 4, T_MARCH, T_MARCH, &[PLAIN])),
        (RecordId::new("bbb", 0, 0), tombstone(7)),
        (RecordId::new("ccc", 0, 0), insert("a", 9, 0, 5, T_MARCH, T_OCTOBER, &[PLAIN])),
    ];
    let resolved = merge(&records);
    let clip = resolved.clips.get("H").expect("the re-copy above the tombstone is a live clip");
    assert_eq!(clip.incarnation, 7, "the fixture really does sit above the tombstone");
    assert!(clip.copy_count() >= 1, "a live clip was copied {} times", clip.copy_count());
    assert_eq!(clip.copy_count(), 1, "the floor, and not the stale incarnation's 5 or 4 + 5");

    // And the floor changes no count that was already honest.
    let honest = vec![
        (RecordId::new("aaa", 0, 0), insert("a", 3, 0, 4, T_MARCH, T_MARCH, &[PLAIN])),
        (RecordId::new("bbb", 0, 0), insert("b", 4, 0, 2, T_MARCH, T_MARCH, &[PLAIN])),
    ];
    assert_eq!(merge(&honest).clips["H"].copy_count(), 6);
}

/// RULING 2: a clip id reused after a tombstone is a new life — its `first_copied_at` and its UTIs
/// come only from inserts after the tombstone.
///
/// The id outlives the delete in the ordinary way: the delete window revives the same row and keeps
/// its id (`trash::revive`). Before the ruling the claim for that id was one min and one union over
/// every insert that ever named it, so the October copy came back "first copied in March", with the
/// March copy's HTML flavour.
#[test]
fn a_clip_id_reused_after_a_tombstone_starts_a_new_life() {
    let records = vec![
        (RecordId::new("aaa", 0, 0), insert("a", 3, 0, 1, T_MARCH, T_MARCH, &[PLAIN, HTML])),
        (RecordId::new("bbb", 0, 0), tombstone(5)),
        (RecordId::new("aaa", 1, 0), insert("a", 9, 5, 1, T_OCTOBER, T_OCTOBER_LATER, &[PLAIN])),
    ];
    for order in [records.clone(), records.iter().rev().cloned().collect::<Vec<_>>()] {
        let resolved = merge(&order);
        let clip = resolved.clips.get("H").expect("the re-copy is live");
        assert_eq!(clip.id, "a", "the same id");
        assert_eq!(clip.first_copied_at, T_OCTOBER, "first copied in its new life, not in March");
        assert_eq!(clip.last_copied_at, T_OCTOBER_LATER);
        assert_eq!(
            clip.utis,
            BTreeSet::from([PLAIN.to_owned()]),
            "the flavours of the copy that exists, not of the one the user deleted"
        );
    }

    // The control the ruling must not break: a DIFFERENT id after the tombstone was always a new
    // life, because the old claim as a whole sat below it.
    let fresh = vec![
        (RecordId::new("aaa", 0, 0), insert("a", 3, 0, 1, T_MARCH, T_MARCH, &[PLAIN, HTML])),
        (RecordId::new("bbb", 0, 0), tombstone(5)),
        (RecordId::new("aaa", 1, 0), insert("b", 9, 5, 1, T_OCTOBER, T_OCTOBER, &[PLAIN])),
    ];
    let clip = merge(&fresh).clips["H"].clone();
    assert_eq!((clip.id.as_str(), clip.first_copied_at.as_str()), ("b", T_OCTOBER));

    // And with no tombstone at all, an id's inserts still pool: the earliest copy is the first.
    let no_delete = vec![
        (RecordId::new("aaa", 0, 0), insert("a", 3, 0, 1, T_MARCH, T_MARCH, &[PLAIN, HTML])),
        (RecordId::new("aaa", 1, 0), insert("a", 9, 0, 2, T_OCTOBER, T_OCTOBER, &[PLAIN])),
    ];
    let clip = merge(&no_delete).clips["H"].clone();
    assert_eq!(clip.first_copied_at, T_MARCH);
    assert_eq!(clip.utis, BTreeSet::from([HTML.to_owned(), PLAIN.to_owned()]));
}

/// RULING 3: pruning claims at or below a tombstone is DEFERRED. The lattice keeps them — which is
/// what lets a later tombstone, or a partition, still decide correctly — and keeping them is only
/// safe because the lattice is encrypted at rest (`src/sync/persist.rs`'s tests read the stored
/// bytes for the preview, the label and the hash and find none).
///
/// Observable without reaching into the lattice: the suppressed claim's id is still reported as
/// superseded (it is there to retarget), and it still answers when a second tombstone arrives.
#[test]
fn claims_at_or_below_a_tombstone_are_kept_not_pruned() {
    let records = vec![
        (RecordId::new("aaa", 0, 0), insert("a", 3, 0, 1, T_MARCH, T_MARCH, &[PLAIN])),
        (RecordId::new("bbb", 0, 0), tombstone(5)),
        (RecordId::new("ccc", 0, 0), insert("b", 9, 5, 1, T_OCTOBER, T_OCTOBER, &[PLAIN])),
    ];
    let resolved = merge(&records);
    let clip = &resolved.clips["H"];
    assert_eq!(clip.id, "b");
    assert!(clip.superseded_ids.contains("a"), "the suppressed claim is still in the lattice");
    let carried = MergeState::from_resolved(&resolved);
    assert_eq!(carried.hashes["H"].claims.len(), 2, "both claims are carried, the suppressed one too");
}
