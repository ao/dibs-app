//! FILESYSTEM SEMANTICS, MEASURED RATHER THAN ASSUMED.
//!
//! Each probe below is a separate process. Every assertion is made by a process that wrote nothing,
//! because an assertion made by the writer is an assertion about the writer's intent.
//!
//! WHAT THESE PROBES ANSWER, and it is a property of the DESIGN rather than of iCloud:
//!   * is `rename(2)` atomic within one directory on a shared volume, as seen by another process
//!   * what a reader sees in the middle of an append
//!   * whether a SIGKILL mid-write can publish a partial object under its final name
//!   * whether two devices writing one shared mutable object can lose each other's work
//!
//! WHAT THEY CANNOT ANSWER, for iCloud Drive or any other sync daemon — NONE OF IT:
//!   * whether a peer sees a partially DOWNLOADED file, a zero-byte stub, a `.icloud` placeholder,
//!     or nothing at all
//!   * whether visibility reorders between files
//!   * whether the daemon manufactures `log-000042 2.age`, and what it puts in it
//!   * whether `NSFileVersion` has quietly kept a losing copy where `read_dir` cannot see it
//!   * whether an evicted ("Optimise Mac Storage") object reads short
//!
//! A shared Docker volume is a local filesystem with two processes on it. That is a faithful model
//! of a `LocalFolder` TRANSPORT and no model at all of a sync DAEMON.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::crc::crc32;
use crate::framing::{frame, replay, Stop, KIND_CLIP};
use crate::nest::{append, publish, temp_name};

fn sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// Writes a 4 MiB object through the write-then-rename publish path, slowly enough that a watcher
/// in another container has a chance to see the temporary file grow. `DIBS-M58` criterion 3.
pub fn rename_writer(nest: &Path, device: &str, delay_ms: u64) -> Result<(), String> {
    let key = format!("devices/{device}/snapshot-000001.age");
    let bytes = vec![0xA5u8; 4 * 1024 * 1024];
    // Deliberately not `publish`: the point is to hold the temporary file open for a while, which a
    // one-shot publish does not do. The sequence is the same — temp, fsync, rename.
    let target = nest.join(&key);
    fs::create_dir_all(target.parent().unwrap()).map_err(|e| e.to_string())?;
    let tmp = nest.join(temp_name(&key, device));
    {
        let mut f = fs::File::create(&tmp).map_err(|e| e.to_string())?;
        for chunk in bytes.chunks(256 * 1024) {
            f.write_all(chunk).map_err(|e| e.to_string())?;
            f.sync_all().map_err(|e| e.to_string())?;
            sleep_ms(delay_ms);
        }
    }
    fs::rename(&tmp, &target).map_err(|e| e.to_string())?;
    println!("WRITER published {key} as {} bytes after a slow temporary write", bytes.len());
    Ok(())
}

