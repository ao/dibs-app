//! Convergence of the sync merge engine, as properties over random histories.
//!
//! # WHAT THIS FILE PROVES, AND HOW IT KEEPS ITSELF HONEST
//!
//! `DIBS-M66` says two Macs reach the same history "whatever order the records arrived in, however
//! they were batched". The unit tests in `src/sync/merge.rs` assert that over hand-written
//! fixtures, and that is exactly where it went wrong once: the shipped partition test passed
//! because none of its five fixtures had two existence claims on one hash, which was the defect's
//! precondition. A green test whose fixtures cannot reach the precondition proves nothing.
//!
//! So everything here is generated, and every generator is checked for REACH: each property counts
//! how often its inputs hit the shapes that have broken this engine before — two claims on one hash
//! with a tombstone between their stamps, a contested ⌥-letter, an edit that arrives before its
//! insert, a restart with records still to come — and asserts a floor on those counts. The counts
//! are bounded integers over a fixed seed, never a clock.
//!
//! RED FIRST, and precisely which: against the engine before the `from_resolved` fix, the round
//! trip, the partition, the census and the simulation fail. The join laws over folded records and
//! the homomorphism passed there — the join had been fixed earlier (`e0990a0`) — and are shown able
//! to fail by planting that commit's `ExistenceClaim::join` defect back. Its `FieldValue`-order
//! defect is caught only by the join laws over ARBITRARY states, and the colliding-identity
//! property and the simulation's restores fail against the engine before `accumulate` stopped
//! keeping one record per identity. The commits say how to repeat each.
//!
//! WHAT THE RESUME POINT IS HERE: `MergeState::from_resolved`, which now hands back the lattice a
//! resolved state carries, so "through the row" below no longer goes through any row and the
//! partition property follows from the homomorphism and the round trip. Those tests are kept as the
//! regression guard for what the resume point becomes once it is stored: a persistence layer must
//! put its `load(save(state))` where `from_resolved` is and keep them green.
//!
//! # SEEDS AND CASE COUNTS
//!
//! Fixed seeds, so a run is reproducible and a count is a number rather than a distribution.
//! `PROPTEST_RNG_SEED` and `PROPTEST_CASES` override them for a deeper or a different search, and
//! the `#[ignore]`d `…_deep` variants run the same properties at a hundred times the cases.
//!
//! # WHAT IT DOES NOT COVER
//!
//! Notes. There is no note record and no note rule in the sync engine (`merge.rs`: "it implements
//! no note rule. Notes have no convergent rule in the sync specs"), so a note edit can only travel
//! as a record kind this build does not interpret, or as an unknown key in `meta_json`. The
//! simulation sends both and checks that they are carried and change nothing else; it cannot
//! check that a note converges, because nothing would apply one.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use dibs_lib::sync::crypto::{AtRestKey, NestKey};
use dibs_lib::sync::merge::{
    accumulate, advance, differences, first_difference, highest_stamp_seen, join, join_into, merge,
    merge_into, resolve, AliasClaim, Carried, ContentHash, CopyVector, ExistenceClaim, Field,
    FieldEdit, FieldStamp, FieldValue, HashState, Insert, ItemEdit, ItemKey, ItemRemoval, ItemState,
    Life, Literal, MergeState, Provenance, Record, RecordId, ResolvedState, Stamped, Tombstone,
};
use dibs_lib::sync::apply::{boards_and_snippets, NameRules, PlainNames};
use dibs_lib::sync::persist;
use dibs_lib::sync::prune::{self, pruned};
use proptest::prelude::*;
use proptest::sample::Index;
use proptest::test_runner::{RngSeed, TestCaseError, TestRunner};

type Log = Vec<(RecordId, Record)>;

// =============================================================================================
// Configuration.
// =============================================================================================

/// A fixed seed per property, so the reach counts below are reproducible numbers.
fn config(cases: u32, seed: u64) -> ProptestConfig {
    let base = ProptestConfig::default();
    let seeded = std::env::var_os("PROPTEST_RNG_SEED").is_some();
    let counted = std::env::var_os("PROPTEST_CASES").is_some();
    ProptestConfig {
        cases: if counted { base.cases } else { cases },
        rng_seed: if seeded { base.rng_seed } else { RngSeed::Fixed(seed) },
        // Nothing is written into the tree; a failure prints its shrunk input instead.
        failure_persistence: None,
        max_shrink_iters: 2048,
        ..base
    }
}

/// Run `property` over `strategy` and panic with the shrunk input on failure.
fn check<S: Strategy>(
    name: &str,
    config: ProptestConfig,
    strategy: S,
    property: impl Fn(S::Value) -> Result<(), TestCaseError>,
) where
    S::Value: std::fmt::Debug,
{
    let mut runner = TestRunner::new(config);
    if let Err(error) = runner.run(&strategy, property) {
        panic!("{name}: {error}");
    }
}

// =============================================================================================
// Random record sets: small alphabets, so collisions — the interesting case — are common.
// =============================================================================================

const DEVICES: [&str; 4] = ["aaa", "bbb", "ccc", "ddd"];
const HASHES: [&str; 2] = ["H1", "H2"];
const IDS: [&str; 3] = ["a", "b", "c"];
const TIMES: [&str; 4] = [
    "2025-12-01T00:00:00.000Z",
    "2026-01-02T00:00:00.000Z",
    "2026-02-02T00:00:00.000Z",
    "2026-03-03T00:00:00.000Z",
];
const UTIS: [&str; 3] = ["public.utf8-plain-text", "public.html", "public.rtf"];
const PREVIEWS: [&str; 3] = ["", "alpha preview", "bravo preview"];
const SOURCES: [(&str, &str); 3] =
    [("", ""), ("com.apple.Safari", "Safari"), ("com.apple.Terminal", "Terminal")];
/// Every spelling `ingest` treats differently: none, a label, a label with a hide, the non-opinion
/// `secret: false`, an unknown `note` key, unparseable, and valid JSON that is not an object.
const METAS: [&str; 7] = [
    "{}",
    r#"{"label":"L1"}"#,
    r#"{"label":"L2","secret":true}"#,
    r#"{"secret":false}"#,
    r#"{"secret":true,"note":"a note this build does not read"}"#,
    "{",
    "[]",
];
const LETTERS: [&str; 2] = ["t", "u"];
/// A future record kind (7) and an arbitrary one (99): both must be carried, never dropped.
const UNKNOWN_KINDS: [u8; 2] = [7, 99];
/// Collections and ids and fields for items: two notes and a setting.
const ITEMS: [(&str, &str); 3] = [("notes", "n1"), ("notes", "n2"), ("settings", "appearance.theme")];
const ITEM_FIELDS: [&str; 2] = ["title", "body"];
const ITEM_VALUES: [&str; 3] = ["groceries", "milk, eggs", "\"dark\""];
/// Boards and snippets (phase 2): two boards and a snippet, their fields — a member field per
/// hash — and values that collide when folded, so the suffix rule has work.
const BS_ITEMS: [(&str, &str); 3] = [("boards", "b1"), ("boards", "b2"), ("snippets", "s1")];
const BS_FIELDS: [&str; 6] = ["name", "position", "clip:H1", "clip:H2", "body", "secret"];
const BS_VALUES: [&str; 5] = ["Acme", "acme", "M", "true", "false"];

/// The at-rest key every `load(save(..))` in this file seals with: one per process, because what is
/// being tested is the round trip, not the key.
fn at_rest() -> AtRestKey {
    static KEY: std::sync::OnceLock<AtRestKey> = std::sync::OnceLock::new();
    KEY.get_or_init(|| NestKey::generate().expect("random").at_rest()).clone()
}

/// `load(save(state))` through a real SQLite database and real at-rest encryption: the resume
/// point, as the engine stores it.
fn stored(state: &MergeState) -> MergeState {
    persist::round_trip(state, &at_rest()).expect("the lattice round-trips through storage")
}

fn arb_payload() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(any::<u8>(), 0..=6)
}

fn utis_from(mask: u8) -> BTreeSet<String> {
    UTIS.iter()
        .enumerate()
        .filter(|(i, _)| mask & (1 << i) != 0)
        .map(|(_, u)| (*u).to_owned())
        .collect()
}

/// A field-edit value, chosen so that every arm of `ingest`'s field match is reached: a clear,
/// both booleans, and text — which is a malformed value for `pinned` and `secret`.
fn literal(choice: usize) -> Option<Literal> {
    match choice {
        0 => None,
        1 => Some(Literal::Bool(false)),
        2 => Some(Literal::Bool(true)),
        3 => Some(Literal::Text("t".to_owned())),
        _ => Some(Literal::Text("u".to_owned())),
    }
}

fn field(choice: usize) -> Field {
    [Field::Pinned, Field::PinAlias, Field::Label, Field::Secret][choice % 4]
}

fn arb_insert() -> impl Strategy<Value = Record> {
    (
        (0..HASHES.len(), 0..IDS.len(), 0u64..=5, 0u64..=8, 0..TIMES.len(), 0..TIMES.len()),
        (0u64..=8, 1u8..8, 0..PREVIEWS.len(), 0..SOURCES.len()),
        (any::<bool>(), prop::option::of(0..LETTERS.len()), 0..METAS.len()),
    )
        .prop_map(
            |((h, id, count, inc, t1, t2), (stamp, mask, pv, src), (pinned, alias, meta))| {
                let (first, last) = (TIMES[t1.min(t2)], TIMES[t1.max(t2)]);
                Record::Insert(Box::new(Insert {
                    hash: HASHES[h].to_owned(),
                    id: IDS[id].to_owned(),
                    copy_count: count,
                    incarnation: inc,
                    first_copied_at: first.to_owned(),
                    last_copied_at: last.to_owned(),
                    existence_lamport: stamp,
                    utis: utis_from(mask),
                    preview: PREVIEWS[pv].to_owned(),
                    provenance: Provenance {
                        source_bundle_id: SOURCES[src].0.to_owned(),
                        source_name: SOURCES[src].1.to_owned(),
                    },
                    pinned,
                    pin_alias: alias.map(|l| LETTERS[l].to_owned()),
                    meta_json: METAS[meta].to_owned(),
                }))
            },
        )
}

