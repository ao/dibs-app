//! THE DIVERGE-AND-CONVERGE EXPERIMENT.
//!
//! Three "devices", each a separate process in a separate container, over one shared volume. Each
//! writes ONLY into its own `devices/<id>/` prefix. A fourth process — the observer, which wrote
//! nothing — reads the whole Nest and asserts. The observer is a separate process on purpose:
//! `docs/superpowers/plans/2026-09-16-dibs-m4-sync.md:158-159` requires the gate's assertions to
//! come from a third process that wrote none of it, and the M0 lesson at `:44-48` is what happens
//! when they do not.
//!
//! WHAT THIS IS NOT. There is no sync code in Dibs — 21 specs, all `missing`, zero lines. This
//! experiment therefore tests the TEST APPROACH against an executable model of the design, not the
//! product. A green run here says "this is how the real merge can be tested, and these cases are
//! reachable without a GUI and without macOS". It does not say sync works.
//!
//! THE CASES, in the order the brief asks for them:
//!   (a) the same clip renamed on both devices         -> `h-renamed`
//!   (b) pinned on one and deleted on the other        -> `h-pin-del` (delete later) and
//!                                                        `h-del-pin` (pin later, NO SPEC RULE)
//!   (c) identical bytes copied on both                -> `h-both`
//!   (d) a half-written file read by the other device   -> `h-tail`
//!   (e) a device that rejoins stale                    -> device C, `h-c-stale` and `h-c-only`
//! Plus three the brief does not ask for and the specs do: a delete then a re-copy (`h-restore`),
//! two clips converging onto one chord (`DIBS-M65` OQ4), and a secret clip's record carrying no
//! flavour bytes (`DIBS-496` criterion 6).

use std::collections::BTreeMap;
use std::path::Path;

use crate::framing::{frame, KIND_CLIP, KIND_FIELD_EDIT, KIND_TOMBSTONE};
use crate::merge::{equal, first_difference, merge, merge_all, prune_tombstones_at, History};
use crate::nest::{append, blob_key, publish_blob, pull, seal_segment, BlobWrite};
use crate::record::{
    encode_field_edit, encode_insert, encode_tombstone, FieldEdit, Insert, Tombstone, FIELD_LABEL,
    FIELD_PINNED, FIELD_PIN_ALIAS,
};

fn clip(hash: &str, id: &str, count: i64, first: &str, last: &str, lamport: u64, text: &str) -> Insert {
    let mut flavors = BTreeMap::new();
    flavors.insert("public.utf8-plain-text".to_string(), text.as_bytes().to_vec());
    Insert {
        hash: hash.to_string(),
        id: id.to_string(),
        copy_count: count,
        first_copied_at: first.to_string(),
        last_copied_at: last.to_string(),
        kind: "text".to_string(),
        preview_text: text.chars().take(40).collect(),
        source_bundle_id: "com.apple.Terminal".to_string(),
        source_name: "Terminal".to_string(),
        lamport,
        flavors,
    }
}

/// The record `DIBS-496` criterion 6 describes: a secret clip contributes a ROW and zero bytes of
/// `clip_flavors`, and its preview field equals the clip's NAME. Note that the row still travels —
/// "a secret clip contributes nothing" is not what any document says, and whether the row should
/// travel at all is `DIBS-496` OQ3 and `DIBS-M60` OQ3, both open.
fn secret_clip(hash: &str, id: &str, name: &str, lamport: u64) -> Insert {
    Insert {
        hash: hash.to_string(),
        id: id.to_string(),
        copy_count: 1,
        first_copied_at: "2026-09-01T00:00:00.000Z".to_string(),
        last_copied_at: "2026-09-01T00:00:00.000Z".to_string(),
        kind: "text".to_string(),
        preview_text: name.to_string(),
        source_bundle_id: "com.apple.Terminal".to_string(),
        source_name: "Terminal".to_string(),
        lamport,
        flavors: BTreeMap::new(),
    }
}

fn tomb(hash: &str, deleted_at: &str, lamport: u64) -> Tombstone {
    Tombstone { hash: hash.to_string(), deleted_at: deleted_at.to_string(), lamport }
}

fn edit(hash: &str, field: &str, value: Option<&str>, lamport: u64) -> FieldEdit {
    FieldEdit {
        hash: hash.to_string(),
        field: field.to_string(),
        value: value.map(|v| v.to_string()),
        lamport,
    }
}