/// Polls the directory and records every sighting of the target name with its byte length.
/// `DIBS-M58` criterion 3: every listing that contains the target name is a listing in which its
/// length is the final length, and no listing shows it shorter.
pub fn rename_watcher(nest: &Path, device: &str, seconds: u64, expect_bytes: u64) -> i32 {
    let dir = nest.join(format!("devices/{device}"));
    let target = "snapshot-000001.age";
    let mut sightings: Vec<u64> = Vec::new();
    let mut max_tmp: u64 = 0;
    let mut saw_tmp = false;
    let mut polls: u64 = 0;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < deadline {
        polls += 1;
        if let Ok(entries) = fs::read_dir(&dir) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                let len = e.metadata().map(|m| m.len()).unwrap_or(0);
                if name == target {
                    sightings.push(len);
                } else if name.ends_with(".tmp") {
                    saw_tmp = true;
                    max_tmp = max_tmp.max(len);
                }
            }
        }
        if sightings.len() > 20 {
            break;
        }
    }
    let short: Vec<&u64> = sightings.iter().filter(|l| **l != expect_bytes).collect();
    println!("WATCHER polls={polls} target_sightings={} short_sightings={} saw_tmp={saw_tmp} max_tmp_bytes={max_tmp}", sightings.len(), short.len());
    // The paired POSITIVE observation. "I never saw a short target" is worthless unless the watcher
    // can show it was looking while the write was happening; `saw_tmp` with a non-zero `max_tmp` is
    // that evidence. A watcher that saw neither proves nothing and fails here.
    if !saw_tmp || max_tmp == 0 {
        println!("ASSERT FAIL  fs.rename.control  the watcher never saw the temporary file, so a clean result would prove nothing");
        return 1;
    }
    if sightings.is_empty() {
        println!("ASSERT FAIL  fs.rename.seen  the watcher never saw the target name at all");
        return 1;
    }
    if !short.is_empty() {
        println!("ASSERT FAIL  fs.rename.atomic  {} listing(s) showed the target shorter than {expect_bytes}", short.len());
        return 1;
    }
    println!("ASSERT PASS  fs.rename.atomic  every sighting of the final name was {expect_bytes} bytes (DIBS-M58 c3)");
    println!("ASSERT PASS  fs.rename.control  the watcher saw the temporary file grow to {max_tmp} bytes while watching");
    0
}

/// Appends one whole record, then HALF of a second, then the rest — with pauses, so a reader in
/// another container observes the middle state through a real filesystem. `DIBS-496` criterion 9.
pub fn midwrite_writer(nest: &Path, device: &str, pause_ms: u64) -> Result<(), String> {
    let first = frame(KIND_CLIP, b"hash=h1\x1fid=i1\x1fcopy_count=1");
    let second = frame(KIND_CLIP, b"hash=h2\x1fid=i2\x1fcopy_count=1");
    let cut = second.len() / 2;
    append(nest, device, 1, &first, None)?;
    println!("WRITER appended record 1 whole ({} bytes framed)", first.len());
    sleep_ms(pause_ms);
    append(nest, device, 1, &second[..cut], None)?;
    println!("WRITER appended {cut} of record 2's {} bytes and stopped", second.len());
    sleep_ms(pause_ms);
    append(nest, device, 1, &second[cut..], None)?;
    println!("WRITER completed record 2");
    Ok(())
}

/// Polls the segment and prints every distinct (bytes, whole records, stop reason) it observes.
pub fn midwrite_reader(nest: &Path, device: &str, seconds: u64) -> i32 {
    let path = nest.join(format!("devices/{device}/log-000001.age"));
    let mut seen: Vec<(usize, usize, String)> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < deadline {
        if let Ok(bytes) = fs::read(&path) {
            let r = replay(&bytes);
            let stop = match &r.stop {
                Stop::Clean { .. } => "clean".to_string(),
                Stop::TruncatedTail { .. } => "truncated-tail".to_string(),
                Stop::AmbiguousShortfall { declared, available, .. } => {
                    format!("short-by-{}", declared.saturating_sub(*available as u32))
                }
                Stop::Damaged { reason, .. } => format!("DAMAGED: {reason}"),
                Stop::UnsupportedFormat { got } => format!("format-{got}"),
            };
            let obs = (bytes.len(), r.records.len(), stop);
            if seen.last() != Some(&obs) {
                println!("READER observed bytes={} whole_records={} stop={}", obs.0, obs.1, obs.2);
                seen.push(obs);
            }
        }
        sleep_ms(20);
    }
    let any_damaged = seen.iter().any(|(_, _, s)| s.starts_with("DAMAGED"));
    let saw_partial = seen.iter().any(|(_, _, s)| s.starts_with("short-by") || s == "truncated-tail");
    let final_records = seen.last().map(|(_, n, _)| *n).unwrap_or(0);
    let mut fail = 0;
    if any_damaged {
        println!("ASSERT FAIL  fs.midwrite.not-damage  a partial append was reported as damage");
        fail = 1;
    } else {
        println!("ASSERT PASS  fs.midwrite.not-damage  no observation reported damage");
    }
    if saw_partial {
        println!("ASSERT PASS  fs.midwrite.control  the reader caught the partial state while it existed");
    } else {
        println!("ASSERT FAIL  fs.midwrite.control  the reader never saw the partial state, so the result above proves nothing");
        fail = 1;
    }
    if final_records == 2 {
        println!("ASSERT PASS  fs.midwrite.completes  both records replay once the rest arrives");
    } else {
        println!("ASSERT FAIL  fs.midwrite.completes  expected 2 whole records at the end, saw {final_records}");
        fail = 1;
    }
    fail
}