fn arb_record() -> impl Strategy<Value = Record> {
    prop_oneof![
        4 => arb_insert(),
        2 => (0..HASHES.len(), 0u64..=8, 0..TIMES.len()).prop_map(|(h, stamp, t)| {
            Record::Tombstone(Tombstone {
                hash: HASHES[h].to_owned(),
                deleted_at: TIMES[t].to_owned(),
                existence_lamport: stamp,
            })
        }),
        3 => (0..HASHES.len(), 0..4usize, 0..5usize, 0u64..=8).prop_map(|(h, f, v, counter)| {
            Record::FieldEdit(FieldEdit {
                hash: HASHES[h].to_owned(),
                field: field(f),
                value: literal(v),
                counter,
            })
        }),
        1 => (0..LETTERS.len(), prop::option::of(0..HASHES.len()), 0u64..=8).prop_map(
            |(l, h, counter)| {
                Record::AliasClaim(AliasClaim {
                    letter: LETTERS[l].to_owned(),
                    hash: h.map(|h| HASHES[h].to_owned()),
                    counter,
                })
            }
        ),
        1 => (0..UNKNOWN_KINDS.len(), 0u8..2, arb_payload()).prop_map(|(k, flags, payload)| {
            Record::Unknown { kind: UNKNOWN_KINDS[k], flags: flags << 4, payload }
        }),
        2 => (0..ITEMS.len(), 0..ITEM_FIELDS.len(), prop::option::of(0..ITEM_VALUES.len()), 0u64..=8)
            .prop_map(|(i, f, v, counter)| {
                Record::ItemEdit(ItemEdit {
                    item: ItemKey::new(ITEMS[i].0, ITEMS[i].1),
                    field: ITEM_FIELDS[f].to_owned(),
                    value: v.map(|v| ITEM_VALUES[v].to_owned()),
                    counter,
                })
            }),
        1 => (0..ITEMS.len(), 0u64..=8).prop_map(|(i, counter)| {
            Record::ItemRemoval(ItemRemoval { item: ItemKey::new(ITEMS[i].0, ITEMS[i].1), counter })
        }),
        2 => (0..BS_ITEMS.len(), 0..BS_FIELDS.len(), prop::option::of(0..BS_VALUES.len()), 0u64..=8)
            .prop_map(|(i, f, v, counter)| {
                Record::ItemEdit(ItemEdit {
                    item: ItemKey::new(BS_ITEMS[i].0, BS_ITEMS[i].1),
                    field: BS_FIELDS[f].to_owned(),
                    value: v.map(|v| BS_VALUES[v].to_owned()),
                    counter,
                })
            }),
        1 => (0..BS_ITEMS.len(), 0u64..=8).prop_map(|(i, counter)| {
            Record::ItemRemoval(ItemRemoval { item: ItemKey::new(BS_ITEMS[i].0, BS_ITEMS[i].1), counter })
        }),
    ]
}

/// What the apply step makes of the boards and snippets a resolved state holds holds the rules a
/// function of the resolved set must: no two live boards (or snippets) under one folded name, the
/// smallest id of a folded name keeping it as written, and no member stamped at or below its
/// clip's tombstone. Asserted wherever a resolved state is compared, so a merge that converged on
/// a state the rules then broke still fails.
fn boards_and_snippets_hold_their_rules(view: &ResolvedState) -> Result<(), TestCaseError> {
    let (boards, snippets) = boards_and_snippets(view, &PlainNames);
    let names: Vec<(&str, &str, String)> = boards
        .iter()
        .map(|b| ("boards", b.id.as_str(), b.name.clone()))
        .chain(snippets.iter().map(|s| ("snippets", s.id.as_str(), s.name.clone())))
        .collect();
    let mut seen: BTreeSet<(&str, String)> = BTreeSet::new();
    for (collection, id, name) in &names {
        prop_assert!(seen.insert((collection, PlainNames.fold(collection, name))), "two live {collection} named {name:?} ({id})");
    }
    for (collection, id, _) in &names {
        let item = &view.items[&ItemKey::new(collection, id)];
        let own = PlainNames.clean(collection, item.fields.get("name").map_or("", String::as_str));
        let smaller_holds_it = names
            .iter()
            .filter(|(c, other, _)| c == collection && other < id)
            .any(|(c, other, _)| PlainNames.fold(c, &PlainNames.clean(c, view.items[&ItemKey::new(c, other)].fields.get("name").map_or("", String::as_str))) == PlainNames.fold(c, &own));
        if !smaller_holds_it {
            let applied = names.iter().find(|(c, i, _)| c == collection && i == id).map(|(_, _, n)| n.clone());
            prop_assert_eq!(applied.as_deref(), Some(own.as_str()), "the smallest id of a name lost it");
        }
    }
    for board in &boards {
        let item = &view.items[&ItemKey::new("boards", &board.id)];
        for (hash, _) in &board.members {
            let stamp = item.stamps[&format!("clip:{hash}")].counter;
            let tombstone = view.tombstones.get(hash).map_or(0, |t| t.existence_lamport);
            prop_assert!(stamp > tombstone, "{hash} is a member of {} though stamped at or below its tombstone", board.id);
        }
    }
    Ok(())
}

/// A record set with distinct identities. Each record gets `(device, segment, next ordinal)`, so
/// no two records share a `RecordId` — which a real Nest guarantees, since a sealed segment is
/// never rewritten, and which a careless generator would violate (`merge.rs`'s `in_segment` doc
/// records a fixture doing exactly that).
fn arb_log(max: usize) -> impl Strategy<Value = Log> {
    prop::collection::vec((0..DEVICES.len(), 0..2u32, arb_record()), 0..=max).prop_map(|raw| {
        let mut next: BTreeMap<(usize, u32), u32> = BTreeMap::new();
        raw.into_iter()
            .map(|(device, segment, record)| {
                let ordinal = next.entry((device, segment)).or_insert(0);
                let id = RecordId::new(DEVICES[device], segment, *ordinal);
                *ordinal += 1;
                (id, record)
            })
            .collect()
    })
}

/// Cut positions into a log of `len`, sorted and deduplicated.
fn cuts(len: usize, picks: &[Index]) -> Vec<usize> {
    let set: BTreeSet<usize> = picks.iter().map(|p| p.index(len + 1)).collect();
    set.into_iter().collect()
}

/// The log, split at `cuts`.
fn split<'a>(log: &'a [(RecordId, Record)], cuts: &[usize]) -> Vec<&'a [(RecordId, Record)]> {
    let mut parts = Vec::new();
    let mut from = 0;
    for &cut in cuts {
        parts.push(&log[from..cut]);
        from = cut;
    }
    parts.push(&log[from..]);
    parts
}

/// Through the resume point: resolve each part, keep only what `from_resolved` recovers from the
/// resolved state, and fold the next part into that — what a device that restarts between every
/// poll does. (Named for the row rebuild it used to be; see the module docs.)
fn via_row(parts: &[&[(RecordId, Record)]]) -> ResolvedState {
    let mut state = MergeState::default();
    let mut resolved = resolve(&state);
    for part in parts {
        resolved = merge_into(&state, part);
        // THROUGH STORAGE, as the engine resumes: the lattice the view carries, saved to a real
        // database under real at-rest encryption and loaded back. A store that lost anything the
        // next part needed fails here, which is the gap S1's note named.
        state = stored(&MergeState::from_resolved(&resolved));
    }
    resolved
}

/// Through the lattice: one process polling several times.
fn via_lattice(parts: &[&[(RecordId, Record)]]) -> MergeState {
    parts.iter().fold(MergeState::default(), |state, part| join(&state, &accumulate(part)))
}

// =============================================================================================
// Reach: the shapes that have broken this engine before. Counted, so a generator that stopped
// producing them fails a floor instead of passing over nothing.
// =============================================================================================

#[derive(Debug, Default, Clone)]
struct Reach {
    cases: u64,
    /// Two or more existence claims on one hash, and a tombstone whose stamp falls at or above the
    /// lowest and below the highest — the precondition of the `from_resolved` defect.
    tombstone_between_claims: u64,
    /// One CLAIM with lives on both sides of its hash's tombstone: an id reused after a delete,
    /// which the new-life ruling is about.
    reused_id_across_a_tombstone: u64,
    /// An item with a field edit and a removal.
    item_edited_and_removed: u64,
    /// Two hashes whose alias registers name one letter.
    contested_letter: u64,
    /// A carried edit: a hash with field registers and no surviving claim.
    pending: u64,
    /// A record kind this build does not interpret.
    uninterpreted: u64,
}

impl Reach {
    fn observe(&mut self, lattice: &MergeState, resolved: &ResolvedState) {
        self.cases += 1;
        if lattice.hashes.values().any(|slot| match &slot.tombstone {
            Some(t) => slot.claims.values().any(|c| {
                c.lives.keys().any(|s| *s <= t.existence_lamport) && c.lives.keys().any(|s| *s > t.existence_lamport)
            }),
            None => false,
        }) {
            self.reused_id_across_a_tombstone += 1;
        }
        if lattice.items.values().any(|item| !item.removed.is_unset() && !item.fields.is_empty()) {
            self.item_edited_and_removed += 1;
        }
        if lattice.hashes.values().any(|slot| {
            let stamps: Vec<u64> = slot.claims.values().map(|c| c.existence_lamport()).collect();
            match (slot.tombstone.as_ref(), stamps.iter().min(), stamps.iter().max()) {
                (Some(t), Some(lo), Some(hi)) => {
                    stamps.len() >= 2 && *lo <= t.existence_lamport && t.existence_lamport < *hi
                }
                _ => false,
            }
        }) {
            self.tombstone_between_claims += 1;
        }
        let letters: Vec<&String> = lattice
            .hashes
            .values()
            .filter_map(|slot| match &slot.pin_alias.value {
                FieldValue::Set(letter) => Some(letter),
                _ => None,
            })
            .collect();
        let distinct: BTreeSet<&String> = letters.iter().copied().collect();
        if distinct.len() < letters.len() {
            self.contested_letter += 1;
        }
        if !resolved.pending.is_empty() {
            self.pending += 1;
        }
        if !lattice.uninterpreted.is_empty() {
            self.uninterpreted += 1;
        }
    }