/// The record that is deliberately left half-written at the end of device A's phase-1 segment.
/// Computed by a function so that phase 2 can append exactly the bytes phase 1 withheld.
fn tail_record_bytes() -> Vec<u8> {
    let insert = clip(
        "h-tail",
        "aaa-tail",
        1,
        "2026-10-08T09:00:00.000Z",
        "2026-10-08T09:00:00.000Z",
        3,
        "the record that was still arriving",
    );
    frame(KIND_CLIP, &encode_insert(&insert))
}

fn tail_cut() -> usize {
    let n = tail_record_bytes().len();
    (n * 6) / 10
}

/// What each device writes. Every byte goes into that device's own prefix; nothing any device
/// writes can land on a path another device writes, which is `DIBS-M56`'s property and the half of
/// the user's question that the design actually answers.
pub fn device_script(nest: &Path, device: &str, role: &str, phase: u32) -> Result<(), String> {
    let mut recs: Vec<Vec<u8>> = Vec::new();
    match (role, phase) {
        ("a", 1) => {
            // (c) identical bytes copied on both machines, A's side.
            recs.push(frame(KIND_CLIP, &encode_insert(&clip(
                "h-both", "aaa-both", 3,
                "2026-10-01T08:00:00.000Z", "2026-10-02T08:00:00.000Z", 2,
                "deploy --prod",
            ))));
            // (a) the same clip renamed on both machines, A's side: the earlier name.
            recs.push(frame(KIND_CLIP, &encode_insert(&clip(
                "h-renamed", "aaa-renamed", 1,
                "2026-10-01T09:00:00.000Z", "2026-10-01T09:00:00.000Z", 2,
                "ghp_exampletoken",
            ))));
            recs.push(frame(KIND_FIELD_EDIT, &encode_field_edit(&edit("h-renamed", FIELD_LABEL, Some("desktop name"), 5))));
            // (b) pinned here, deleted on B at a HIGHER stamp. The pin loses, which is right.
            recs.push(frame(KIND_CLIP, &encode_insert(&clip(
                "h-pin-del", "aaa-pindel", 1,
                "2026-10-01T10:00:00.000Z", "2026-10-01T10:00:00.000Z", 2,
                "pinned here, deleted there",
            ))));
            recs.push(frame(KIND_FIELD_EDIT, &encode_field_edit(&edit("h-pin-del", FIELD_PINNED, Some("1"), 4))));
            // (b), the other direction: deleted on B at 7, pinned here at 9. NO SPEC RULE.
            recs.push(frame(KIND_CLIP, &encode_insert(&clip(
                "h-del-pin", "aaa-delpin", 1,
                "2026-10-01T11:00:00.000Z", "2026-10-01T11:00:00.000Z", 2,
                "deleted there, pinned here afterwards",
            ))));
            recs.push(frame(KIND_FIELD_EDIT, &encode_field_edit(&edit("h-del-pin", FIELD_PINNED, Some("1"), 9))));
            // A delete that A itself made, which B then re-copies at a higher stamp.
            recs.push(frame(KIND_CLIP, &encode_insert(&clip(
                "h-restore", "aaa-restore", 4,
                "2026-10-01T12:00:00.000Z", "2026-10-01T12:00:00.000Z", 2,
                "copied again after a delete",
            ))));
            recs.push(frame(KIND_TOMBSTONE, &encode_tombstone(&tomb("h-restore", "2026-10-03T12:00:00.000Z", 7))));
            // The hash device C will re-offer from a month ago.
            recs.push(frame(KIND_CLIP, &encode_insert(&clip(
                "h-c-stale", "aaa-cstale", 1,
                "2026-09-01T12:00:00.000Z", "2026-09-01T12:00:00.000Z", 2,
                "deleted here while C was in a drawer",
            ))));
            recs.push(frame(KIND_TOMBSTONE, &encode_tombstone(&tomb("h-c-stale", "2026-10-04T12:00:00.000Z", 7))));
            // A secret clip: a row, a name, and zero flavour bytes.
            recs.push(frame(KIND_CLIP, &encode_insert(&secret_clip("h-secret", "aaa-secret", "work ssh key", 2))));
            // One chord, claimed here at stamp 3 and on B at stamp 4 for a DIFFERENT clip.
            recs.push(frame(KIND_FIELD_EDIT, &encode_field_edit(&edit("h-both", FIELD_PIN_ALIAS, Some("t"), 3))));
            // A record kind from a device of the future, which must be carried and not dropped.
            recs.push(frame(42, b"a kind this build does not interpret"));
        }
        ("b", 1) => {
            recs.push(frame(KIND_CLIP, &encode_insert(&clip(
                "h-both", "bbb-both", 2,
                "2026-10-03T08:00:00.000Z", "2026-10-04T08:00:00.000Z", 2,
                "deploy --prod",
            ))));
            recs.push(frame(KIND_CLIP, &encode_insert(&clip(
                "h-renamed", "bbb-renamed", 1,
                "2026-10-03T09:00:00.000Z", "2026-10-03T09:00:00.000Z", 2,
                "ghp_exampletoken",
            ))));
            // (a) the later rename. Higher stamp, so this name is the one that survives.
            recs.push(frame(KIND_FIELD_EDIT, &encode_field_edit(&edit("h-renamed", FIELD_LABEL, Some("laptop name"), 7))));
            recs.push(frame(KIND_TOMBSTONE, &encode_tombstone(&tomb("h-pin-del", "2026-10-05T10:00:00.000Z", 7))));
            recs.push(frame(KIND_TOMBSTONE, &encode_tombstone(&tomb("h-del-pin", "2026-10-05T11:00:00.000Z", 7))));
            // The re-copy that outranks A's tombstone.
            recs.push(frame(KIND_CLIP, &encode_insert(&clip(
                "h-restore", "bbb-restore", 1,
                "2026-10-06T12:00:00.000Z", "2026-10-06T12:00:00.000Z", 9,
                "copied again after a delete",
            ))));
            // B's own clip, which A never saw.
            recs.push(frame(KIND_CLIP, &encode_insert(&clip(
                "h-b-only", "bbb-only", 1,
                "2026-10-06T13:00:00.000Z", "2026-10-06T13:00:00.000Z", 2,
                "only ever copied on the laptop",
            ))));
            // The same chord, on a different clip, at a higher stamp.
            recs.push(frame(KIND_FIELD_EDIT, &encode_field_edit(&edit("h-renamed", FIELD_PIN_ALIAS, Some("t"), 4))));
        }
        // Device C has been in a drawer for a month. Its stamps are low, which is exactly why a
        // wall clock cannot order these and a Lamport stamp can.
        ("c", 2) => {
            recs.push(frame(KIND_CLIP, &encode_insert(&clip(
                "h-c-stale", "ccc-stale", 1,
                "2026-09-01T12:00:00.000Z", "2026-09-01T12:00:00.000Z", 2,
                "deleted here while C was in a drawer",
            ))));
            recs.push(frame(KIND_CLIP, &encode_insert(&clip(
                "h-c-only", "ccc-only", 1,
                "2026-09-02T12:00:00.000Z", "2026-09-02T12:00:00.000Z", 2,
                "copied on the mac mini a month ago",
            ))));
        }
        ("a", 2) | ("b", 2) | ("c", 1) => {}
        (r, p) => return Err(format!("no script for role {r} phase {p}")),
    }

    let mut blob: Vec<u8> = Vec::new();
    for r in &recs {
        blob.extend_from_slice(r);
    }

    if role == "a" && phase == 1 {
        // (d) THE HALF-WRITTEN FILE. Everything above, then 60% of one more record, left on disk
        // for another process to read. This is the state the format exists to survive.
        blob.extend_from_slice(&tail_record_bytes()[..tail_cut()]);
        append(nest, device, 1, &blob, None)?;
    } else if role == "a" && phase == 2 {
        // The rest of that record arrives.
        append(nest, device, 1, &tail_record_bytes()[tail_cut()..], None)?;
    } else if !blob.is_empty() {
        append(nest, device, 1, &blob, None)?;
        if role == "b" {
            // Device B is finished with this segment, so it seals it. A is not, and does not. The
            // observer then sees one sealed segment and one open one, which is the completeness
            // signal `framing.rs` proposes, exercised end to end by two separate processes.
            seal_segment(nest, device, 1)?;
        }
    }

    // `blobs/` is the one prefix besides `meta/` that ANY device writes, and `DIBS-M56` criterion 3
    // is about what the second writer does. Both devices offer the same content under the same
    // opaque name; the second write must be skipped, and a DIFFERENT byte string under the same
    // name must be refused rather than performed.
    if phase == 1 && (role == "a" || role == "b") {
        let key = blob_key("opaque-content-name-stands-in-for-an-hmac");
        match publish_blob(nest, device, &key, b"the same twelve-kilobyte screenshot, pretend") {
            Ok(BlobWrite::Written) => println!("BLOB {device} wrote {key}"),
            Ok(BlobWrite::SkippedIdentical) => {
                println!("BLOB {device} skipped {key}: it already holds these bytes (DIBS-M56 c3)")
            }
            Err(e) => println!("BLOB {device} {e}"),
        }
        if role == "b" {
            match publish_blob(nest, device, &key, b"different bytes under a content-derived name") {
                Ok(w) => println!("BLOB {device} UNEXPECTEDLY {w:?} different bytes under the same name"),
                Err(e) => println!("BLOB {device} refused as required: {e}"),
            }
        }
    }
    Ok(())
}