/// Writes into a temporary file forever and never renames, so the harness can SIGKILL it.
/// `DIBS-M58` criteria 4 and 5.
pub fn kill_writer(nest: &Path, device: &str) -> Result<(), String> {
    let key = format!("devices/{device}/snapshot-000002.age");
    let target = nest.join(&key);
    fs::create_dir_all(target.parent().unwrap()).map_err(|e| e.to_string())?;
    let tmp = nest.join(temp_name(&key, device));
    let mut f = fs::File::create(&tmp).map_err(|e| e.to_string())?;
    let chunk = vec![0x5Au8; 64 * 1024];
    loop {
        f.write_all(&chunk).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        sleep_ms(5);
    }
}

/// After the kill: the target must be absent, exactly one temporary file matching the shape must
/// remain, and a reader must return what it returned before the killed publish began.
pub fn kill_check(nest: &Path, device: &str, expected_records: usize) -> i32 {
    let dir = nest.join(format!("devices/{device}"));
    let mut target_present = false;
    let mut temps: Vec<(String, u64)> = Vec::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let len = e.metadata().map(|m| m.len()).unwrap_or(0);
            if name == "snapshot-000002.age" {
                target_present = true;
            } else if name.ends_with(".tmp") {
                temps.push((name, len));
            }
        }
    }
    let mut resume = BTreeMap::new();
    let p = crate::nest::pull(nest, &mut resume);
    let mut fail = 0;
    if target_present {
        println!("ASSERT FAIL  fs.kill.no-target  a partial object is visible under its final name");
        fail = 1;
    } else {
        println!("ASSERT PASS  fs.kill.no-target  the target name is absent (DIBS-M58 c4)");
    }
    if temps.len() == 1 && temps[0].1 > 0 {
        println!(
            "ASSERT PASS  fs.kill.one-temp  exactly 1 temporary file remains, {} bytes — and >0 proves the bytes really went there ({})",
            temps[0].1, temps[0].0
        );
    } else {
        println!("ASSERT FAIL  fs.kill.one-temp  expected exactly 1 non-empty temporary file, saw {temps:?}");
        fail = 1;
    }
    if p.records.len() == expected_records {
        println!("ASSERT PASS  fs.kill.reader-unchanged  a reader returns the same {expected_records} record(s) as before the killed publish");
    } else {
        println!("ASSERT FAIL  fs.kill.reader-unchanged  expected {expected_records} records, got {}", p.records.len());
        fail = 1;
    }
    fail
}