    /// Each shape must be reached in at least `share` of the cases — a floor, not a target.
    fn assert_floor(&self, what: &str, share: f64) {
        let floor = (self.cases as f64 * share) as u64;
        for (shape, count) in [
            ("a tombstone between two claims", self.tombstone_between_claims),
            ("a contested letter", self.contested_letter),
            ("a carried edit", self.pending),
            ("an uninterpreted record", self.uninterpreted),
            ("an id reused across a tombstone", self.reused_id_across_a_tombstone),
            ("an item edited and removed", self.item_edited_and_removed),
        ] {
            assert!(
                count >= floor.max(1),
                "{what}: the generator reached {shape} in {count} of {} cases, under the floor of \
                 {floor}; a property over inputs that cannot reach the precondition proves nothing",
                self.cases
            );
        }
    }
}

// =============================================================================================
// The algebra, at the state level.
// =============================================================================================

/// `join` is a semilattice join over `MergeState`: commutative, associative, idempotent, with the
/// default state as its identity. These are the laws `DIBS-M66` criteria 1-3 rest on.
#[test]
fn the_join_is_commutative_associative_and_idempotent_on_the_state() {
    let reach = RefCell::new(Reach::default());
    check(
        "join laws",
        config(2048, 0x5157_0001),
        (arb_log(10), arb_log(10), arb_log(10)),
        |(a, b, c)| {
            let (a, b, c) = (accumulate(&a), accumulate(&b), accumulate(&c));
            let all = join(&join(&a, &b), &c);
            reach.borrow_mut().observe(&all, &resolve(&all));
            prop_assert_eq!(join(&a, &b), join(&b, &a), "commutative");
            prop_assert_eq!(join(&join(&a, &b), &c), join(&a, &join(&b, &c)), "associative");
            prop_assert_eq!(join(&a, &a), a.clone(), "idempotent");
            prop_assert_eq!(join(&a, &MergeState::default()), a.clone(), "right identity");
            prop_assert_eq!(join(&MergeState::default(), &a), a.clone(), "left identity");
            // And it is an UPPER BOUND, which is what makes it a join and not any commutative
            // operation: joining either side again changes nothing.
            prop_assert_eq!(join(&all, &a), all.clone(), "absorbs a");
            prop_assert_eq!(join(&all, &c), all, "absorbs c");
            Ok(())
        },
    );
    reach.borrow().assert_floor("join laws", 0.02);
}

// ---------------------------------------------------------------------------------------------
// Arbitrary lattice elements, built directly rather than folded from records.
//
// A folded state is a narrow slice of `MergeState`: no record ever produces an unset stamp with a
// value, a `NeverSet` at a real stamp, or a tombstone whose `hash` disagrees with its key. A state
// LOADED from storage can hold any of them — a default column, a half-written row, a hand-repair —
// and the resume point is now a stored lattice, so the join has to be a join over the whole type.
// The `FieldValue` ordering defect `e0990a0` fixed was reachable only from such a state, which is
// why every property over folded records passes with it planted back.
// ---------------------------------------------------------------------------------------------

fn arb_stamp() -> impl Strategy<Value = FieldStamp> {
    prop_oneof![
        2 => Just(FieldStamp::unset()),
        5 => (0u64..=4, 0..DEVICES.len()).prop_map(|(c, d)| FieldStamp::new(c, DEVICES[d])),
        // A counter with no device: what a corrupt packed column parses to.
        1 => (1u64..=4).prop_map(|c| FieldStamp::new(c, "")),
    ]
}

fn arb_field_value<T: Clone + std::fmt::Debug + 'static>(
    values: Vec<T>,
) -> impl Strategy<Value = FieldValue<T>> {
    prop_oneof![
        Just(FieldValue::NeverSet),
        prop::sample::select(values).prop_map(FieldValue::Set),
        Just(FieldValue::Cleared),
    ]
}

fn arb_register<T: Clone + std::fmt::Debug + 'static>(
    values: Vec<T>,
) -> impl Strategy<Value = Stamped<FieldValue<T>>> {
    (arb_field_value(values), arb_stamp()).prop_map(|(value, stamp)| Stamped { value, stamp })
}

fn arb_life() -> impl Strategy<Value = Life> {
    (0..TIMES.len(), 0..TIMES.len(), 0u8..8).prop_map(|(first, last, mask)| Life {
        first_copied_at: TIMES[first].to_owned(),
        last_copied_at: TIMES[last].to_owned(),
        utis: utis_from(mask),
    })
}

fn arb_claim() -> impl Strategy<Value = ExistenceClaim> {
    (
        // 0..=2 lives: none is what only a stored state can hold, two is an id reused across a
        // tombstone.
        prop::collection::btree_map(0u64..=4, arb_life(), 0..=2),
        (0..PREVIEWS.len(), arb_stamp(), 0..SOURCES.len(), arb_stamp()),
    )
        .prop_map(|(lives, (preview, preview_stamp, source, source_stamp))| {
            ExistenceClaim {
                lives,
                preview: Stamped { value: PREVIEWS[preview].to_owned(), stamp: preview_stamp },
                provenance: Stamped {
                    value: Provenance {
                        source_bundle_id: SOURCES[source].0.to_owned(),
                        source_name: SOURCES[source].1.to_owned(),
                    },
                    stamp: source_stamp,
                },
            }
        })
}

fn arb_hash_state() -> impl Strategy<Value = HashState> {
    let bools = vec![false, true];
    let letters: Vec<String> = LETTERS.iter().map(|l| (*l).to_owned()).collect();
    let labels = vec!["L1".to_owned(), "L2".to_owned()];
    (
        prop::collection::btree_map(prop::sample::select(IDS.to_vec()), arb_claim(), 0..=2),
        prop::collection::vec((0..DEVICES.len(), 0u64..=3, 0u64..=4), 0..=3),
        // A tombstone, whose `hash` is usually its key and sometimes another hash.
        prop::option::of((0u64..=4, 0..TIMES.len(), 0..HASHES.len())),
        (
            arb_register(bools.clone()),
            arb_register(letters),
            arb_register(labels),
            arb_register(bools),
        ),
        prop::collection::btree_set(prop::sample::select(DEVICES.to_vec()), 0..=1),
    )
        .prop_map(|(claims, copies, tombstone, (pinned, pin_alias, label, secret), unparseable)| {
            let mut vector = CopyVector::default();
            for (device, incarnation, count) in copies {
                vector.observe(DEVICES[device], incarnation, count);
            }
            HashState {
                claims: claims.into_iter().map(|(id, claim)| (id.to_owned(), claim)).collect(),
                copies: vector,
                tombstone: tombstone.map(|(lamport, t, h)| Tombstone {
                    hash: HASHES[h].to_owned(),
                    deleted_at: TIMES[t].to_owned(),
                    existence_lamport: lamport,
                }),
                pinned,
                pin_alias,
                label,
                secret,
                unparseable_meta_from: unparseable.into_iter().map(str::to_owned).collect(),
            }
        })
}

fn arb_item_state() -> impl Strategy<Value = ItemState> {
    let values: Vec<String> = ITEM_VALUES.iter().map(|v| (*v).to_owned()).collect();
    (
        prop::collection::btree_map(prop::sample::select(ITEM_FIELDS.to_vec()), arb_register(values), 0..=2),
        arb_stamp(),
    )
        .prop_map(|(fields, removed)| ItemState {
            fields: fields.into_iter().map(|(f, r)| (f.to_owned(), r)).collect(),
            removed,
        })
}

fn arb_state() -> impl Strategy<Value = MergeState> {
    (
        prop::collection::btree_map(prop::sample::select(HASHES.to_vec()), arb_hash_state(), 0..=2),
        prop::collection::btree_map(
            prop::sample::select(UNKNOWN_KINDS.to_vec()),
            prop::collection::btree_set(
                (0..DEVICES.len(), 0u32..2, 0u32..3, 0u8..2, arb_payload()).prop_map(
                    |(d, segment, ordinal, flags, payload)| Carried {
                        id: RecordId::new(DEVICES[d], segment, ordinal),
                        flags,
                        payload,
                    },
                ),
                1..=2,
            ),
            0..=1,
        ),
        prop::collection::btree_map(prop::sample::select(ITEMS.to_vec()), arb_item_state(), 0..=2),
    )
        .prop_map(|(hashes, uninterpreted, items)| MergeState {
            hashes: hashes.into_iter().map(|(h, slot)| (h.to_owned(), slot)).collect(),
            items: items.into_iter().map(|((c, i), item)| (ItemKey::new(c, i), item)).collect(),
            uninterpreted,
        })
}

/// THE PERSISTENCE LAW: `load(save(s)) == s` for EVERY lattice element, not only for the ones a
/// fold of records can produce — the same generator the join laws run over, because a stored
/// state is exactly where a state no record could produce comes from. Through a real SQLite
/// database and real at-rest encryption.
#[test]
fn a_stored_lattice_loads_back_as_exactly_the_lattice_that_was_stored() {
    let reach = RefCell::new((0u64, 0u64, 0u64, 0u64));
    check("load(save(s)) == s", config(4096, 0x5157_0009), arb_state(), |state| {
        let back = stored(&state);
        prop_assert_eq!(&back, &state);
        // And through the view: a resumed state resolves to the same history.
        prop_assert_eq!(resolve(&back), resolve(&state));
        let mut r = reach.borrow_mut();
        r.0 += 1;
        if state.hashes.values().any(|s| s.claims.values().any(|c| c.lives.len() >= 2)) {
            r.1 += 1;
        }
        if state.uninterpreted.values().any(|set| set.iter().any(|c| !c.payload.is_empty())) {
            r.2 += 1;
        }
        if state.items.values().any(|i| i.fields.values().any(|f| f.value == FieldValue::NeverSet && !f.stamp.is_unset())) {
            r.3 += 1;
        }
        Ok(())
    });
    let (cases, multi_life, payloads, never_set_at_a_stamp) = reach.into_inner();
    assert!(multi_life * 10 >= cases, "claims with two lives: {multi_life} of {cases}");
    assert!(payloads * 10 >= cases, "carried records with bytes: {payloads} of {cases}");
    assert!(
        never_set_at_a_stamp * 20 >= cases,
        "a NeverSet at a real stamp, which only storage can hold: {never_set_at_a_stamp} of {cases}"
    );
}