struct Checks {
    pass: usize,
    fail: usize,
}

impl Checks {
    fn new() -> Self {
        Checks { pass: 0, fail: 0 }
    }
    fn eq<T: std::fmt::Debug + PartialEq>(&mut self, name: &str, actual: T, expected: T) {
        if actual == expected {
            self.pass += 1;
            println!("ASSERT PASS  {name}  = {actual:?}");
        } else {
            self.fail += 1;
            println!("ASSERT FAIL  {name}  expected {expected:?} got {actual:?}");
        }
    }
    fn ok(&mut self, name: &str, cond: bool, detail: &str) {
        if cond {
            self.pass += 1;
            println!("ASSERT PASS  {name}  ({detail})");
        } else {
            self.fail += 1;
            println!("ASSERT FAIL  {name}  ({detail})");
        }
    }
}

fn reversed<T: Clone>(v: &[T]) -> Vec<T> {
    let mut out = v.to_vec();
    out.reverse();
    out
}

/// A deterministic interleave that is neither forward nor reverse: every third record first. The
/// point is to exercise `DIBS-M66` associativity over records that really came off a filesystem,
/// rather than over a constructed list.
fn interleaved<T: Clone>(v: &[T]) -> Vec<T> {
    let mut out = Vec::with_capacity(v.len());
    for step in [3usize, 1] {
        for (i, item) in v.iter().enumerate() {
            if (i % 3 == 0) == (step == 3) {
                out.push(item.clone());
            }
        }
    }
    out
}

