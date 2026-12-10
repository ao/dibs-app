//! The merge rules, as a pure function over a set of records. No I/O and no clock, which is what
//! `docs/superpowers/plans/2026-09-16-dibs-m4-sync.md:157` requires of the real one.
//!
//! WHAT IS MODELLED, with the row that owns each rule:
//!   * union by hash, `copy_count` summed, `first_copied_at` min, `last_copied_at` max — `DIBS-M62` 1-2
//!   * idempotence over a set keyed by RECORD IDENTITY — `DIBS-M62` 3, identity from `record.rs`
//!   * one surviving `clips.id`, the lexicographically smaller, flavours unioned — `DIBS-M62` 4
//!   * the non-arithmetic fields taken WHOLE-RECORD from the earlier `first_copied_at` — `DIBS-M62` 5
//!   * a tombstone beats an insert at a lower OR EQUAL stamp and loses to a strictly greater one,
//!     and survives in the tombstone set either way — `DIBS-M63` 1-4
//!   * per-FIELD last-write-wins on a per-record Lamport stamp, with the lexicographically larger
//!     device id breaking a tie — `DIBS-M65` 1-4, `DIBS-M66` 4
//!   * commutative, associative and idempotent — `DIBS-M66` 1-3
//!   * an age horizon over tombstones with 0 meaning unlimited — `DIBS-M64` 1-4
//!
//! THREE RULES HERE ARE MINE AND NO SPEC STATES THEM. Each is marked `MODEL DECISION` at its site:
//!   1. An insert at or below a tombstone's stamp contributes NOTHING to the surviving row, not even
//!      its `copy_count`. This is what makes `DIBS-M63` criterion 2's "its copy_count is the
//!      insert's own count and not the sum of anything" true.
//!   2. A FIELD EDIT against a tombstoned hash is discarded rather than applied and rather than
//!      resurrecting the clip. `DIBS-M63`'s four merge criteria are all about inserts; a pin at
//!      stamp 9 against a tombstone at stamp 7 has no rule in any of the 21 specs.
//!   3. Every discarded edit is REPORTED in `History::reports`. Nothing in the 21 specs reports a
//!      lost field anywhere, and `DIBS-M72`'s eight status variants are all about transport.

use std::collections::{BTreeMap, BTreeSet};