#[test]
fn a_stored_fold_of_records_loads_back_too() {
    check("load(save(accumulate(log)))", config(2048, 0x5157_000A), arb_log(14), |log| {
        let state = accumulate(&log);
        prop_assert_eq!(stored(&state), state);
        Ok(())
    });
}

/// The join laws over EVERY state, not only over states folded from records. See the section
/// comment above for why the difference matters now that the resume point is a stored lattice.
#[test]
fn the_join_is_a_join_over_every_state_and_not_only_over_folded_records() {
    check(
        "join laws over arbitrary states",
        config(4096, 0x5157_0007),
        (arb_state(), arb_state(), arb_state()),
        |(a, b, c)| {
            prop_assert_eq!(join(&a, &b), join(&b, &a), "commutative");
            prop_assert_eq!(join(&join(&a, &b), &c), join(&a, &join(&b, &c)), "associative");
            prop_assert_eq!(join(&a, &a), a.clone(), "idempotent");
            prop_assert_eq!(join(&a, &MergeState::default()), a.clone(), "right identity");
            prop_assert_eq!(join(&MergeState::default(), &a), a.clone(), "left identity");
            let all = join(&join(&a, &b), &c);
            prop_assert_eq!(join(&all, &b), all.clone(), "an upper bound");
            // And the round trip holds for a state no record could have produced.
            prop_assert_eq!(MergeState::from_resolved(&resolve(&a)), a.clone());
            // And the join commutes with storage: storing either side first changes nothing.
            prop_assert_eq!(join(&stored(&a), &b), join(&a, &b), "storage under the join");
            Ok(())
        },
    );
}

/// A record set in which some records reuse an identity an earlier record already has, with
/// different contents: two Macs that both believe they are one device (`DeviceIdentityConflict`,
/// which `publish.rs` models), or a Mac restored from a backup re-using its segment numbers. A real
/// Nest can deliver both to one reader, so the merge must be a function of the record SET even then.
fn arb_log_with_collisions(max: usize) -> impl Strategy<Value = Log> {
    (arb_log(max), prop::collection::vec((any::<Index>(), arb_record()), 1..=4))
        .prop_map(|(mut log, extra)| {
            if !log.is_empty() {
                for (at, record) in extra {
                    let id = log[at.index(log.len())].0.clone();
                    log.push((id, record));
                }
            }
            log
        })
        .prop_shuffle()
}

#[test]
fn two_records_under_one_identity_still_merge_the_same_in_any_order_and_split() {
    let collided = RefCell::new(0u64);
    let cases = RefCell::new(0u64);
    check(
        "colliding identities",
        config(2048, 0x5157_0008),
        (arb_log_with_collisions(12), prop::collection::vec(any::<Index>(), 0..=3)),
        |(log, picks)| {
            *cases.borrow_mut() += 1;
            let ids: BTreeSet<&RecordId> = log.iter().map(|(id, _)| id).collect();
            if ids.len() < log.len() {
                *collided.borrow_mut() += 1;
            }
            let together = merge(&log);
            let mut reversed = log.clone();
            reversed.reverse();
            prop_assert_eq!(&merge(&reversed), &together, "the order");
            let parts = split(&log, &cuts(log.len(), &picks));
            prop_assert_eq!(&via_row(&parts), &together, "a split, through the resume point");
            prop_assert_eq!(&resolve(&via_lattice(&parts)), &together, "a split, through the lattice");
            prop_assert_eq!(via_lattice(&parts), accumulate(&log), "the homomorphism");
            Ok(())
        },
    );
    let (collided, cases) = (collided.into_inner(), cases.into_inner());
    assert!(collided * 2 >= cases, "record sets with a shared identity: {collided} of {cases}");
}

/// Folding a record set is the join of folding its parts, however the set is split. This is the
/// homomorphism that turns the join laws into order- and batch-independence of `merge`.
#[test]
fn accumulating_a_union_is_the_join_of_accumulating_its_parts() {
    check(
        "homomorphism",
        config(2048, 0x5157_0002),
        (arb_log(14), prop::collection::vec(any::<Index>(), 0..=4)),
        |(log, picks)| {
            let parts = split(&log, &cuts(log.len(), &picks));
            prop_assert_eq!(via_lattice(&parts), accumulate(&log));
            // Duplicates: a part presented twice changes nothing.
            let doubled: Log = log.iter().chain(log.iter()).cloned().collect();
            prop_assert_eq!(accumulate(&doubled), accumulate(&log));
            // And the engine's own path — each record folded IN PLACE into the lattice it holds,
            // one at a time, with the parts in between — is the same fold.
            let mut in_place = MergeState::default();
            for part in &parts {
                for pair in part.iter() {
                    join_into(&mut in_place, &accumulate(std::slice::from_ref(pair)));
                }
            }
            prop_assert_eq!(in_place, accumulate(&log), "folded in place");
            Ok(())
        },
    );
}

/// THE ROUND TRIP. A resolved state must carry the whole lattice element it was resolved from, or
/// a resume point — which stores the resolved state — forgets something a later record needed.
/// This is the law whose failure was the `from_resolved` defect: two claims went in, one came out.
#[test]
fn a_resolved_state_gives_back_the_state_it_was_resolved_from() {
    let reach = RefCell::new(Reach::default());
    check("round trip", config(2048, 0x5157_0003), arb_log(14), |log| {
        let state = accumulate(&log);
        let resolved = resolve(&state);
        reach.borrow_mut().observe(&state, &resolved);
        prop_assert_eq!(MergeState::from_resolved(&resolved), state.clone());
        prop_assert_eq!(resolve(&MergeState::from_resolved(&resolved)), resolved);
        Ok(())
    });
    reach.borrow().assert_floor("round trip", 0.02);
}

// =============================================================================================
// The partition: `merge(A ++ B ++ …)` against every way a resume point can split it.
// =============================================================================================

fn partition_property(cases: u32, seed: u64) {
    let reach = RefCell::new(Reach::default());
    check(
        "partition",
        config(cases, seed),
        (arb_log(14), prop::collection::vec(any::<Index>(), 0..=4)),
        |(log, picks)| {
            let together = merge(&log);
            reach.borrow_mut().observe(&accumulate(&log), &together);
            let parts = split(&log, &cuts(log.len(), &picks));

            let row = via_row(&parts);
            let census = differences(&together, &row);
            prop_assert!(
                census.is_empty(),
                "through the row, {} field(s) differ: {}",
                census.len(),
                census.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("; ")
            );
            prop_assert_eq!(&row, &together, "structurally, through the row");

            let lattice = resolve(&via_lattice(&parts));
            prop_assert_eq!(&lattice, &together, "structurally, through the lattice");
            prop_assert_eq!(boards_and_snippets(&row, &PlainNames), boards_and_snippets(&together, &PlainNames), "boards and snippets, through the row");
            boards_and_snippets_hold_their_rules(&together)?;
            Ok(())
        },
    );
    reach.borrow().assert_floor("partition", 0.02);
}

#[test]
fn the_history_does_not_depend_on_where_the_resume_points_fell() {
    partition_property(4096, 0x5157_0004);
}

#[test]
#[ignore = "deep run, ~100x the cases; run on the EC2 builder"]
fn the_history_does_not_depend_on_where_the_resume_points_fell_deep() {
    partition_property(400_000, 0x5157_0004);
}

// =============================================================================================
// Pruning (S3, the ruling of 2026-10-29 on "Erase everything"): a clip every Mac deleted keeps its
// stamps and loses its text — and the tombstone still wins, however the records arrive afterwards.
// =============================================================================================

/// What the view shows of a history, without the one field pruning may change: a dead hash's
/// carried label in `pending`. Everything a clip, a tombstone, a letter, an item or a note shows.
fn shown(view: &ResolvedState) -> impl PartialEq + std::fmt::Debug + '_ {
    (&view.clips, &view.tombstones, &view.aliases, &view.items, &view.uninterpreted, &view.notes, view.pending.keys().collect::<Vec<_>>())
}

/// THE PROPERTY THAT MAKES PRUNING SAFE, over every state and not only folded ones:
/// `prune(join(prune(a), b)) == prune(join(a, b))`. A Mac that prunes after every fold therefore
/// holds `prune(fold of what it read)`, whatever order, batching or restarts brought it.
#[test]
fn pruning_commutes_with_every_join_and_is_idempotent() {
    check(
        "prune under the join, over arbitrary states",
        config(4096, 0x5157_0010),
        (arb_state(), arb_state()),
        |(a, b)| {
            prop_assert_eq!(pruned(&pruned(&a)), pruned(&a), "idempotent");
            prop_assert_eq!(pruned(&join(&pruned(&a), &b)), pruned(&join(&a, &b)), "a pruned left side");
            prop_assert_eq!(pruned(&join(&a, &pruned(&b))), pruned(&join(&a, &b)), "a pruned right side");
            prop_assert_eq!(pruned(&join(&pruned(&a), &pruned(&b))), pruned(&join(&a, &b)), "both pruned");
            // Through storage, as the engine resumes.
            prop_assert_eq!(pruned(&join(&stored(&pruned(&a)), &b)), pruned(&join(&a, &b)), "stored, then joined");
            Ok(())
        },
    );
}