/// The observer. Reads the whole Nest from a process that wrote none of it, merges, and asserts.
pub fn observe(nest: &Path, phase: u32) -> i32 {
    let mut resume: BTreeMap<String, u32> = BTreeMap::new();
    let p = pull(nest, &mut resume);
    let mut c = Checks::new();

    println!("--- segments read, from the observer which wrote nothing ---");
    for note in &p.notes {
        println!("    {note}");
    }

    let history: History = merge(&p.records);
    println!("--- merged history: {} clip(s), {} tombstone(s) ---", history.clips.len(), history.graves.len());
    for (hash, clip) in &history.clips {
        println!(
            "    {hash}  id={} count={} first={} last={} pinned={} alias={:?} label={:?} flavours={} lamport={}",
            clip.id, clip.copy_count, clip.first_copied_at, clip.last_copied_at, clip.pinned,
            clip.pin_alias, clip.label, clip.flavors.len(), clip.lamport
        );
    }
    for (hash, g) in &history.graves {
        println!("    TOMBSTONE {hash}  deleted_at={} lamport={}", g.deleted_at, g.lamport);
    }
    println!("--- what the merge reports it refused, overwrote or could not decide ---");
    for r in &history.reports {
        println!("    {r}");
    }

    // ---- the four assertions the plan's own gate makes (plan:24-27), from a third process ----
    c.ok(
        "gate.1 every clip captured on either device is present",
        ["h-both", "h-renamed", "h-b-only"].iter().all(|h| history.clips.contains_key(*h)),
        "h-both, h-renamed and h-b-only are all in the merged history",
    );
    c.eq("gate.2 no clip appears twice (one row for h-both)", history.clips.values().filter(|x| x.hash == "h-both").count(), 1);
    c.eq("gate.3 copy_count for a clip copied on both equals the sum (3+2)", history.clips["h-both"].copy_count, 5);
    c.ok(
        "gate.4 the archive is readable after a half-written record",
        p.notes.iter().any(|n| n.starts_with("NOT-ARRIVED-YET")) || phase == 2,
        "a truncated tail is reported as not-arrived rather than as damage",
    );
    c.eq("gate.* nothing is reported DAMAGED", p.notes.iter().filter(|n| n.starts_with("DAMAGED")).count(), 0);

    // ---- (c) identical bytes copied on both ----
    c.eq("c.id  one hash keeps the lexicographically smaller clips.id", history.clips["h-both"].id.clone(), "aaa-both".to_string());
    c.eq("c.first first_copied_at is the minimum", history.clips["h-both"].first_copied_at.clone(), "2026-10-01T08:00:00.000Z".to_string());
    c.eq("c.last  last_copied_at is the maximum", history.clips["h-both"].last_copied_at.clone(), "2026-10-04T08:00:00.000Z".to_string());

    // ---- (a) the same clip renamed on both ----
    c.eq("a.label the higher Lamport stamp wins the name", history.clips["h-renamed"].label.clone(), Some("laptop name".to_string()));
    c.ok(
        "a.report the losing name is REPORTED rather than silently dropped",
        history.reports.iter().any(|r| r.contains("desktop name")),
        "nothing in the 21 specs reports a lost field; this model does",
    );

    // ---- (b) pinned on one, deleted on the other ----
    c.ok("b.1 the later delete wins over the earlier pin", !history.clips.contains_key("h-pin-del"), "h-pin-del is absent");
    c.eq("b.1 and the tombstone survives in the set", history.graves.contains_key("h-pin-del"), true);
    c.ok("b.2 a pin ABOVE a tombstone does not resurrect the clip", !history.clips.contains_key("h-del-pin"), "h-del-pin is absent");
    c.ok(
        "b.2 and the model says in so many words that no spec rule covers it",
        history.reports.iter().any(|r| r.contains("NO SPEC RULE") && r.contains("h-del-pin")),
        "DIBS-M63's four merge criteria are all about inserts",
    );

    // ---- a delete followed by a re-copy ----
    c.ok("restore a fresh copy after a delete is a clip again", history.clips.contains_key("h-restore"), "h-restore is present");
    c.eq("restore its copy_count is the insert's own count and not a sum", history.clips["h-restore"].copy_count, 1);

    // ---- DIBS-M65 OQ4: one chord, two clips ----
    c.ok(
        "alias two clips converge onto one chord and the collision is reported",
        history.reports.iter().any(|r| r.contains("alias namespace collision")),
        "per-clip convergence does not converge a namespace shared across clips",
    );

    // ---- DIBS-496 criterion 6: a secret clip's record ----
    c.eq("secret the record carries 0 bytes of clip_flavors", history.clips["h-secret"].flavors.len(), 0);
    c.eq("secret the preview field equals the clip's name", history.clips["h-secret"].preview_text.clone(), "work ssh key".to_string());

    // ---- DIBS-M57 criterion 6: a record kind from the future ----
    c.ok(
        "future a record of an uninterpreted kind is carried, not dropped",
        history.reports.iter().any(|r| r.contains("does not interpret")),
        "a newer device will write a sixth kind",
    );

    // ---- DIBS-M66: the laws, over records that came off a real shared filesystem ----
    let forward = merge(&p.records);
    let backward = merge(&reversed(&p.records));
    let mixed = merge(&interleaved(&p.records));
    let mut doubled = p.records.clone();
    doubled.extend_from_slice(&p.records);
    let twice = merge(&doubled);
    // A PARTIAL PULL, which is what associativity is for: merge the first half of what arrived, then
    // the rest, and land where a single pull lands. `DIBS-M67`'s resume point exists to let a device
    // do exactly this.
    let (left, right) = p.records.split_at(p.records.len() / 2);
    let in_two_goes = merge_all(&[left, right]);
    c.ok("M66.2 a partial pull then the rest lands where one pull lands", equal(&forward, &in_two_goes), &format!("{:?}", first_difference(&forward, &in_two_goes)));
    c.ok("M66.1 commutative: reading the logs in the other order changes nothing", equal(&forward, &backward), &format!("{:?}", first_difference(&forward, &backward)));
    c.ok("M66.2 associative: an interleaved read changes nothing", equal(&forward, &mixed), &format!("{:?}", first_difference(&forward, &mixed)));
    c.ok("M66.3 idempotent: a re-presented file changes nothing", equal(&forward, &twice), &format!("{:?}", first_difference(&forward, &twice)));
    c.ok(
        "M66.5 POSITIVE CONTROL: the comparison can fail",
        {
            let mut bent = forward.clone();
            if let Some(x) = bent.clips.get_mut("h-both") {
                x.copy_count += 1;
            }
            !equal(&forward, &bent) && first_difference(&forward, &bent).unwrap_or_default().contains("copy_count")
        },
        "one copy_count changed by one must come back unequal, or the four laws above mean nothing",
    );

    // ---- (d) the half-written record, and (e) the stale rejoiner ----
    if phase == 1 {
        c.ok("d.1 the half-written record is NOT in the history", !history.clips.contains_key("h-tail"), "only whole verified records replay");
        c.ok(
            "d.2 its segment is reported as not-arrived-yet rather than damaged",
            p.notes.iter().any(|n| n.starts_with("NOT-ARRIVED-YET")),
            "a truncated tail means the rest has not arrived",
        );
        c.eq("e.0 two devices are present in the Nest and C has not joined yet", p.devices_seen.len(), 2);
    } else {
        c.ok("d.3 once the rest arrives, the record replays", history.clips.contains_key("h-tail"), "h-tail is present in phase 2");
        c.eq("d.4 and the segment now reads clean", p.notes.iter().filter(|n| n.starts_with("NOT-ARRIVED-YET")).count(), 0);
        c.eq("e.1 the stale device's re-offered insert stays deleted", history.clips.contains_key("h-c-stale"), false);
        c.ok("e.2 and its own clip arrives", history.clips.contains_key("h-c-only"), "h-c-only is present");
        c.eq("e.3 three devices are present in the Nest", p.devices_seen.len(), 3);

        c.ok(
            "seal one segment is sealed and another is open, from a third process",
            p.notes.iter().any(|n| n.contains("sealed=true")) && p.notes.iter().any(|n| n.contains("sealed=false")),
            "the completeness signal this harness proposes, exercised by separate processes",
        );

        // `DIBS-M64`'s horizon, with an INJECTED now rather than a clock — which is why no container
        // clock had to be moved for it. Moving a container's clock is unsafe anyway: it is not
        // namespaced (see the README).
        let mut pruned_at_365 = history.clone();
        let removed = prune_tombstones_at(&mut pruned_at_365, "2027-10-08T00:00:00.000Z", 365);
        println!(
            "HORIZON now=2027-10-08 retentionDays=365 -> pruned {removed} tombstone(s), {} left",
            pruned_at_365.graves.len()
        );
        c.ok("M64.1 a tombstone past the horizon is pruned", removed > 0, "an age bound, not a count bound");
        let mut never = history.clone();
        c.eq("M64.4 retentionDays=0 means never forget a deletion", prune_tombstones_at(&mut never, "2055-01-01T00:00:00.000Z", 0), 0);
        println!(
            "    AND THE COST, which DIBS-M64 c2 asserts as a PASSING criterion: once a tombstone is pruned,"
        );
        println!(
            "    a stale peer's insert for that hash DOES bring the clip back. That is the consequence the"
        );
        println!("    setting exists to let the user price, and it is not a defect.");

        // DIBS-M67: a second pull reads only what arrived since the first, and changes nothing.
        let before = merge(&p.records);
        let mut resume2 = resume.clone();
        let second = pull(nest, &mut resume2);
        c.eq("M67.1 a second pull with no new records returns 0 records", second.records.len(), 0);
        let after = merge(&[p.records.clone(), second.records.clone()].concat());
        c.ok("M67.1 and leaves every merged field unchanged", equal(&before, &after), &format!("{:?}", first_difference(&before, &after)));
    }

    println!("---");
    println!("CHECKS pass={} fail={}", c.pass, c.fail);
    if c.fail == 0 {
        println!("RESULT PASS (phase {phase}) — and see the harness README for what this does NOT prove");
        0
    } else {
        println!("RESULT FAIL (phase {phase})");
        1
    }
}