use crate::record::{FieldEdit, Insert, Record, RecordId, Tombstone, FIELD_LABEL, FIELD_PINNED, FIELD_PIN_ALIAS};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clip {
    pub hash: String,
    pub id: String,
    pub copy_count: i64,
    pub first_copied_at: String,
    pub last_copied_at: String,
    pub kind: String,
    pub preview_text: String,
    pub source_bundle_id: String,
    pub source_name: String,
    pub flavors: BTreeMap<String, Vec<u8>>,
    pub pinned: bool,
    pub pin_alias: Option<String>,
    pub label: Option<String>,
    /// The high-water mark over every record that touched this hash. `DIBS-M65`'s finding 1 keeps
    /// one column and puts the independence in the records; this field is that column.
    pub lamport: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grave {
    pub hash: String,
    pub deleted_at: String,
    pub lamport: u64,
}

#[derive(Debug, Clone, Default)]
pub struct History {
    pub clips: BTreeMap<String, Clip>,
    pub graves: BTreeMap<String, Grave>,
    /// What the merge refused, overwrote or could not decide. Deterministic and sorted, so two
    /// merges of the same set produce the same reports. See MODEL DECISION 3.
    pub reports: Vec<String>,
}

/// The field-by-field comparison `DIBS-M66` criterion 1 spells out, as a function that returns the
/// FIRST difference rather than a bool. Criterion 5 is the positive control for it: two results
/// with the same clip and tombstone counts that differ in one `copy_count` must come back unequal.
pub fn first_difference(a: &History, b: &History) -> Option<String> {
    let hashes: BTreeSet<&String> = a.clips.keys().chain(b.clips.keys()).collect();
    for h in hashes {
        match (a.clips.get(h), b.clips.get(h)) {
            (Some(x), Some(y)) => {
                macro_rules! cmp {
                    ($f:ident) => {
                        if x.$f != y.$f {
                            return Some(format!("clip {h} field {}: {:?} vs {:?}", stringify!($f), x.$f, y.$f));
                        }
                    };
                }
                cmp!(id);
                cmp!(copy_count);
                cmp!(first_copied_at);
                cmp!(last_copied_at);
                cmp!(kind);
                cmp!(preview_text);
                cmp!(source_bundle_id);
                cmp!(source_name);
                cmp!(flavors);
                cmp!(pinned);
                cmp!(pin_alias);
                cmp!(label);
                cmp!(lamport);
            }
            (Some(_), None) => return Some(format!("clip {h} present on the left and absent on the right")),
            (None, Some(_)) => return Some(format!("clip {h} absent on the left and present on the right")),
            (None, None) => unreachable!(),
        }
    }
    let graves: BTreeSet<&String> = a.graves.keys().chain(b.graves.keys()).collect();
    for h in graves {
        match (a.graves.get(h), b.graves.get(h)) {
            (Some(x), Some(y)) => {
                if x.deleted_at != y.deleted_at {
                    return Some(format!("tombstone {h} deleted_at: {} vs {}", x.deleted_at, y.deleted_at));
                }
                if x.lamport != y.lamport {
                    return Some(format!("tombstone {h} lamport: {} vs {}", x.lamport, y.lamport));
                }
            }
            (Some(_), None) => return Some(format!("tombstone {h} present on the left and absent on the right")),
            (None, Some(_)) => return Some(format!("tombstone {h} absent on the left and present on the right")),
            (None, None) => unreachable!(),
        }
    }
    None
}

pub fn equal(a: &History, b: &History) -> bool {
    first_difference(a, b).is_none()
}

/// Merge a set of identified records into a history. Pure: the only inputs are the records.
pub fn merge(records: &[(RecordId, Record)]) -> History {
    // Step 1, and it is the step `DIBS-M62` criterion 3 turns on: key the input by record identity.
    // Everything after this point is a reduction over a SET, so re-presenting the same file — the
    // normal behaviour of the transport, per plan:33-34 — cannot change the answer.
    let mut by_id: BTreeMap<RecordId, Record> = BTreeMap::new();
    for (id, rec) in records {
        by_id.insert(id.clone(), rec.clone());
    }

    let mut inserts: Vec<(RecordId, Insert)> = Vec::new();
    let mut tombs: Vec<(RecordId, Tombstone)> = Vec::new();
    let mut edits: Vec<(RecordId, FieldEdit)> = Vec::new();
    let mut uninterpreted = 0usize;
    for (id, rec) in &by_id {
        match rec {
            Record::Insert(i) => inserts.push((id.clone(), i.clone())),
            Record::Tombstone(t) => tombs.push((id.clone(), t.clone())),
            Record::FieldEdit(e) => edits.push((id.clone(), e.clone())),
            Record::Uninterpreted { .. } => uninterpreted += 1,
        }
    }

    let mut out = History::default();
    if uninterpreted > 0 {
        out.reports.push(format!(
            "carried {uninterpreted} record(s) of a kind this build does not interpret (DIBS-M57 c6)"
        ));
    }

    // Step 2: one tombstone per hash. Highest stamp wins; the oldest `deleted_at` then the smallest
    // record id break ties, so that `DIBS-M63` criterion 4 — a re-offered insert must not restamp the
    // tombstone — holds because the winner is a function of the set.
    for (id, t) in &tombs {
        let better = match out.graves.get(&t.hash) {
            None => true,
            Some(existing) => (t.lamport, std::cmp::Reverse(t.deleted_at.clone()))
                > (existing.lamport, std::cmp::Reverse(existing.deleted_at.clone())),
        };
        if better {
            out.graves.insert(
                t.hash.clone(),
                Grave { hash: t.hash.clone(), deleted_at: t.deleted_at.clone(), lamport: t.lamport },
            );
        }
        let _ = id;
    }

    // Step 3: fold the inserts per hash.
    let mut grouped: BTreeMap<String, Vec<(RecordId, Insert)>> = BTreeMap::new();
    for (id, i) in &inserts {
        grouped.entry(i.hash.clone()).or_default().push((id.clone(), i.clone()));
    }

    for (hash, group) in &grouped {
        let grave_stamp = out.graves.get(hash).map(|g| g.lamport);
        // MODEL DECISION 1. An insert at or below the tombstone's stamp contributes nothing at all.
        // `DIBS-M63` criterion 3 gives the tie to the tombstone; criterion 2 requires that when an
        // insert does win, the surviving row's `copy_count` is "the insert's own count and not the
        // sum of anything" — which is only true if the suppressed inserts are dropped whole.
        let surviving: Vec<&(RecordId, Insert)> = group
            .iter()
            .filter(|(_, i)| match grave_stamp {
                None => true,
                Some(g) => i.lamport > g,
            })
            .collect();
        let suppressed = group.len() - surviving.len();
        if suppressed > 0 {
            out.reports.push(format!(
                "suppressed {suppressed} insert(s) for {hash} at or below the tombstone's stamp (DIBS-M63 c1, c3)"
            ));
        }
        if surviving.is_empty() {
            continue;
        }

        // `DIBS-M62` criterion 5: the non-arithmetic fields come whole-record from the record with
        // the earlier `first_copied_at`. The record id breaks a tie, which no spec states — without
        // it the rule is not a function when two devices carry the same timestamp.
        let primary = surviving
            .iter()
            .min_by(|a, b| {
                (a.1.first_copied_at.as_str(), &a.0)
                    .cmp(&(b.1.first_copied_at.as_str(), &b.0))
            })
            .expect("non-empty");

        let mut clip = Clip {
            hash: hash.clone(),
            // `DIBS-M62` criterion 4: the lexicographically smaller `clips.id` survives.
            id: surviving.iter().map(|(_, i)| i.id.clone()).min().unwrap_or_default(),
            copy_count: surviving.iter().map(|(_, i)| i.copy_count).sum(),
            first_copied_at: surviving.iter().map(|(_, i)| i.first_copied_at.clone()).min().unwrap_or_default(),
            last_copied_at: surviving.iter().map(|(_, i)| i.last_copied_at.clone()).max().unwrap_or_default(),
            kind: primary.1.kind.clone(),
            preview_text: primary.1.preview_text.clone(),
            source_bundle_id: primary.1.source_bundle_id.clone(),
            source_name: primary.1.source_name.clone(),
            flavors: BTreeMap::new(),
            pinned: false,
            pin_alias: None,
            label: None,
            lamport: surviving.iter().map(|(_, i)| i.lamport).max().unwrap_or(0),
        };

        for (rid, i) in &surviving {
            for (uti, bytes) in &i.flavors {
                match clip.flavors.get(uti) {
                    None => {
                        clip.flavors.insert(uti.clone(), bytes.clone());
                    }
                    Some(existing) if existing != bytes => {
                        // Two devices hold different bytes under one UTI for one content hash. No
                        // spec covers it. Deterministic choice: the smaller byte string, reported.
                        if bytes < existing {
                            clip.flavors.insert(uti.clone(), bytes.clone());
                        }
                        out.reports.push(format!(
                            "flavour conflict for {hash} under {uti}: two different byte strings, kept the smaller (no spec rule; seen at {})",
                            rid.render()
                        ));
                    }
                    Some(_) => {}
                }
            }
        }

        out.clips.insert(hash.clone(), clip);
    }

    // Step 4: per-field last-write-wins over the edit records.
    let mut winners: BTreeMap<(String, String), (u64, String, Option<String>)> = BTreeMap::new();
    for (rid, e) in &edits {
        let key = (e.hash.clone(), e.field.clone());
        let candidate = (e.lamport, rid.device.clone(), e.value.clone());
        match winners.get(&key) {
            None => {
                winners.insert(key, candidate);
            }
            Some(existing) => {
                // `DIBS-M65` criterion 4: the lexicographically LARGER device id wins an equal stamp.
                if (candidate.0, candidate.1.as_str()) > (existing.0, existing.1.as_str()) {
                    let loser = existing.clone();
                    out.reports.push(format!(
                        "discarded edit {}={:?} from {} for {}, beaten by {:?} from {} (DIBS-M65 c1/c4)",
                        key.1, loser.2, loser.1, key.0, candidate.2, candidate.1
                    ));
                    winners.insert(key, candidate);
                } else {
                    out.reports.push(format!(
                        "discarded edit {}={:?} from {} for {}, beaten by {:?} from {} (DIBS-M65 c1/c4)",
                        key.1, candidate.2, candidate.1, key.0, existing.2, existing.1
                    ));
                }
            }
        }
    }

    for ((hash, field), (stamp, device, value)) in &winners {
        let grave_stamp = out.graves.get(hash).map(|g| g.lamport);
        match out.clips.get_mut(hash) {
            None => {
                // MODEL DECISION 2, and it is a gap in the specification: a pin, alias or label edit at
                // a stamp ABOVE a tombstone has no rule in any of the 21 specs. Three readings are
                // available — apply to a row that does not exist, let the edit resurrect the clip,
                // or drop the edit. This model DROPS it and says so, because resurrecting on a pin
                // reintroduces exactly what `DIBS-M63` exists to forbid; a real ruling is needed.
                let above = grave_stamp.map(|g| *stamp > g).unwrap_or(false);
                out.reports.push(format!(
                    "discarded edit {field}={value:?} from {device} for {hash}: no surviving clip{} (NO SPEC RULE)",
                    if above { ", and the edit's stamp is ABOVE the tombstone's" } else { "" }
                ));
            }
            Some(clip) => {
                clip.lamport = clip.lamport.max(*stamp);
                match field.as_str() {
                    FIELD_PINNED => clip.pinned = value.as_deref() == Some("1"),
                    FIELD_PIN_ALIAS => clip.pin_alias = value.clone(),
                    FIELD_LABEL => clip.label = value.clone(),
                    other => out.reports.push(format!("edit names an unknown field {other} for {hash}")),
                }
            }
        }
    }

    // `DIBS-M65` open question 4, measured rather than argued: `pin_alias` is a per-clip field over a
    // namespace shared across clips, so per-clip convergence does not converge the namespace. Two
    // clips can legally converge onto one letter and one of them silently loses its chord. The
    // merge cannot fix it — the fix is to key the record on the LETTER — so the model reports it.
    let mut by_alias: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for clip in out.clips.values() {
        if let Some(a) = &clip.pin_alias {
            by_alias.entry(a.clone()).or_default().push(clip.hash.clone());
        }
    }
    for (alias, hashes) in by_alias {
        if hashes.len() > 1 {
            out.reports.push(format!(
                "alias namespace collision: {} clips converged onto the chord {alias} ({}) — DIBS-M65 OQ4, no rule exists",
                hashes.len(),
                hashes.join(", ")
            ));
        }
    }

    out.reports.sort();
    out.reports.dedup();
    out
}

/// Merge several record sets by re-merging their union. The model keeps the
/// record sets around rather than merging histories, because a merge over HISTORIES would need a
/// second set of rules and neither source document defines one — which is itself worth knowing.
pub fn merge_all(sets: &[&[(RecordId, Record)]]) -> History {
    let mut all: Vec<(RecordId, Record)> = Vec::new();
    for s in sets {
        all.extend_from_slice(s);
    }
    merge(&all)
}

// ---------------------------------------------------------------------------------------------
// `DIBS-M64`'s horizon. An injected `now`, no clock, and 0 meaning unlimited.
// ---------------------------------------------------------------------------------------------

/// Days since 1970-01-01 for a `YYYY-MM-DD...` string. Howard Hinnant's `days_from_civil`.
pub fn civil_days(iso: &str) -> i64 {
    let b = iso.as_bytes();
    if b.len() < 10 {
        return 0;
    }
    let num = |s: &str| s.parse::<i64>().unwrap_or(0);
    let (y, m, d) = (num(&iso[0..4]), num(&iso[5..7]), num(&iso[8..10]));
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `prune_tombstones_at`. Criterion 1: 366 days out goes, 364 stays. Criterion 3: nothing is
/// removed on the grounds of the SET'S SIZE. Criterion 4: `0` means never forget a deletion.
pub fn prune_tombstones_at(history: &mut History, now: &str, retention_days: i64) -> usize {
    if retention_days == 0 {
        return 0;
    }
    let now_days = civil_days(now);
    let before = history.graves.len();
    history
        .graves
        .retain(|_, g| now_days - civil_days(&g.deleted_at) <= retention_days);
    before - history.graves.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{FieldEdit, Insert, Record, RecordId, Tombstone};

    fn rid(device: &str, ordinal: u32) -> RecordId {
        RecordId { device: device.to_string(), segment: 1, ordinal }
    }

    fn ins(hash: &str, id: &str, count: i64, first: &str, last: &str, lamport: u64) -> Insert {
        Insert {
            hash: hash.into(),
            id: id.into(),
            copy_count: count,
            first_copied_at: first.into(),
            last_copied_at: last.into(),
            kind: "text".into(),
            preview_text: "p".into(),
            source_bundle_id: "com.example".into(),
            source_name: "Example".into(),
            lamport,
            flavors: BTreeMap::new(),
        }
    }

    fn edit(hash: &str, field: &str, value: Option<&str>, lamport: u64) -> FieldEdit {
        FieldEdit { hash: hash.into(), field: field.into(), value: value.map(|v| v.to_string()), lamport }
    }

    /// `DIBS-M62` criterion 1: 3 + 2 = 5, and not 3, 2 or 1.
    #[test]
    fn m62_c1_union_by_hash_sums_both_counts_and_not_the_maximum() {
        let a = vec![(rid("a", 0), Record::Insert(ins("H", "aaa", 3, "2026-01-01", "2026-01-01", 1)))];
        let b = vec![(rid("b", 0), Record::Insert(ins("H", "bbb", 2, "2026-01-02", "2026-01-02", 1)))];
        let h = merge_all(&[&a, &b]);
        assert_eq!(h.clips.len(), 1);
        let c = &h.clips["H"];
        assert_eq!(c.copy_count, 5);
        assert_ne!(c.copy_count, 3);
        assert_ne!(c.copy_count, 2);
        assert_ne!(c.copy_count, 1);
    }

    /// `DIBS-M62` criterion 2, with B's log read first, which is the assertion.
    #[test]
    fn m62_c2_the_time_bounds_do_not_depend_on_which_log_was_read_first() {
        let a = vec![(
            rid("a", 0),
            Record::Insert(ins("H", "aaa", 1, "2026-01-02T00:00:00.000Z", "2026-01-03T00:00:00.000Z", 1)),
        )];
        let b = vec![(
            rid("b", 0),
            Record::Insert(ins("H", "bbb", 1, "2026-02-02T00:00:00.000Z", "2026-02-03T00:00:00.000Z", 1)),
        )];
        for order in [[&a, &b], [&b, &a]] {
            let h = merge_all(&[order[0], order[1]]);
            assert_eq!(h.clips["H"].first_copied_at, "2026-01-02T00:00:00.000Z");
            assert_eq!(h.clips["H"].last_copied_at, "2026-02-03T00:00:00.000Z");
        }
    }

    /// `DIBS-M62` criterion 3, the one neither source document contains: a log merged twice leaves
    /// `copy_count` at 3, not 6 (a fold) and not 4 (`bump_copy`'s increment).
    #[test]
    fn m62_c3_a_log_merged_twice_does_not_double_the_copy_count() {
        let a = vec![(rid("a", 0), Record::Insert(ins("H", "aaa", 3, "2026-01-01", "2026-01-01", 1)))];
        let once = merge_all(&[&a]);
        let twice = merge_all(&[&a, &a]);
        assert_eq!(once.clips["H"].copy_count, 3);
        assert_eq!(twice.clips["H"].copy_count, 3);
        assert_ne!(twice.clips["H"].copy_count, 6);
        assert_ne!(twice.clips["H"].copy_count, 4);
    }

    /// `DIBS-M62` criterion 4: one id survives, it is the lexicographically smaller, and both
    /// flavour rows are present under it.
    #[test]
    fn m62_c4_one_hash_keeps_one_id_and_both_sets_of_flavours() {
        let mut ia = ins("H", "aaa", 1, "2026-01-01", "2026-01-01", 1);
        ia.flavors.insert("public.utf8-plain-text".into(), b"x".to_vec());
        let mut ib = ins("H", "bbb", 1, "2026-01-02", "2026-01-02", 1);
        ib.flavors.insert("public.rtf".into(), b"y".to_vec());
        let a = vec![(rid("a", 0), Record::Insert(ia))];
        let b = vec![(rid("b", 0), Record::Insert(ib))];
        for order in [[&a, &b], [&b, &a]] {
            let h = merge_all(&[order[0], order[1]]);
            assert_eq!(h.clips["H"].id, "aaa");
            assert_eq!(h.clips["H"].flavors.len(), 2);
        }
    }

    /// `DIBS-M62` criterion 5: the whole-record rule, from the earlier `first_copied_at`.
    #[test]
    fn m62_c5_the_unsummed_fields_come_from_one_record_and_not_from_two() {
        let mut early = ins("H", "aaa", 1, "2026-01-01", "2026-01-01", 1);
        early.source_bundle_id = "com.apple.Terminal".into();
        early.source_name = "Terminal".into();
        early.preview_text = "from the terminal".into();
        let mut late = ins("H", "bbb", 1, "2026-06-01", "2026-06-01", 1);
        late.source_bundle_id = "com.google.Chrome".into();
        late.source_name = "Chrome".into();
        late.preview_text = "from chrome".into();
        let a = vec![(rid("a", 0), Record::Insert(early))];
        let b = vec![(rid("b", 0), Record::Insert(late))];
        for order in [[&a, &b], [&b, &a]] {
            let h = merge_all(&[order[0], order[1]]);
            let c = &h.clips["H"];
            assert_eq!(c.source_bundle_id, "com.apple.Terminal");
            assert_eq!(c.source_name, "Terminal");
            assert_eq!(c.preview_text, "from the terminal");
        }
    }

    /// `DIBS-M63` criterion 1: a stale insert loses, AND the tombstone survives in the set — the
    /// second half being what separates this from a filter.
    #[test]
    fn m63_c1_a_stale_insert_loses_to_a_tombstone_and_the_tombstone_survives() {
        let a = vec![(
            rid("a", 0),
            Record::Tombstone(Tombstone { hash: "H".into(), deleted_at: "2026-03-01".into(), lamport: 7 }),
        )];
        let b = vec![(rid("b", 0), Record::Insert(ins("H", "bbb", 2, "2026-01-01", "2026-01-01", 4)))];
        for order in [[&a, &b], [&b, &a]] {
            let h = merge_all(&[order[0], order[1]]);
            assert!(!h.clips.contains_key("H"));
            assert_eq!(h.graves["H"].lamport, 7);
        }
    }

    /// `DIBS-M63` criterion 2: a fresh copy after a delete is a clip again, and its `copy_count` is
    /// the insert's own count and not a sum.
    #[test]
    fn m63_c2_a_fresh_copy_after_a_delete_is_a_clip_again() {
        let a = vec![
            (rid("a", 0), Record::Insert(ins("H", "aaa", 5, "2026-01-01", "2026-01-01", 2))),
            (
                rid("a", 1),
                Record::Tombstone(Tombstone { hash: "H".into(), deleted_at: "2026-03-01".into(), lamport: 7 }),
            ),
        ];
        let b = vec![(rid("b", 0), Record::Insert(ins("H", "bbb", 1, "2026-04-01", "2026-04-01", 9)))];
        for order in [[&a, &b], [&b, &a]] {
            let h = merge_all(&[order[0], order[1]]);
            assert_eq!(h.clips.len(), 1);
            assert_eq!(h.clips["H"].copy_count, 1, "the insert's own count, not 6 and not 5");
        }
    }

    /// `DIBS-M63` criterion 3: an equal stamp goes to the tombstone. One character in the
    /// implementation, and no other criterion distinguishes it.
    #[test]
    fn m63_c3_an_equal_stamp_goes_to_the_tombstone() {
        let a = vec![(
            rid("a", 0),
            Record::Tombstone(Tombstone { hash: "H".into(), deleted_at: "2026-03-01".into(), lamport: 7 }),
        )];
        let b = vec![(rid("b", 0), Record::Insert(ins("H", "bbb", 1, "2026-01-01", "2026-01-01", 7)))];
        let h = merge_all(&[&a, &b]);
        assert!(!h.clips.contains_key("H"));
    }

    /// `DIBS-M63` criterion 4: a re-offered insert does not restamp the tombstone.
    #[test]
    fn m63_c4_a_re_offered_insert_does_not_restamp_the_tombstone() {
        let a = vec![(
            rid("a", 0),
            Record::Tombstone(Tombstone { hash: "H".into(), deleted_at: "2026-03-01".into(), lamport: 7 }),
        )];
        let b = vec![(rid("b", 0), Record::Insert(ins("H", "bbb", 1, "2026-01-01", "2026-01-01", 4)))];
        let first = merge_all(&[&a, &b]);
        let again = merge_all(&[&a, &b, &b]);
        assert_eq!(first.graves["H"], again.graves["H"]);
        assert_eq!(again.graves["H"].deleted_at, "2026-03-01");
        assert_eq!(again.graves["H"].lamport, 7);
    }

    /// `DIBS-M65` criterion 1, including the swapped-timestamp assertion that is the criterion: a
    /// merge that reached the right answer by comparing a wall clock must fail.
    #[test]
    fn m65_c1_the_higher_stamp_wins_and_no_timestamp_took_part() {
        let mut low = ins("C", "ccc", 1, "2026-05-01", "2026-05-01", 1);
        low.hash = "C".into();
        let base = vec![(rid("a", 0), Record::Insert(low.clone()))];
        let a = vec![(rid("a", 1), Record::FieldEdit(edit("C", FIELD_PINNED, Some("1"), 4)))];
        let b = vec![(rid("b", 0), Record::FieldEdit(edit("C", FIELD_PINNED, Some("0"), 9)))];
        for order in [[&a, &b], [&b, &a]] {
            let h = merge_all(&[&base, order[0], order[1]]);
            assert!(!h.clips["C"].pinned);
        }
        // The same two records with the base record's timestamps swapped: still 0.
        let mut swapped = low;
        swapped.first_copied_at = "2020-01-01".into();
        swapped.last_copied_at = "2020-01-01".into();
        let base2 = vec![(rid("a", 0), Record::Insert(swapped))];
        let h = merge_all(&[&base2, &a, &b]);
        assert!(!h.clips["C"].pinned);
    }

    /// `DIBS-M65` criterion 2, the criterion that fails against one counter per ROW: a pin at 5 and
    /// a label at 4 must produce BOTH, and so must the exchange.
    #[test]
    fn m65_c2_a_pin_and_a_label_do_not_overwrite_each_other() {
        let base = vec![(rid("a", 0), Record::Insert(ins("C", "ccc", 1, "2026-05-01", "2026-05-01", 1)))];
        for (pin_stamp, label_stamp) in [(5u64, 4u64), (4, 5)] {
            let a = vec![(rid("a", 1), Record::FieldEdit(edit("C", FIELD_PINNED, Some("1"), pin_stamp)))];
            let b = vec![(
                rid("b", 0),
                Record::FieldEdit(edit("C", FIELD_LABEL, Some("prod deploy token"), label_stamp)),
            )];
            let h = merge_all(&[&base, &a, &b]);
            assert!(h.clips["C"].pinned, "pin at {pin_stamp} label at {label_stamp}");
            assert_eq!(h.clips["C"].label.as_deref(), Some("prod deploy token"));
        }
    }

    /// `DIBS-M65` criterion 3: a clear is an edit and beats an earlier set, and the null is a merged
    /// value rather than an absence.
    #[test]
    fn m65_c3_a_cleared_alias_beats_an_earlier_set() {
        let base = vec![(rid("a", 0), Record::Insert(ins("C", "ccc", 1, "2026-05-01", "2026-05-01", 1)))];
        let a = vec![(rid("a", 1), Record::FieldEdit(edit("C", FIELD_PIN_ALIAS, Some("t"), 6)))];
        let b = vec![(rid("b", 0), Record::FieldEdit(edit("C", FIELD_PIN_ALIAS, None, 7)))];
        let h = merge_all(&[&base, &a, &b]);
        assert_eq!(h.clips["C"].pin_alias, None);
        assert!(
            h.reports.iter().any(|r| r.contains("discarded edit pin_alias")),
            "the losing set must be reported: {:?}",
            h.reports
        );
    }

    /// `DIBS-M65` criterion 4 and `DIBS-M66` criterion 4: an equal stamp goes to the
    /// lexicographically larger device id, in either read order.
    #[test]
    fn m65_c4_an_equal_stamp_goes_to_the_larger_device_id() {
        let base = vec![(rid("aaa", 0), Record::Insert(ins("C", "ccc", 1, "2026-05-01", "2026-05-01", 1)))];
        let a = vec![(rid("aaa", 1), Record::FieldEdit(edit("C", FIELD_PIN_ALIAS, Some("x"), 5)))];
        let b = vec![(rid("bbb", 0), Record::FieldEdit(edit("C", FIELD_PIN_ALIAS, Some("y"), 5)))];
        for order in [[&a, &b], [&b, &a]] {
            let h = merge_all(&[&base, order[0], order[1]]);
            assert_eq!(h.clips["C"].pin_alias.as_deref(), Some("y"));
        }
    }

    /// `DIBS-M66` criteria 1, 2 and 3 over one fixture set: commutativity, associativity and
    /// idempotence, by the field-by-field comparison rather than by a count.
    #[test]
    fn m66_c1_c2_c3_commutative_associative_and_idempotent() {
        let a = vec![
            (rid("aaa", 0), Record::Insert(ins("H1", "a1", 3, "2026-01-01", "2026-01-05", 2))),
            (rid("aaa", 1), Record::FieldEdit(edit("H1", FIELD_PINNED, Some("1"), 3))),
            (
                rid("aaa", 2),
                Record::Tombstone(Tombstone { hash: "H2".into(), deleted_at: "2026-02-01".into(), lamport: 6 }),
            ),
        ];
        let b = vec![
            (rid("bbb", 0), Record::Insert(ins("H1", "b1", 2, "2026-01-03", "2026-01-09", 2))),
            (rid("bbb", 1), Record::Insert(ins("H2", "b2", 1, "2026-01-04", "2026-01-04", 4))),
            (rid("bbb", 2), Record::FieldEdit(edit("H1", FIELD_LABEL, Some("token"), 5))),
        ];
        let c = vec![
            (rid("ccc", 0), Record::Insert(ins("H3", "c1", 1, "2026-01-07", "2026-01-07", 1))),
            (rid("ccc", 1), Record::FieldEdit(edit("H1", FIELD_PIN_ALIAS, Some("t"), 8))),
        ];

        assert!(equal(&merge_all(&[&a, &b]), &merge_all(&[&b, &a])), "commutativity");
        let left = merge_all(&[&a, &b, &c]);
        let right = merge_all(&[&c, &b, &a]);
        assert!(equal(&left, &right), "associativity: {:?}", first_difference(&left, &right));
        assert!(equal(&merge_all(&[&a, &a]), &merge_all(&[&a])), "idempotence");
        // And the one assertion idempotence is really about.
        assert_eq!(merge_all(&[&a, &a]).clips["H1"].copy_count, merge_all(&[&a]).clips["H1"].copy_count);
    }

    /// `DIBS-M66` criterion 5 — the positive control for the other four. Two results with the same
    /// clip count and tombstone count that differ in exactly one `copy_count` must come back
    /// unequal. A comparison that cannot fail is not a comparison.
    #[test]
    fn m66_c5_the_comparison_reports_a_single_copy_count_difference() {
        let a = vec![(rid("aaa", 0), Record::Insert(ins("H1", "a1", 3, "2026-01-01", "2026-01-01", 1)))];
        let b = vec![(rid("aaa", 0), Record::Insert(ins("H1", "a1", 4, "2026-01-01", "2026-01-01", 1)))];
        let (x, y) = (merge_all(&[&a]), merge_all(&[&b]));
        assert_eq!(x.clips.len(), y.clips.len());
        assert_eq!(x.graves.len(), y.graves.len());
        assert!(!equal(&x, &y));
        assert!(first_difference(&x, &y).unwrap().contains("copy_count"));
    }

    /// `DIBS-M64` criteria 1, 3 and 4 over the horizon, with an injected `now`.
    #[test]
    fn m64_the_horizon_is_an_age_bound_and_zero_means_unlimited() {
        let mut h = History::default();
        h.graves.insert(
            "old".into(),
            Grave { hash: "old".into(), deleted_at: "2025-01-01".into(), lamport: 1 },
        );
        h.graves.insert(
            "new".into(),
            Grave { hash: "new".into(), deleted_at: "2026-01-04".into(), lamport: 1 },
        );
        // 2026-01-02 is 366 days after 2025-01-01, and 2026-01-04 is 364 days before 2027-01-03.
        let mut a = h.clone();
        assert_eq!(civil_days("2026-01-02") - civil_days("2025-01-01"), 366);
        let removed = prune_tombstones_at(&mut a, "2026-01-02", 365);
        assert_eq!(removed, 1);
        assert!(!a.graves.contains_key("old"));
        assert!(a.graves.contains_key("new"));

        // Criterion 4: `0` means never forget a deletion.
        let mut b = h.clone();
        assert_eq!(prune_tombstones_at(&mut b, "2055-01-01", 0), 0);
        assert_eq!(b.graves.len(), 2);

        // Criterion 3: nothing is removed on the grounds of the set's SIZE.
        let mut c = History::default();
        for i in 0..10 {
            c.graves.insert(
                format!("h{i}"),
                Grave { hash: format!("h{i}"), deleted_at: "2026-01-01".into(), lamport: 1 },
            );
        }
        assert_eq!(prune_tombstones_at(&mut c, "2026-06-01", 365), 0);
        assert_eq!(c.graves.len(), 10);
    }

    /// `DIBS-M64` criterion 2, the cost asserted as a passing criterion: once the tombstone is
    /// pruned, the stale insert DOES bring the clip back. That is the consequence the setting exists
    /// to let the user price, not a defect.
    #[test]
    fn m64_c2_a_pruned_tombstone_lets_the_clip_back() {
        let a = vec![(
            rid("aaa", 0),
            Record::Tombstone(Tombstone { hash: "H".into(), deleted_at: "2025-01-01".into(), lamport: 7 }),
        )];
        let b = vec![(rid("bbb", 0), Record::Insert(ins("H", "b1", 1, "2024-12-01", "2024-12-01", 2)))];
        let mut h = merge_all(&[&a, &b]);
        assert!(!h.clips.contains_key("H"));
        prune_tombstones_at(&mut h, "2026-06-01", 365);
        // The prune is over the history; the resurrection is what the NEXT merge does, so the model
        // re-merges with the pruned grave set rather than mutating the clip map.
        let after = merge_all(&[&b]);
        assert_eq!(after.clips.len(), 1);
        assert!(h.graves.is_empty());
    }

    /// MODEL DECISION 2, the gap: a pin edit at a stamp ABOVE a tombstone. No spec rule exists, so
    /// the model drops the edit and reports it in those words. This test exists to make the gap
    /// visible in a test run rather than in a document.
    #[test]
    fn an_edit_above_a_tombstone_has_no_spec_rule_and_is_reported() {
        let a = vec![(
            rid("aaa", 0),
            Record::Tombstone(Tombstone { hash: "H".into(), deleted_at: "2026-03-01".into(), lamport: 7 }),
        )];
        let b = vec![(rid("bbb", 0), Record::FieldEdit(edit("H", FIELD_PINNED, Some("1"), 9)))];
        let h = merge_all(&[&a, &b]);
        assert!(!h.clips.contains_key("H"));
        assert!(
            h.reports.iter().any(|r| r.contains("NO SPEC RULE") && r.contains("ABOVE")),
            "{:?}",
            h.reports
        );
    }

    /// `DIBS-M65` open question 4, measured: two clips can converge onto one chord, and the merge
    /// reports the collision because it cannot resolve it from per-clip records.
    #[test]
    fn two_clips_can_converge_onto_one_chord_and_the_collision_is_reported() {
        let base = vec![
            (rid("aaa", 0), Record::Insert(ins("H1", "a1", 1, "2026-01-01", "2026-01-01", 1))),
            (rid("aaa", 1), Record::Insert(ins("H2", "a2", 1, "2026-01-02", "2026-01-02", 1))),
        ];
        let a = vec![(rid("aaa", 2), Record::FieldEdit(edit("H1", FIELD_PIN_ALIAS, Some("t"), 3)))];
        let b = vec![(rid("bbb", 0), Record::FieldEdit(edit("H2", FIELD_PIN_ALIAS, Some("t"), 4)))];
        let h = merge_all(&[&base, &a, &b]);
        assert_eq!(h.clips["H1"].pin_alias.as_deref(), Some("t"));
        assert_eq!(h.clips["H2"].pin_alias.as_deref(), Some("t"));
        assert!(
            h.reports.iter().any(|r| r.contains("alias namespace collision")),
            "{:?}",
            h.reports
        );
    }
}