/// THE SAME PROPERTY AT A LOCAL HORIZON (round 2, item 3): a Mac that erased a clip on its own —
/// "Clear history on quit" — prunes it at or below the stamp it erased it at, a horizon only it
/// holds. A fixed horizon per hash keeps `prune(join(prune(a), b)) == prune(join(a, b))`, so a
/// re-read or a late record is emptied again in the commit that folds it, whatever the order.
#[test]
fn pruning_at_a_local_horizon_commutes_with_every_join() {
    check(
        "prune at a horizon under the join, over arbitrary states",
        config(4096, 0x5157_0013),
        (arb_state(), arb_state(), 0u64..24, 0u64..24),
        |(a, b, h1, h2)| {
            let horizon = |hash: &str| if hash == HASHES[0] { h1 } else { h2 };
            let p = |s: &MergeState| prune::pruned_below(s, &horizon);
            prop_assert_eq!(p(&p(&a)), p(&a), "idempotent");
            prop_assert_eq!(p(&join(&p(&a), &b)), p(&join(&a, &b)), "a pruned left side");
            prop_assert_eq!(p(&join(&p(&a), &p(&b))), p(&join(&a, &b)), "both pruned");
            prop_assert_eq!(p(&join(&stored(&p(&a)), &b)), p(&join(&a, &b)), "stored, then joined");
            // At or below the horizon nothing of the text is left; above it, nothing was touched.
            for (hash, slot) in &p(&a).hashes {
                // A horizon of 0 is none; a tombstone at 0 is one.
                let h1 = horizon(hash);
                let limit = slot.tombstone.as_ref().map(|t| t.existence_lamport).into_iter().chain((h1 > 0).then_some(h1)).max();
                for (key, claim) in &slot.claims {
                    if limit.is_some_and(|h| claim.preview.stamp.counter <= h) {
                        prop_assert!(claim.preview.value.is_empty(), "text at or below the horizon is left");
                    } else {
                        prop_assert_eq!(&claim.preview.value, &a.hashes[hash].claims[key].preview.value, "text above the horizon was touched");
                    }
                }
            }
            Ok(())
        },
    );
}

/// THE TOMBSTONE WINS, and pruning changes nothing any Mac shows: over generated record sets,
/// the pruned view equals the unpruned one on every clip, tombstone, letter, item and note; what
/// a dead hash held of its text is gone; and nothing above a tombstone is touched. With a reach
/// floor, so it is shown to prune real text and not only empty fixtures.
#[test]
fn pruning_a_folded_history_changes_nothing_it_shows_and_keeps_no_erased_text() {
    let reach = RefCell::new((0u64, 0u64));
    check("pruning a folded history", config(4096, 0x5157_0011), arb_log(14), |log| {
        let state = accumulate(&log);
        let pruned_state = pruned(&state);
        let (before, after) = (resolve(&state), resolve(&pruned_state));
        prop_assert_eq!(shown(&after), shown(&before));
        for (hash, slot) in &pruned_state.hashes {
            let original = &state.hashes[hash];
            let Some(tombstone) = slot.tombstone.as_ref().map(|t| t.existence_lamport) else {
                prop_assert_eq!(slot, original, "{} has no tombstone and was changed", hash);
                continue;
            };
            for (id, claim) in &slot.claims {
                let was = &original.claims[id];
                prop_assert_eq!(&claim.lives, &was.lives);
                prop_assert_eq!(&claim.preview.stamp, &was.preview.stamp, "a stamp moved");
                if was.preview.stamp.counter <= tombstone {
                    prop_assert!(claim.preview.value.is_empty(), "{}: erased text kept", hash);
                } else {
                    prop_assert_eq!(&claim.preview.value, &was.preview.value, "{}: live text touched", hash);
                }
            }
            prop_assert_eq!(&slot.label.stamp, &original.label.stamp);
            if original.label.stamp.counter <= tombstone {
                prop_assert!(!matches!(slot.label.value, FieldValue::Set(_)), "{}: erased name kept", hash);
            } else {
                prop_assert_eq!(&slot.label.value, &original.label.value);
            }
            prop_assert_eq!((&slot.copies, &slot.tombstone, &slot.pinned, &slot.pin_alias, &slot.secret), (&original.copies, &original.tombstone, &original.pinned, &original.pin_alias, &original.secret));
        }
        // The clock reads the same stamps, so no Mac re-issues one it folded.
        prop_assert_eq!(highest_stamp_seen(&after), highest_stamp_seen(&before));
        let mut r = reach.borrow_mut();
        r.0 += 1;
        if pruned_state != state && state.hashes.values().any(|s| prune::is_dead(s) && s.claims.values().any(|c| !c.preview.value.is_empty())) {
            r.1 += 1;
        }
        Ok(())
    });
    let (cases, erased_text) = *reach.borrow();
    eprintln!("pruning: {erased_text} of {cases} histories had erased text to prune");
    assert!(erased_text * 10 >= cases, "too few histories with erased text to prune: {erased_text} of {cases}");
}

/// The partition property with pruning at every resume point: a Mac that prunes whenever it
/// stores, however its pulls were split, holds exactly `prune(fold of everything)`.
#[test]
fn a_pruned_history_does_not_depend_on_where_the_resume_points_fell() {
    check(
        "pruned partition",
        config(4096, 0x5157_0012),
        (arb_log(14), prop::collection::vec(any::<Index>(), 0..=4)),
        |(log, picks)| {
            let together = pruned(&accumulate(&log));
            let parts = split(&log, &cuts(log.len(), &picks));
            let mut state = MergeState::default();
            for part in &parts {
                let mut next = join(&state, &accumulate(part));
                prune::prune(&mut next);
                state = stored(&next);
            }
            prop_assert_eq!(&state, &together);
            let (mine, everything) = (resolve(&state), merge(&log));
            prop_assert_eq!(shown(&mine), shown(&everything));
            Ok(())
        },
    );
}

/// THE SCOPE, MEASURED. Every field of every resolved state, at every single cut of every record
/// set, tallied by field — the measurement `first_difference` could never make, because it stopped
/// at the first field and compared `id` first.
///
/// The tally is printed before it is asserted, so a run against an engine that diverges reports
/// HOW FAR, not only THAT. Against the fixed engine every count must be zero; the reach floor keeps
/// that zero from being a zero over inputs that could not have diverged.
#[test]
fn the_census_finds_no_field_that_depends_on_a_resume_point() {
    let reach = RefCell::new(Reach::default());
    let partitions = RefCell::new(0u64);
    let diverged = RefCell::new(0u64);
    let tally: RefCell<BTreeMap<&'static str, u64>> = RefCell::new(BTreeMap::new());
    let first_seen: RefCell<BTreeMap<String, u64>> = RefCell::new(BTreeMap::new());
    check("census", config(2048, 0x5157_0005), arb_log(12), |log| {
        let together = merge(&log);
        reach.borrow_mut().observe(&accumulate(&log), &together);
        for cut in 0..=log.len() {
            *partitions.borrow_mut() += 1;
            let (head, tail) = log.split_at(cut);
            let row = merge_into(&stored(&MergeState::from_resolved(&merge(head))), tail);
            let census = differences(&together, &row);
            if census.is_empty() {
                continue;
            }
            *diverged.borrow_mut() += 1;
            let fields: BTreeSet<&'static str> = census.iter().map(|d| d.field).collect();
            for field in fields {
                *tally.borrow_mut().entry(field).or_insert(0) += 1;
            }
            // What the old oracle would have said: the first cross-machine field, or nothing.
            let first = first_difference(&together, &row)
                .map(|message| {
                    census
                        .iter()
                        .find(|d| d.cross_machine && d.to_string() == message)
                        .map(|d| d.field.to_owned())
                        .unwrap_or_default()
                })
                .unwrap_or_else(|| "(nothing: no cross-machine field differs)".to_owned());
            *first_seen.borrow_mut().entry(first).or_insert(0) += 1;
        }
        Ok(())
    });
    let reach = reach.into_inner();
    eprintln!(
        "census: {} record sets, {} single-cut partitions, {} diverged; reach {reach:?}",
        reach.cases,
        partitions.borrow(),
        diverged.borrow()
    );
    eprintln!("census: partitions in which each field differed: {:?}", tally.borrow());
    eprintln!("census: what first_difference would have reported: {:?}", first_seen.borrow());
    assert_eq!(
        *diverged.borrow(),
        0,
        "a resume point changed the history; per field: {:?}",
        tally.borrow()
    );
    reach.assert_floor("census", 0.02);
}

// =============================================================================================
// THE SIMULATION: 3-5 Macs, one Nest, random operations, random delivery, restarts and crashes.
// =============================================================================================

/// Device ids in the key form `DeviceUuid` uses, because the tie-break compares them as strings.
const MACS: [&str; 5] = [
    "0b9a1c2e-0000-4000-8000-000000000001",
    "3f00aa10-0000-4000-8000-000000000002",
    "7c4d2e91-0000-4000-8000-000000000003",
    "a1b2c3d4-0000-4000-8000-000000000004",
    "e9f8d7c6-0000-4000-8000-000000000005",
];
const SIM_HASHES: [&str; 3] = ["sha-deploy-token", "sha-address", "sha-screenshot"];
const LABELS: [&str; 3] = ["deploy token", "home", "the screenshot"];
const NOTE_KINDS: [u8; 2] = [7, 99];
/// Segments roll after this many records, so a device's log spans several objects.
const SEGMENT_RECORDS: u32 = 6;

#[derive(Debug, Clone)]
struct Skew {
    /// Where the Lamport counter starts: a device that has made fifty edits before this history.
    lamport_start: u64,
    /// How far each local edit advances it, beyond the one `advance` adds: a busier counter.
    lamport_step: u64,
    /// The wall clock's offset from true time, in days, either way.
    wall_days: i64,
}

#[derive(Debug, Clone)]
enum Act {
    /// Copy bytes. `id`: 0 reuses the clip id this Mac sees, 1 reuses one it minted itself, 2
    /// mints a fresh one. `meta`: 0 carries the row's label and hide, 1 none, 2 an unparseable
    /// blob, 3 the row's plus a `note` key nothing reads, 4 `secret: false`.
    Copy { hash: usize, id: usize, utis: u8, preview: usize, source: usize, meta: usize },
    Delete { hash: usize },
    Pin { hash: usize, on: bool },
    /// 0 set by field edit, 1 clear by field edit, 2 claim by letter, 3 release by letter.
    Alias { hash: usize, letter: usize, how: usize },
    Rename { hash: usize, label: Option<usize> },
    /// 0 hide, 1 `false` (an un-hide), 2 clear, 3 a malformed text value.
    Hide { hash: usize, how: usize },
    /// A note edited or removed: an item in the `notes` collection.
    Note { note: usize, field: usize, value: Option<usize>, remove: bool },
    /// A setting changed: an item in the `settings` collection.
    Setting { value: usize },
    /// A record of a kind from a later build, with bytes: carried, never dropped.
    Future { kind: usize, payload: Vec<u8> },
    /// A board edited or removed (phase 2): `what` 0 names it, 1 moves it, 2 puts a clip on it at
    /// a key, 3 takes a clip off.
    Board { board: usize, what: usize, value: usize, remove: bool },
    /// A snippet edited or removed: `what` 0 names it, 1 writes its body, 2 hides or shows it.
    Snippet { snippet: usize, what: usize, value: usize, remove: bool },
}