/// Case sensitivity. The Nest lives on whatever filesystem the user's sync folder is on: on macOS
/// that is APFS, which is case-INSENSITIVE by default, and in a Linux container it is ext4/overlayfs,
/// which is case-SENSITIVE. A name scheme that can produce two names differing only in case is
/// therefore safe in CI and lossy on the user's Mac — the one class of bug a container run will
/// never show you.
pub fn case_probe(nest: &Path) -> i32 {
    let dir = nest.join("case-probe");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("probe dir");
    fs::write(dir.join("AA.age"), b"upper").expect("write upper");
    fs::write(dir.join("aa.age"), b"lower").expect("write lower");
    let mut names: Vec<String> = fs::read_dir(&dir)
        .expect("read probe dir")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    let upper = fs::read(dir.join("AA.age")).unwrap_or_default();
    let sensitive = names.len() == 2;
    println!("CASE entries={names:?} AA.age holds {:?}", String::from_utf8_lossy(&upper));
    if sensitive {
        println!("MEASURED this filesystem is case-SENSITIVE: two names differing only in case are two objects.");
        println!("    So a container CANNOT reproduce the collision a default APFS volume would produce here,");
        println!("    and a lowercase-only naming rule has to be a LINT over the source rather than a test over a volume.");
    } else {
        println!("MEASURED this filesystem is case-INSENSITIVE: the second write replaced the first object's bytes.");
        println!("    One object, two names, and the loser is gone with no error — which is what a mixed-case");
        println!("    device id or an uppercase-hex blob name would do on a user's Mac.");
    }
    let _ = fs::remove_dir_all(&dir);
    0
}

// ---------------------------------------------------------------------------------------------
// THE ONE PLACE A DEVICE CAN OVERWRITE ANOTHER DEVICE'S WORK.
// ---------------------------------------------------------------------------------------------
//
// `DIBS-M56` criterion 5 says the writable prefix set holds three entries and that `meta/` is "the
// one entry on which a second writer is possible". `DIBS-M69:50-51` calls `meta/devices.json.age`
// "the one shared-write path in the whole design" and proposes compare-and-publish, noting that a
// `LocalFolder` provider gives no lock. This probe measures all three shapes against each other.

fn registry_path(nest: &Path) -> std::path::PathBuf {
    nest.join("meta/devices.json.age")
}

fn read_list(nest: &Path) -> Vec<String> {
    match fs::read_to_string(registry_path(nest)) {
        Ok(s) => s.lines().filter(|l| !l.trim().is_empty()).map(|l| l.to_string()).collect(),
        Err(_) => Vec::new(),
    }
}

fn write_list(nest: &Path, device: &str, list: &[String]) -> Result<(), String> {
    let body = format!("{}\n", list.join("\n"));
    publish(nest, device, "meta/devices.json.age", body.as_bytes())
}

/// `naive`: read, modify, write — the obvious implementation, and the one every rival's lost-data
/// review is about. `cap`: compare-and-publish, `DIBS-M69`'s PROPOSED mitigation, bounded at 3
/// attempts. `per-device`: one file per device under `meta/devices/<id>.age`, which makes the
/// registry single-writer by construction and is this harness's recommendation.
pub fn registry_race(nest: &Path, device: &str, mode: &str, rounds: u32, window_ms: u64) -> Result<(), String> {
    let mut retries = 0u32;
    let mut gave_up = 0u32;
    for round in 0..rounds {
        let own = format!("{device}#{round}");
        match mode {
            "naive" => {
                let mut list = read_list(nest);
                sleep_ms(window_ms);
                if !list.contains(&own) {
                    list.push(own.clone());
                }
                write_list(nest, device, &list)?;
            }
            "cap" => {
                let mut attempt = 0;
                loop {
                    attempt += 1;
                    let list = read_list(nest);
                    let seen_hash = crc32(list.join("\n").as_bytes());
                    sleep_ms(window_ms);
                    let now = read_list(nest);
                    if crc32(now.join("\n").as_bytes()) != seen_hash {
                        retries += 1;
                        if attempt >= 3 {
                            gave_up += 1;
                            break;
                        }
                        continue;
                    }
                    let mut next = now;
                    if !next.contains(&own) {
                        next.push(own.clone());
                    }
                    write_list(nest, device, &next)?;
                    break;
                }
            }
            "per-device" => {
                // One object per device. Nothing to compare, nothing to lose, and the set is the
                // union of the files — which is a join semilattice and so needs no rule at all.
                let key = format!("meta/devices/{device}-{round}.age");
                publish(nest, device, &key, own.as_bytes())?;
            }
            other => return Err(format!("unknown registry mode {other}")),
        }
    }
    println!("REGISTRY {device} finished {rounds} round(s) in mode {mode} (retries={retries} gave_up={gave_up})");
    Ok(())
}