#[derive(Debug, Clone)]
enum Step {
    Act { mac: usize, act: Act, wall_jitter: i64 },
    /// Read some of what has arrived, in the order picked. `keep` leaves a copy behind, so the
    /// same records arrive again later (a re-presented file). What is not picked is dropped from
    /// this poll and stays for a later one.
    Read { mac: usize, picks: Vec<Index>, keep: bool, persist: bool },
    /// A clean restart: the resume point is written and read back.
    Restart { mac: usize },
    /// A crash: everything since the last resume point is lost, and re-read.
    Crash { mac: usize },
    /// A restore from backup: the Mac comes back as it was at its last resume point — its state,
    /// its Lamport counter AND its place in its own log — so the next records it publishes reuse
    /// identities it has already published, with different contents. (This replaced a step that
    /// only wound the counter back, which `tick` undid at once: it raises past every stamp the Mac
    /// has seen, its own included.)
    Restore { mac: usize },
}

#[derive(Debug, Clone)]
struct World {
    skews: Vec<Skew>,
    steps: Vec<Step>,
    /// The order the final deliveries are drawn in.
    finale: Vec<Index>,
}

fn arb_act() -> impl Strategy<Value = Act> {
    let hash = 0..SIM_HASHES.len();
    prop_oneof![
        7 => (hash.clone(), 0..3usize, 0u8..8, 0..PREVIEWS.len(), 0..SOURCES.len(), 0..5usize)
            .prop_map(|(hash, id, utis, preview, source, meta)| Act::Copy {
                hash, id, utis, preview, source, meta
            }),
        2 => hash.clone().prop_map(|hash| Act::Delete { hash }),
        2 => (hash.clone(), any::<bool>()).prop_map(|(hash, on)| Act::Pin { hash, on }),
        3 => (hash.clone(), 0..LETTERS.len(), 0..4usize)
            .prop_map(|(hash, letter, how)| Act::Alias { hash, letter, how }),
        2 => (hash.clone(), prop::option::of(0..LABELS.len()))
            .prop_map(|(hash, label)| Act::Rename { hash, label }),
        2 => (hash.clone(), 0..4usize).prop_map(|(hash, how)| Act::Hide { hash, how }),
        2 => (0..2usize, 0..ITEM_FIELDS.len(), prop::option::of(0..ITEM_VALUES.len()), prop::bool::weighted(0.25))
            .prop_map(|(note, field, value, remove)| Act::Note { note, field, value, remove }),
        1 => (0..ITEM_VALUES.len()).prop_map(|value| Act::Setting { value }),
        1 => (0..NOTE_KINDS.len(), arb_payload()).prop_map(|(kind, payload)| Act::Future { kind, payload }),
        3 => (0..2usize, 0..4usize, 0..3usize, prop::bool::weighted(0.15))
            .prop_map(|(board, what, value, remove)| Act::Board { board, what, value, remove }),
        2 => (0..2usize, 0..3usize, 0..3usize, prop::bool::weighted(0.15))
            .prop_map(|(snippet, what, value, remove)| Act::Snippet { snippet, what, value, remove }),
    ]
}

fn arb_step(macs: usize) -> impl Strategy<Value = Step> {
    let mac = 0..macs;
    prop_oneof![
        10 => (mac.clone(), arb_act(), -3i64..=3)
            .prop_map(|(mac, act, wall_jitter)| Step::Act { mac, act, wall_jitter }),
        6 => (mac.clone(), prop::collection::vec(any::<Index>(), 0..=8), prop::bool::weighted(0.2), any::<bool>())
            .prop_map(|(mac, picks, keep, persist)| Step::Read { mac, picks, keep, persist }),
        2 => mac.clone().prop_map(|mac| Step::Restart { mac }),
        1 => mac.clone().prop_map(|mac| Step::Crash { mac }),
        1 => mac.prop_map(|mac| Step::Restore { mac }),
    ]
}

fn arb_world() -> impl Strategy<Value = World> {
    (3usize..=5).prop_flat_map(|macs| {
        (
            prop::collection::vec(
                (0u64..=40, 0u64..=3, -400i64..=400)
                    .prop_map(|(lamport_start, lamport_step, wall_days)| Skew {
                        lamport_start,
                        lamport_step,
                        wall_days,
                    }),
                macs,
            ),
            prop::collection::vec(arb_step(macs), 4..=140),
            prop::collection::vec(any::<Index>(), 1..=16),
        )
            .prop_map(|(skews, steps, finale)| World { skews, steps, finale })
    })
}

/// A sortable ISO 8601 instant for a day number, so first/last-copied times are realistic strings
/// and a skewed clock writes a skewed one. (Howard Hinnant's `civil_from_days`.)
fn instant(day: i64, minute: i64) -> String {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let minute = minute.rem_euclid(24 * 60);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:00.000Z", minute / 60, minute % 60)
}

/// 2026-10-28, as a day number.
const TODAY: i64 = 20_754;

struct Mac {
    name: &'static str,
    skew: Skew,
    /// What it holds in memory.
    lattice: MergeState,
    /// Every record folded into `lattice`, as (identity, record) pairs: two different records may
    /// share an identity (see `Step::Restore`), so this is not keyed by identity.
    seen: Vec<(RecordId, Record)>,
    /// The resume point it last wrote, through the row, and the records that went into it.
    persisted: MergeState,
    persisted_seen: Vec<(RecordId, Record)>,
    /// Where its own log stood when it wrote that resume point.
    persisted_position: (u32, u32),
    /// What has arrived from the Nest and not been read yet. Duplicates allowed.
    inbox: Vec<(RecordId, Record)>,
    /// Its Lamport counter.
    clock: u64,
    /// The counter as last made DURABLE — the ruling of 2026-10-28: persisted before anything
    /// stamped with it is published, so a crash cannot take the counter below a published stamp.
    durable_clock: u64,
    /// What the durable counter was when the last resume point was written, which is what a
    /// restore from backup brings back.
    persisted_clock: u64,
    /// Every stamp this Mac has issued since its last restore, so a reused one is caught at the
    /// step that reuses it.
    issued: BTreeSet<u64>,
    /// Where its own log is: segment and ordinal.
    segment: u32,
    ordinal: u32,
    minted: u32,
    /// Its own running copy count per (hash, incarnation), and the ids it has minted per hash.
    counts: BTreeMap<(ContentHash, u64), u64>,
    own_ids: BTreeMap<ContentHash, Vec<String>>,
    first_copied: BTreeMap<(ContentHash, String), String>,
    /// Prune after every fold, as the engine does (`sync::prune`).
    prune: bool,
}

impl Mac {
    fn new(name: &'static str, skew: Skew, prune: bool) -> Self {
        let clock = skew.lamport_start;
        Self {
            prune,
            name,
            skew,
            lattice: MergeState::default(),
            seen: Vec::new(),
            persisted: MergeState::default(),
            persisted_seen: Vec::new(),
            persisted_position: (0, 0),
            inbox: Vec::new(),
            clock,
            durable_clock: clock,
            persisted_clock: clock,
            issued: BTreeSet::new(),
            segment: 0,
            ordinal: 0,
            minted: 0,
            counts: BTreeMap::new(),
            own_ids: BTreeMap::new(),
            first_copied: BTreeMap::new(),
        }
    }

    fn view(&self) -> ResolvedState {
        resolve(&self.lattice)
    }

    /// The next Lamport stamp: one past everything seen, plus this Mac's own skew — made durable
    /// before it is returned, because the caller is about to publish a record carrying it.
    fn tick(&mut self, view: &ResolvedState) -> u64 {
        self.clock = advance(self.clock.max(highest_stamp_seen(view))) + self.skew.lamport_step;
        self.durable_clock = self.durable_clock.max(self.clock);
        self.clock
    }

    fn next_id(&mut self) -> RecordId {
        let id = RecordId::new(self.name, self.segment, self.ordinal);
        self.ordinal += 1;
        if self.ordinal == SEGMENT_RECORDS {
            self.segment += 1;
            self.ordinal = 0;
        }
        id
    }

    fn fold(&mut self, batch: &[(RecordId, Record)]) {
        self.lattice = join(&self.lattice, &accumulate(batch));
        if self.prune {
            prune::prune(&mut self.lattice);
        }
        for pair in batch {
            if !self.seen.contains(pair) {
                self.seen.push(pair.clone());
            }
        }
    }

    /// Write the resume point — the lattice the resolved state carries — THROUGH STORAGE: saved
    /// to a real database under real at-rest encryption and loaded back, as the engine does.
    fn persist(&mut self) {
        self.persisted = stored(&MergeState::from_resolved(&resolve(&self.lattice)));
        self.persisted_seen = self.seen.clone();
        self.persisted_position = (self.segment, self.ordinal);
        self.persisted_clock = self.durable_clock;
        self.lattice = self.persisted.clone();
    }

    /// Lose everything since the last resume point. What was read since then is read again,
    /// because the resume point never advanced past it; that includes this Mac's own records,
    /// which are in its log in the Nest.
    ///
    /// THE COUNTER DOES NOT FALL BACK, which it used to: S1's simulation reset it to what the
    /// resume point knew, so a Mac that crashed after publishing re-issued its own stamps. The
    /// ruling persists it durably before publishing, so a crash comes back with the durable value.
    fn crash(&mut self) {
        let lost: Vec<(RecordId, Record)> =
            self.seen.iter().filter(|pair| !self.persisted_seen.contains(pair)).cloned().collect();
        self.inbox.extend(lost);
        self.lattice = self.persisted.clone();
        self.seen = self.persisted_seen.clone();
        self.clock = self.durable_clock.max(self.skew.lamport_start);
    }

    /// A restore from backup: the state, the log position AND the durable counter go back to the
    /// last resume point — a backup carries the database whole. This is the one way a Mac re-uses
    /// a stamp, and the merge's value tie-break is what converges it.
    fn restore(&mut self) {
        self.crash();
        (self.segment, self.ordinal) = self.persisted_position;
        self.durable_clock = self.persisted_clock;
        self.clock = self.durable_clock.max(self.skew.lamport_start);
        self.issued.retain(|stamp| *stamp <= self.persisted_clock);
    }

    /// Author one record from what this Mac currently sees.
    fn act(&mut self, act: &Act, wall_jitter: i64, now_step: i64) -> (RecordId, Record) {
        let view = self.view();
        let now = instant(TODAY + self.skew.wall_days + wall_jitter, now_step * 7);
        let record = match act {
            Act::Copy { hash, id, utis, preview, source, meta } => {
                let hash = SIM_HASHES[*hash].to_owned();
                let row = view.clips.get(&hash);
                let incarnation = view.tombstones.get(&hash).map_or(0, |t| t.existence_lamport);
                let fresh = |mac: &mut Mac| {
                    mac.minted += 1;
                    format!("{}-clip-{}", &mac.name[..8], mac.minted)
                };
                let own_last = self.own_ids.get(&hash).and_then(|ids| ids.last()).cloned();
                let clip_id = match (id, row, own_last) {
                    (0, Some(row), _) => row.id.clone(),
                    (1, _, Some(own)) => own,
                    _ => fresh(self),
                };
                self.own_ids.entry(hash.clone()).or_default().push(clip_id.clone());
                let count = self.counts.entry((hash.clone(), incarnation)).or_insert(0);
                *count += 1;
                let copy_count = *count;
                let first = self
                    .first_copied
                    .entry((hash.clone(), clip_id.clone()))
                    .or_insert_with(|| now.clone())
                    .clone();
                // The row's own state rides on the insert, as capture would write it.
                let label = row.and_then(|r| r.label_text()).map(str::to_owned);
                let hidden = row.is_some_and(|r| r.is_secret());
                let row_meta = || {
                    let mut object = serde_json::Map::new();
                    if let Some(label) = &label {
                        object.insert("label".into(), label.clone().into());
                    }
                    if hidden {
                        object.insert("secret".into(), true.into());
                    }
                    object
                };
                let meta_json = match meta {
                    0 => serde_json::Value::Object(row_meta()).to_string(),
                    1 => "{}".to_owned(),
                    2 => "{".to_owned(),
                    3 => {
                        let mut object = row_meta();
                        object.insert("note".into(), "a note nothing merges".into());
                        serde_json::Value::Object(object).to_string()
                    }
                    _ => r#"{"secret":false}"#.to_owned(),
                };
                let mut uti_set = utis_from(*utis);
                uti_set.insert(UTIS[0].to_owned());
                let stamp = self.tick(&view);
                Record::Insert(Box::new(Insert {
                    hash,
                    id: clip_id,
                    copy_count,
                    incarnation,
                    first_copied_at: first,
                    last_copied_at: now.clone(),
                    existence_lamport: stamp,
                    utis: uti_set,
                    preview: PREVIEWS[*preview].to_owned(),
                    provenance: Provenance {
                        source_bundle_id: SOURCES[*source].0.to_owned(),
                        source_name: SOURCES[*source].1.to_owned(),
                    },
                    pinned: row.is_some_and(|r| r.pinned.value),
                    pin_alias: row.and_then(|r| r.pin_alias.value.as_set().cloned()),
                    meta_json,
                }))
            }
            Act::Delete { hash } => Record::Tombstone(Tombstone {
                hash: SIM_HASHES[*hash].to_owned(),
                deleted_at: now.clone(),
                existence_lamport: self.tick(&view),
            }),
            Act::Pin { hash, on } => Record::FieldEdit(FieldEdit {
                hash: SIM_HASHES[*hash].to_owned(),
                field: Field::Pinned,
                value: Some(Literal::Bool(*on)),
                counter: self.tick(&view),
            }),
            Act::Alias { hash, letter, how } => {
                let (hash, letter) = (SIM_HASHES[*hash].to_owned(), LETTERS[*letter].to_owned());
                let counter = self.tick(&view);
                match how {
                    0 => Record::FieldEdit(FieldEdit {
                        hash,
                        field: Field::PinAlias,
                        value: Some(Literal::Text(letter)),
                        counter,
                    }),
                    1 => Record::FieldEdit(FieldEdit { hash, field: Field::PinAlias, value: None, counter }),
                    2 => Record::AliasClaim(AliasClaim { letter, hash: Some(hash), counter }),
                    _ => Record::AliasClaim(AliasClaim { letter, hash: None, counter }),
                }
            }
            Act::Rename { hash, label } => Record::FieldEdit(FieldEdit {
                hash: SIM_HASHES[*hash].to_owned(),
                field: Field::Label,
                value: label.map(|l| Literal::Text(LABELS[l].to_owned())),
                counter: self.tick(&view),
            }),
            Act::Hide { hash, how } => Record::FieldEdit(FieldEdit {
                hash: SIM_HASHES[*hash].to_owned(),
                field: Field::Secret,
                value: match how {
                    0 => Some(Literal::Bool(true)),
                    1 => Some(Literal::Bool(false)),
                    2 => None,
                    _ => Some(Literal::Text("yes".to_owned())),
                },
                counter: self.tick(&view),
            }),
            Act::Note { note, field, value, remove } => {
                let item = ItemKey::new("notes", ["n1", "n2"][*note]);
                let counter = self.tick(&view);
                if *remove {
                    Record::ItemRemoval(ItemRemoval { item, counter })
                } else {
                    Record::ItemEdit(ItemEdit {
                        item,
                        field: ITEM_FIELDS[*field].to_owned(),
                        value: value.map(|v| ITEM_VALUES[v].to_owned()),
                        counter,
                    })
                }
            }
            Act::Setting { value } => Record::ItemEdit(ItemEdit {
                item: ItemKey::new("settings", "appearance.theme"),
                field: "value".to_owned(),
                value: Some(ITEM_VALUES[*value].to_owned()),
                counter: self.tick(&view),
            }),
            Act::Future { kind, payload } => {
                Record::Unknown { kind: NOTE_KINDS[*kind], flags: 0, payload: payload.clone() }
            }
            Act::Board { board, what, value, remove } => {
                let item = ItemKey::new("boards", ["b1", "b2"][*board]);
                let counter = self.tick(&view);
                if *remove {
                    Record::ItemRemoval(ItemRemoval { item, counter })
                } else {
                    let (field, value) = match what {
                        0 => ("name".to_owned(), Some(["Acme", "acme", "Work"][*value].to_owned())),
                        1 => ("position".to_owned(), Some(["M", "N", "0V"][*value].to_owned())),
                        2 => (format!("clip:{}", SIM_HASHES[*value]), Some(["a", "b", "c"][*value].to_owned())),
                        _ => (format!("clip:{}", SIM_HASHES[*value]), None),
                    };
                    Record::ItemEdit(ItemEdit { item, field, value, counter })
                }
            }
            Act::Snippet { snippet, what, value, remove } => {
                let item = ItemKey::new("snippets", ["s1", "s2"][*snippet]);
                let counter = self.tick(&view);
                if *remove {
                    Record::ItemRemoval(ItemRemoval { item, counter })
                } else {
                    let (field, value) = match what {
                        0 => ("name", ["sig", "SIG", "addr"][*value]),
                        1 => ("body", ["Best", "Regards", ""][*value]),
                        _ => ("secret", ["true", "false", "false"][*value]),
                    };
                    Record::ItemEdit(ItemEdit { item, field: field.to_owned(), value: Some(value.to_owned()), counter })
                }
            }
        };
        (self.next_id(), record)
    }

    /// The stamp a record carries, if this Mac's clock issued it.
    fn stamp_of(record: &Record) -> Option<u64> {
        match record {
            Record::Insert(i) => Some(i.existence_lamport),
            Record::Tombstone(t) => Some(t.existence_lamport),
            Record::FieldEdit(e) => Some(e.counter),
            Record::AliasClaim(c) => Some(c.counter),
            Record::ItemEdit(e) => Some(e.counter),
            Record::ItemRemoval(r) => Some(r.counter),
            _ => None,
        }
    }
}

/// What a whole run of the simulation reached, summed over worlds.
#[derive(Debug, Default)]
struct SimReach {
    worlds: u64,
    macs: u64,
    records: u64,
    reads: u64,
    redelivered: u64,
    restarts: u64,
    crashes: u64,
    restores: u64,
    /// Published records whose identity an earlier, different record already had.
    collisions: u64,
    /// A Mac restarted, then read records it had not seen: the path the defect needed.
    restart_then_new: u64,
    /// Worlds whose final lattice reaches each shape in `Reach`.
    shapes: Reach,
    /// Worlds where two Macs held different states at some point. A SANITY floor only: it is true
    /// as soon as one Mac acts before another reads it, so it guards against a generator that
    /// stopped producing work, and is evidence of nothing harder.
    disagreed_midway: u64,
    /// Worlds, with pruning on, whose history had something to prune.
    pruned: u64,
}