/// Counts what survived. `expected` is the number of registrations the devices between them made.
pub fn registry_check(nest: &Path, mode: &str, expected: usize) -> i32 {
    let surviving: Vec<String> = if mode == "per-device" {
        let dir = nest.join("meta/devices");
        let mut out: Vec<String> = fs::read_dir(&dir)
            .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect())
            .unwrap_or_default();
        out.sort();
        out
    } else {
        read_list(nest)
    };
    let lost = expected.saturating_sub(surviving.len());
    println!("REGISTRY-CHECK mode={mode} expected={expected} surviving={} lost={lost}", surviving.len());
    if lost == 0 {
        println!("ASSERT PASS  registry.{mode}.no-lost-writes  every registration survived");
        0
    } else {
        println!("ASSERT FAIL  registry.{mode}.no-lost-writes  {lost} registration(s) were overwritten by another device");
        println!("    THIS IS THE USER'S QUESTION, MEASURED. Clips cannot be overwritten — their paths are");
        println!("    exclusive. The DEVICE LIST can be, because it is the one object two devices write.");
        1
    }
}

// ---------------------------------------------------------------------------------------------
// REORDERED VISIBILITY — the one iCloud behaviour the plan names that a container CAN model.
// ---------------------------------------------------------------------------------------------
//
// `docs/superpowers/plans/2026-09-16-dibs-m4-sync.md:33-36` lists three daemon behaviours the
// format must survive: a partially-uploaded file, a "downloading" state where `read()` returns
// short, and REORDERED VISIBILITY. The first two are about bytes inside one file and a container
// reproduces them (see `midwrite_*` above). The third is about WHICH FILES EXIST, and a container
// reproduces it exactly, because "segment 3 is visible before segment 1" is just a rename order.
//
// WHAT THIS MEASURES, and no criterion in the 21 specs covers it: `DIBS-M67`'s resume point is
// specified entirely WITHIN one peer log — criteria 1 to 3 are record counts inside a log and
// criterion 4 is a compacted prefix. Nothing says whether the resume point is per SEGMENT or a
// high-water segment NUMBER. Under reordering those two differ by a silent, permanent record loss.