fn run_world(world: &World, reach: &mut SimReach, pruning: bool) -> Result<(), TestCaseError> {
    let mut macs: Vec<Mac> = world
        .skews
        .iter()
        .enumerate()
        .map(|(i, skew)| Mac::new(MACS[i], skew.clone(), pruning))
        .collect();
    // What a Mac's lattice must be: the fold of what it has seen — pruned, when the Macs prune.
    let reference = |log: &Log| if pruning { pruned(&accumulate(log)) } else { accumulate(log) };
    let mut published: Log = Vec::new();
    let mut restarted_with_more_to_come: BTreeSet<usize> = BTreeSet::new();
    let mut disagreed = false;

    // The invariant that localises a failure to the step that caused it: a Mac's lattice is the
    // fold of exactly the records it has seen, however it got there.
    let holds = |mac: &Mac, step: usize| -> Result<(), TestCaseError> {
        let seen: Log = mac.seen.clone();
        let expected = reference(&seen);
        if mac.lattice != expected {
            let census = differences(&resolve(&expected), &resolve(&mac.lattice));
            return Err(TestCaseError::fail(format!(
                "step {step}: {}'s state is not the fold of the {} records it has seen; {} \
                 field(s) differ: {}",
                mac.name,
                seen.len(),
                census.len(),
                census.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("; ")
            )));
        }
        Ok(())
    };

    for (n, step) in world.steps.iter().enumerate() {
        match step {
            Step::Act { mac, act, wall_jitter } => {
                let record = macs[*mac].act(act, *wall_jitter, n as i64);
                // THE COUNTER RULING, asserted where it would break: no stamp this Mac issued since
                // its last restore is issued again — through every crash in between.
                if let Some(stamp) = Mac::stamp_of(&record.1) {
                    let device = &mut macs[*mac];
                    if !device.issued.insert(stamp) {
                        return Err(TestCaseError::fail(format!(
                            "step {n}: {} re-issued stamp {stamp} after a crash; the counter must be \
                             durable before a record carrying it is published",
                            device.name
                        )));
                    }
                }
                macs[*mac].fold(std::slice::from_ref(&record));
                for (other, peer) in macs.iter_mut().enumerate() {
                    if other != *mac {
                        peer.inbox.push(record.clone());
                    }
                }
                if !published.contains(&record) {
                    if published.iter().any(|(id, _)| *id == record.0) {
                        reach.collisions += 1;
                    }
                    published.push(record);
                    reach.records += 1;
                }
            }
            Step::Read { mac, picks, keep, persist } => {
                let device = &mut macs[*mac];
                if device.inbox.is_empty() {
                    continue;
                }
                let mut chosen: Vec<usize> = Vec::new();
                for pick in picks {
                    let at = pick.index(device.inbox.len());
                    if !chosen.contains(&at) {
                        chosen.push(at);
                    }
                }
                let batch: Log = chosen.iter().map(|&at| device.inbox[at].clone()).collect();
                if !*keep {
                    let mut gone = chosen.clone();
                    gone.sort_unstable_by(|a, b| b.cmp(a));
                    for at in gone {
                        device.inbox.remove(at);
                    }
                } else {
                    reach.redelivered += batch.len() as u64;
                }
                if batch.iter().any(|pair| !device.seen.contains(pair))
                    && restarted_with_more_to_come.remove(mac)
                {
                    reach.restart_then_new += 1;
                }
                device.fold(&batch);
                reach.reads += 1;
                if *persist {
                    device.persist();
                    restarted_with_more_to_come.insert(*mac);
                }
                holds(&*device, n)?;
            }
            Step::Restart { mac } => {
                macs[*mac].persist();
                restarted_with_more_to_come.insert(*mac);
                reach.restarts += 1;
                holds(&macs[*mac], n)?;
            }
            Step::Crash { mac } => {
                macs[*mac].crash();
                reach.crashes += 1;
                holds(&macs[*mac], n)?;
            }
            Step::Restore { mac } => {
                macs[*mac].restore();
                reach.restores += 1;
                holds(&macs[*mac], n)?;
            }
        }
        if !disagreed && macs.windows(2).any(|pair| pair[0].lattice != pair[1].lattice) {
            disagreed = true;
        }
    }

    // THE FINALE: everything published reaches everyone — still in a random order, still in
    // batches, still with a restart between batches — and then every Mac restarts once more, so
    // the state compared is the one that would be on disk.
    let mut draw = world.finale.iter().cycle();
    for (index, mac) in macs.iter_mut().enumerate() {
        let missing: Log = published
            .iter()
            .filter(|pair| !mac.seen.contains(pair) && !mac.inbox.contains(pair))
            .cloned()
            .collect();
        mac.inbox.extend(missing);
        while !mac.inbox.is_empty() {
            let size = draw.next().expect("cycle").index(mac.inbox.len()) + 1;
            let mut batch: Log = Vec::new();
            for _ in 0..size {
                let at = draw.next().expect("cycle").index(mac.inbox.len());
                batch.push(mac.inbox.remove(at));
            }
            mac.fold(&batch);
            if draw.next().expect("cycle").index(2) == 0 {
                mac.persist();
            }
            holds(&*mac, world.steps.len() + index)?;
        }
        mac.persist();
    }

    let unpruned = merge(&published);
    let all = resolve(&reference(&published));
    for mac in &macs {
        prop_assert_eq!(mac.seen.len(), published.len(), "{} saw every record", mac.name);
        let mine = resolve(&mac.lattice);
        // THE TOMBSTONE WINS with pruning on: every clip, tombstone, letter, item and note is what
        // the unpruned history of every record shows.
        prop_assert_eq!(shown(&mine), shown(&unpruned), "{}: pruning changed what is shown", mac.name);
        let census = differences(&all, &mine);
        prop_assert!(
            census.is_empty(),
            "{} did not converge on the history of all {} records; {} field(s) differ: {}",
            mac.name,
            published.len(),
            census.len(),
            census.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("; ")
        );
        prop_assert_eq!(&mine, &all, "{}: structurally", mac.name);
        prop_assert_eq!(boards_and_snippets(&mine, &PlainNames), boards_and_snippets(&all, &PlainNames), "{}: boards and snippets", mac.name);
        boards_and_snippets_hold_their_rules(&mine)?;
        prop_assert_eq!(&mac.lattice, &reference(&published), "{}: the lattice itself", mac.name);
        if pruning {
            for (hash, slot) in &mac.lattice.hashes {
                if prune::is_dead(slot) {
                    prop_assert!(slot.claims.values().all(|c| c.preview.value.is_empty()), "{}: {} kept erased text", mac.name, hash);
                    prop_assert!(!matches!(slot.label.value, FieldValue::Set(_)) || slot.label.stamp.counter > slot.tombstone.as_ref().map_or(0, |t| t.existence_lamport), "{}: {} kept an erased name", mac.name, hash);
                }
            }
        }
    }
    if pruning && pruned(&accumulate(&published)) != accumulate(&published) {
        reach.pruned += 1;
    }
    for pair in macs.windows(2) {
        prop_assert_eq!(resolve(&pair[0].lattice), resolve(&pair[1].lattice));
    }

    reach.worlds += 1;
    reach.macs += macs.len() as u64;
    reach.shapes.observe(&accumulate(&published), &all);
    if disagreed {
        reach.disagreed_midway += 1;
    }
    Ok(())
}

fn simulate(worlds: u32, seed: u64) -> SimReach {
    simulate_pruning(worlds, seed, false)
}

fn simulate_pruning(worlds: u32, seed: u64, pruning: bool) -> SimReach {
    let reach = RefCell::new(SimReach::default());
    check("simulation", config(worlds, seed), arb_world(), |world| {
        // Reach is counted on the first run of each case only: the shrinker re-runs failing
        // inputs, and a count inflated by shrinking would be a count of nothing.
        let mut local = SimReach::default();
        let result = run_world(&world, &mut local, pruning);
        if result.is_ok() {
            let mut total = reach.borrow_mut();
            total.worlds += local.worlds;
            total.macs += local.macs;
            total.records += local.records;
            total.reads += local.reads;
            total.redelivered += local.redelivered;
            total.restarts += local.restarts;
            total.crashes += local.crashes;
            total.restores += local.restores;
            total.collisions += local.collisions;
            total.restart_then_new += local.restart_then_new;
            total.disagreed_midway += local.disagreed_midway;
            total.pruned += local.pruned;
            let shapes = &mut total.shapes;
            shapes.cases += local.shapes.cases;
            shapes.tombstone_between_claims += local.shapes.tombstone_between_claims;
            shapes.contested_letter += local.shapes.contested_letter;
            shapes.pending += local.shapes.pending;
            shapes.uninterpreted += local.shapes.uninterpreted;
            shapes.reused_id_across_a_tombstone += local.shapes.reused_id_across_a_tombstone;
            shapes.item_edited_and_removed += local.shapes.item_edited_and_removed;
        }
        result
    });
    let reach = reach.into_inner();
    eprintln!("simulation: {reach:#?}");
    reach
}

fn assert_simulation_reach(reach: &SimReach) {
    let worlds = reach.worlds;
    assert!(worlds > 0);
    // Bounded counts, so the simulation is shown to reach what it claims to test.
    assert!(reach.macs >= worlds * 3, "3-5 Macs per world: {}", reach.macs);
    assert!(reach.restart_then_new >= worlds, "a restart with new records after it, per world");
    assert!(reach.crashes >= worlds / 4, "crashes: {}", reach.crashes);
    assert!(reach.redelivered >= worlds, "re-presented records: {}", reach.redelivered);
    assert!(reach.restores >= worlds / 8, "restores: {}", reach.restores);
    assert!(reach.collisions >= worlds / 10, "identities re-used with new contents: {}", reach.collisions);
    assert!(
        reach.disagreed_midway * 10 >= worlds * 8,
        "Macs must disagree midway in nearly every world, or convergence is trivial: {} of {worlds}",
        reach.disagreed_midway
    );
    reach.shapes.assert_floor("simulation", 0.05);
}

#[test]
fn three_to_five_macs_converge_whatever_the_delivery_restarts_and_clocks() {
    let reach = simulate(1024, 0x5157_0006);
    assert_simulation_reach(&reach);
}

#[test]
#[ignore = "deep run, ~100x the worlds; run on the EC2 builder"]
fn three_to_five_macs_converge_whatever_the_delivery_restarts_and_clocks_deep() {
    let reach = simulate(100_000, 0x5157_0006);
    assert_simulation_reach(&reach);
}

/// The 3-5 Mac simulation with every Mac pruning after every fold, as the engine does: the same
/// worlds — delivery in any order, duplicates, restarts, crashes, restores, skewed clocks — and the
/// same assertions, against `prune(fold of everything)`; plus that every clip, tombstone, letter,
/// item and note is what the UNPRUNED history shows, and that no erased text survives on any Mac.
#[test]
fn three_to_five_macs_that_prune_converge_on_the_same_history_and_keep_no_erased_text() {
    let reach = simulate_pruning(1024, 0x5157_0006, true);
    assert_simulation_reach(&reach);
    assert!(reach.pruned * 4 >= reach.worlds, "too few worlds had erased text to prune: {} of {}", reach.pruned, reach.worlds);
}

#[test]
#[ignore = "deep run, ~100x the worlds; run on the EC2 builder"]
fn three_to_five_macs_that_prune_converge_on_the_same_history_and_keep_no_erased_text_deep() {
    let reach = simulate_pruning(100_000, 0x5157_0006, true);
    assert_simulation_reach(&reach);
    assert!(reach.pruned * 4 >= reach.worlds, "too few worlds had erased text to prune: {} of {}", reach.pruned, reach.worlds);
}