/// Publishes three segments in `order`, reading after each publish with two resume strategies: the
/// per-segment map this model uses, and a high-water segment number — which is the cheaper
/// implementation and the one an author would reach for.
pub fn reorder_probe(nest: &Path, device: &str, order: &[u32]) -> i32 {
    let staging = nest.join(".staging");
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).expect("staging");

    // Three segments, two records each. Written straight to a staging directory with `fs` rather
    // than through `publish`, because staging is harness scaffolding and not part of the Nest.
    for counter in 1..=3u32 {
        let mut seg = crate::framing::file_header();
        for which in ["a", "b"] {
            let payload = format!("hash=h-seg{counter}{which}\x1fid=id-{counter}{which}\x1fcopy_count=1\x1flamport=1");
            seg.extend_from_slice(&frame(KIND_CLIP, payload.as_bytes()));
        }
        seg.extend_from_slice(crate::framing::SEAL_TRAILER);
        fs::write(staging.join(format!("log-{counter:06}.age")), &seg).expect("stage");
    }
    let device_dir = nest.join(format!("devices/{device}"));
    fs::create_dir_all(&device_dir).expect("device dir");

    let mut per_segment_resume: BTreeMap<String, u32> = BTreeMap::new();
    let mut per_segment_total = 0usize;
    let mut high_water: u32 = 0;
    let mut high_water_total = 0usize;

    println!("REORDER publishing segments in the order {order:?} — a daemon's visibility order, not a write order");
    for counter in order {
        fs::rename(
            staging.join(format!("log-{counter:06}.age")),
            device_dir.join(format!("log-{counter:06}.age")),
        )
        .expect("publish into the nest");

        // Strategy 1: a resume point PER SEGMENT. Reads every segment it has not finished.
        let p = crate::nest::pull(nest, &mut per_segment_resume);
        per_segment_total += p.records.len();

        // Strategy 2: a high-water SEGMENT NUMBER. Reads only segments above the highest it has
        // seen — which silently skips a segment that becomes visible late.
        let mut visible: Vec<u32> = Vec::new();
        if let Ok(rd) = fs::read_dir(&device_dir) {
            for e in rd.flatten() {
                if let crate::nest::NameShape::Log(n) = crate::nest::classify(&e.file_name().to_string_lossy()) {
                    visible.push(n);
                }
            }
        }
        visible.sort();
        let newly: Vec<u32> = visible.iter().copied().filter(|n| *n > high_water).collect();
        high_water_total += newly.len() * 2; // two records per segment, by construction
        if let Some(max) = visible.iter().max() {
            high_water = high_water.max(*max);
        }

        println!(
            "    after segment {counter:06} became visible: per-segment resume has read {per_segment_total} record(s); a high-water resume has read {high_water_total} (high_water={high_water})"
        );
    }

    let _ = fs::remove_dir_all(&staging);
    let mut fail = 0;
    if per_segment_total == 6 {
        println!("ASSERT PASS  fs.reorder.per-segment  all 6 records arrive whatever order the segments become visible in");
    } else {
        println!("ASSERT FAIL  fs.reorder.per-segment  expected 6 records, got {per_segment_total}");
        fail = 1;
    }
    if high_water_total < 6 {
        println!(
            "MEASURED     fs.reorder.high-water  a high-water resume point read only {high_water_total} of 6 records and will NEVER read the rest."
        );
        println!("    This is the finding. DIBS-M67's four criteria are all about record positions INSIDE one log;");
        println!("    none of them says whether the resume point is per segment or a segment number, and the plan");
        println!("    names reordered visibility as normal daemon behaviour (plan:33-36). The cheaper reading");
        println!("    loses a whole segment, silently and permanently.");
    } else {
        println!("MEASURED     fs.reorder.high-water  read all 6 — the chosen order did not expose the hazard");
    }
    fail
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_case_probe_runs_and_reports_one_of_the_two_answers() {
        let root = std::env::temp_dir().join(format!("dibs-sync-model-case-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        assert_eq!(case_probe(&root), 0);
        let _ = fs::remove_dir_all(&root);
    }

    /// The per-device registry shape cannot lose a write, and this is the test that says so without
    /// needing two processes: two writers, interleaved, every registration present.
    #[test]
    fn a_per_device_registry_cannot_lose_a_registration() {
        let root = std::env::temp_dir().join(format!("dibs-sync-model-reg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        registry_race(&root, "dev-a", "per-device", 3, 0).unwrap();
        registry_race(&root, "dev-b", "per-device", 3, 0).unwrap();
        assert_eq!(registry_check(&root, "per-device", 6), 0);
        let _ = fs::remove_dir_all(&root);
    }

    /// And the shared-file shape loses them even in ONE process, as soon as a stale read is used to
    /// compute the next version — which is all a provider's propagation delay is.
    #[test]
    fn a_shared_registry_file_loses_a_write_to_a_stale_read() {
        let root = std::env::temp_dir().join(format!("dibs-sync-model-reg2-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        // Device A reads an empty list.
        let stale = read_list(&root);
        // Device B registers in the meantime.
        write_list(&root, "dev-b", &["dev-b#0".to_string()]).unwrap();
        // Device A now publishes the list it computed from what it read. B is gone.
        let mut next = stale;
        next.push("dev-a#0".to_string());
        write_list(&root, "dev-a", &next).unwrap();
        let survivors = read_list(&root);
        assert_eq!(survivors, vec!["dev-a#0".to_string()]);
        assert!(!survivors.contains(&"dev-b#0".to_string()), "B's registration survived, which it must not here");
        let _ = fs::remove_dir_all(&root);
    }
}
