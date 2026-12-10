//! `depth_probe` — the measurement harness for the depth decision gate.
//!
//! The product's position is "the clipboard manager that never forgets". Nobody
//! has ever measured Dibs at any scale, so that position rests on an
//! assumption: that a SQLite store can hold flat memory and fast search over
//! 100,000 clips. This binary measures the half of that assumption which is
//! measurable without a window, a signature or a person: **bytes on disk, peak
//! resident memory during the insert, store-level search wall time, and the
//! query plans behind it.**
//!
//! # Why an example and not a test or a bench
//!
//! Three reasons, in order of how much they matter.
//!
//! 1. **An isolated process.** The one existing memory figure
//!    (`store::clips::tests::ten_thousand_clips_settle_at_the_cap_with_no_blobs_left_behind`)
//!    reads `ps -o rss=` on the *shared* test-harness process running ~1,200
//!    other tests under `-j 2`, against a `Store::open_in_memory()`. It is
//!    therefore growth of an in-RAM database measured in a process doing a
//!    thousand other things. An example is its own process doing nothing else,
//!    which is the only shape in which an RSS number is a fact about the insert
//!    path.
//! 2. **A failed read fails.** That test's assertion sits inside
//!    `if let (Some(before), Some(after))`, so a `ps` that cannot be read skips
//!    silently. Here [`rss_kib`] returns an error and `main` exits non-zero
//!    with the reason. A measurement that can decline to measure is not a
//!    measurement.
//! 3. **No manifest edit.** `src-tauri/Cargo.toml` is a serialised,
//!    orchestrator-owned file, and it sets no `autoexamples = false`, so
//!    `examples/*.rs` is auto-discovered. A `criterion` bench would need both a
//!    dev-dependency and a `[[bench]]` block there — and criterion is the wrong
//!    tool anyway: it repeats a routine to find a throughput distribution,
//!    whereas "RSS after the Nth insert" and "bytes on disk at N" are
//!    single-shot, monotonic quantities that are destroyed by being repeated.
//!
//! # What it refuses to do
//!
//! It will not open the user's real clipboard database. Dibs polls the
//! pasteboard five times a second while this runs, so a second writer against
//! that file is a live data-loss risk. Every store is created fresh under
//! [`std::env::temp_dir`], and [`refuse_live_store`] re-checks the resolved path
//! against the real support directory before anything is written — in code, not
//! only in a comment, because a future caller will read the code.
//!
//! # What it reports and does not assert
//!
//! It prints numbers. It asserts only two things, neither of which is a
//! performance threshold: that the spill boundary behaves byte-exactly as
//! `capture::pipeline::store_flavors` decides it (a control on this harness's
//! own faithfulness), and that the RSS read succeeded. There is no committed
//! budget for depth yet — `clips.rs`'s `growth_mib < 256` is the only committed
//! memory number in the repository and it is about a 999-cap in-memory store —
//! so a harness that failed on a number nobody has agreed to would be noise.
//!
//! # Usage
//!
//! Run from `src-tauri`, where `Cargo.toml` is:
//!
//! ```text
//! cargo run --example depth_probe -j 2 -- --sizes 251,1000,10000 --mix real
//! cargo run --release --example depth_probe -j 2 -- --sizes 100000 --mix text
//! ```
//!
//! The profile is printed beside every number, because it changes them: the
//! release profile here carries `lto = true` and `codegen-units = 1`, so a first
//! release build of 539 crates is expensive, and a debug figure is a pessimistic
//! bound rather than the shipped one. Never quote a timing without its profile.
//!
//! `--sizes 1000000` additionally requires `--million`, which checks free space
//! and prints what it is about to spend first.

use dibs_lib::contracts::{ClipKind, ClipSource, INLINE_BLOB_MAX_BYTES};
use dibs_lib::store::clips::{self, EvictionPolicy, FlavorBytes, NewClip, NewFlavor};
use dibs_lib::store::search::{self, SearchMode, SortBy};
use dibs_lib::store::Store;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The text corpus — `mix64`, `text_len`, `synth_text` — shared with `seed_history`, which seeds the
/// whole-app measurement with the same shape (`support/mix.rs`; not an example of its own, being in
/// a folder with no `main.rs`).
#[path = "support/mix.rs"]
mod mix;
use mix::{mix64, synth_text, text_len};

/// Built with `--release` or not. Printed beside every timing, because
/// `[profile.release]` sets `lto = true` and `opt-level = 3` and a debug number
/// is a different number.
const PROFILE: &str = if cfg!(debug_assertions) { "debug" } else { "release" };

/// The canary phrase, 62 characters, planted in one clip per
/// [`CANARY_EVERY`]. Gives the "60-character phrase" query shape from
/// `DIBS-082`'s prose something real to find, at a known match count.
const CANARY: &str = "corvid depth probe canary phrase for the sixty character shape";

/// One clip in this many carries [`CANARY`].
///
/// Offset by [`FIRST_CORPUS_INDEX`] rather than keyed on `i % CANARY_EVERY == 0`,
/// which was the first spelling and was wrong: the corpus starts at index 2
/// (indices 0 and 1 are the spill-boundary controls), so index 0 is never
/// generated and no rung below 1,000 rows planted a single canary. The
/// 60-character shape then reported 0 matches and 0.06 ms, which looks like a
/// fast query and is actually a query with nothing to find.
const CANARY_EVERY: u64 = 1_000;

/// The first corpus index. 0 and 1 are the two spill-boundary control clips, and
/// they count towards `n`.
const FIRST_CORPUS_INDEX: u64 = 2;

fn main() {
    match run() {
        Ok(()) => {}
        Err(err) => {
            eprintln!("depth_probe: {err}");
            std::process::exit(1);
        }
    }
}

// ── arguments ────────────────────────────────────────────────────────────────

/// Which corpus to insert. The choice is not a detail: on the lightest mix the
/// per-clip cost is dominated by the fixed per-row overhead (a uuid text primary
/// key, a 64-character hash plus its `UNIQUE` index, two ISO timestamps), and on
/// a mix containing screenshots it is dominated by blob files that SQLite never
/// sees. The two give different verdicts at the same row count, so the mix is
/// part of the result and is printed with it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mix {
    /// Every clip one `public.utf8-plain-text` flavour, length drawn from the
    /// shape of `src/fixtures/clips.json` (median 40 bytes, p90 89, p99 155, a
    /// single outlier at 8 KiB). This is the lightest store the product can
    /// hold and therefore the most flattering honest answer.
    Text,
    /// The text distribution above, plus one image clip in every
    /// `--image-rate`, each carrying `--image-flavors` blobs of `--image-bytes`.
    /// The defaults come from the live store read size-only on 2026-10-07: 680
    /// MB of `blobs/` over 50 clip directories and 90 files, whose basenames
    /// were exactly `public-tiff.bin` (×50) and `public-png.bin` (×40) — so two
    /// flavours per image clip at ~7.6 MB each. macOS frequently declares
    /// `public.tiff` ahead of PNG and `capture::pipeline` reads every declared
    /// flavour with no upper length check (`capture/pipeline.rs:161-170`), which
    /// is why one screenshot becomes more than one stored copy.
    Real,
}

impl Mix {
    fn as_str(self) -> &'static str {
        match self {
            Mix::Text => "text",
            Mix::Real => "real",
        }
    }
}

struct Args {
    sizes: Vec<u64>,
    mix: Mix,
    /// `clipboard.historySize` as an eviction budget. **0, unlimited, is the
    /// default and the point**: measuring 100,000 inserts against a 999 cap
    /// measures the cap. `--cap 999` reproduces the shipped default for
    /// comparison.
    cap: u64,
    /// `clipboard.maxTotalBytes`. Also 0 here, and separately from `cap`,
    /// because `evict_at` has an independent `if policy.max_total_bytes > 0`
    /// branch — leaving the shipped 2 GiB default in place would keep the store
    /// small while the row count said otherwise.
    byte_cap: u64,
    image_rate: u64,
    image_flavors: usize,
    image_bytes: usize,
    /// One clip in this many is pinned. `src/fixtures/clips.json` pins 6 of 999,
    /// so 166 is the fixture rate. Pinned rows matter because every statement
    /// orders `c.pinned DESC` first and eviction exempts them.
    pin_rate: u64,
    /// The limits every search is timed at: the panel's first page and the page a
    /// scroll asks for next (`src/surfaces/clipboard/useClips.ts` `PAGE`). This read
    /// "50 is what the surface asks for", which was never true — the panel asked for
    /// `MAX_FETCH`, 5,000 — and every search figure the harness printed at 50
    /// described a request nothing made.
    limits: Vec<u32>,
    reps: usize,
    keep: bool,
    million: bool,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            // 251 is a smoke rung — it is roughly what the live store held on
            // 2026-10-07, so it is the only size with a real-world referent.
            sizes: vec![1_000, 10_000, 100_000],
            mix: Mix::Real,
            cap: 0,
            byte_cap: 0,
            image_rate: 100,
            image_flavors: 2,
            image_bytes: 7_600_000,
            pin_rate: 166,
            limits: vec![200, 400],
            reps: 7,
            keep: false,
            million: false,
        }
    }
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut raw = std::env::args().skip(1);
    while let Some(flag) = raw.next() {
        let mut value = || -> Result<String, String> {
            raw.next().ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--sizes" => {
                let text = value()?;
                args.sizes = text
                    .split(',')
                    .map(|s| s.trim().parse::<u64>().map_err(|e| format!("--sizes {s:?}: {e}")))
                    .collect::<Result<Vec<_>, _>>()?;
            }
            "--mix" => {
                args.mix = match value()?.as_str() {
                    "text" => Mix::Text,
                    "real" => Mix::Real,
                    other => return Err(format!("--mix {other:?} is not `text` or `real`")),
                }
            }
            "--cap" => args.cap = parse_num(&value()?, "--cap")?,
            "--byte-cap" => args.byte_cap = parse_num(&value()?, "--byte-cap")?,
            "--image-rate" => args.image_rate = parse_num(&value()?, "--image-rate")?.max(1),
            "--image-flavors" => {
                args.image_flavors = parse_num(&value()?, "--image-flavors")? as usize;
            }
            "--image-bytes" => args.image_bytes = parse_num(&value()?, "--image-bytes")? as usize,
            "--pin-rate" => args.pin_rate = parse_num(&value()?, "--pin-rate")?,
            "--limit" => args.limits = vec![parse_num(&value()?, "--limit")? as u32],
            "--limits" => {
                args.limits = value()?
                    .split(',')
                    .map(|v| parse_num(v.trim(), "--limits").map(|n| n as u32))
                    .collect::<Result<_, _>>()?;
            }
            "--reps" => args.reps = (parse_num(&value()?, "--reps")? as usize).max(1),
            "--keep" => args.keep = true,
            "--million" => args.million = true,
            "--help" | "-h" => {
                println!("{HELP}");
                std::process::exit(0);
            }
            other => return Err(format!("unknown flag {other:?}; try --help")),
        }
    }
    if args.sizes.is_empty() {
        return Err("--sizes selected nothing to measure".into());
    }
    Ok(args)
}

fn parse_num(text: &str, flag: &str) -> Result<u64, String> {
    text.replace('_', "")
        .parse()
        .map_err(|e| format!("{flag} {text:?}: {e}"))
}

const HELP: &str = "\
depth_probe — measure Dibs's store at depth, against a throwaway database.

  --sizes 251,1000,10000   row counts to measure            [1000,10000,100000]
  --mix text|real          corpus shape                     [real]
  --cap N                  historySize eviction budget      [0 = unlimited]
  --byte-cap N             maxTotalBytes eviction budget    [0 = unlimited]
  --image-rate N           one image clip in every N        [100]
  --image-flavors N        blobs per image clip             [2]
  --image-bytes N          bytes per image blob             [7600000]
  --pin-rate N             one pinned clip in every N       [166]
  --limits A,B             limits every search is timed at  [200,400: the panel's page, one scroll]
  --limit N                one limit only
  --reps N                 timed repetitions per shape      [7]
  --keep                   leave the throwaway store behind [off]
  --million                permit a 1,000,000-row rung      [off]

Never points at ~/Library/Application Support/com.ataiva.dibs/, or the folder before 0.5.1. See refuse_live_store.";

// ── the run ──────────────────────────────────────────────────────────────────

fn run() -> Result<(), String> {
    let args = parse_args()?;

    // POSITIVE CONTROL, before anything is built: if `ps` cannot be read, this
    // whole binary has nothing to say, and it says so now rather than printing a
    // table with a hole in it.
    let baseline_kib = rss_kib()?;

    let biggest = args.sizes.iter().copied().max().unwrap_or(0);
    if biggest >= 1_000_000 && !args.million {
        return Err(format!(
            "a {biggest}-row rung needs --million. At --mix real that is roughly \
             {} GiB of blobs plus tens of GiB of database on the boot volume, \
             which is a decision about the machine and not a measurement.",
            (biggest / args.image_rate) * args.image_flavors as u64 * args.image_bytes as u64
                / (1u64 << 30)
        ));
    }

    let root = probe_root()?;
    if args.million {
        check_free_space(&root, &args, biggest)?;
    }

    println!("# depth_probe");
    println!("#   profile          {PROFILE}   (timings are not comparable across profiles)");
    println!("#   store root       {}", root.display());
    println!("#   rss baseline     {baseline_kib} KiB, read from `ps -o rss= -p <self>`");
    println!(
        "#   eviction         max_items={} max_total_bytes={} purge_after_days=0, \
         run on every insert as capture/pipeline.rs:240 does",
        args.cap, args.byte_cap
    );
    println!(
        "#   mix              {} (image 1-in-{}, {} flavours of {} bytes), pin 1-in-{}",
        args.mix.as_str(),
        args.image_rate,
        args.image_flavors,
        args.image_bytes,
        args.pin_rate
    );
    println!("#   live store       NOT TOUCHED. refuse_live_store checks the resolved path.");
    println!();

    let mut rungs = Vec::new();
    for &n in &args.sizes {
        let rung = measure(n, &args, &root, baseline_kib)?;
        println!("{}", rung.json());
        rungs.push(rung);
    }

    print_tables(&rungs, &args);

    if args.keep {
        println!("\n# --keep: throwaway store left at {}", root.display());
    } else {
        std::fs::remove_dir_all(&root)
            .map_err(|e| format!("could not clean up {}: {e}", root.display()))?;
        println!("\n# throwaway store removed from {}", root.display());
    }
    Ok(())
}

/// Resident set size of **this** process in KiB, or why it could not be read.
///
/// `Result` and not `Option`, which is the whole difference between this and the
/// `resident_kib` it replaces: the caller cannot accidentally treat "could not
/// measure" as "nothing to report". macOS `ps` reports RSS in KiB.
fn rss_kib() -> Result<u64, String> {
    let pid = std::process::id().to_string();
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output()
        .map_err(|e| format!("could not run `ps -o rss= -p {pid}`: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "`ps -o rss= -p {pid}` exited with {:?}; stderr: {:?}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let kib: u64 = text
        .trim()
        .parse()
        .map_err(|e| format!("`ps -o rss=` printed {text:?}, which is not a number: {e}"))?;
    if kib == 0 {
        return Err("`ps -o rss=` reported 0 KiB, which no live process is".into());
    }
    Ok(kib)
}

// ── the one rule that matters most ───────────────────────────────────────────

/// Create the throwaway root under the system temp directory.
///
/// Not `tempfile::tempdir()`, which deletes on drop — the file whose *size is
/// the measurement* would vanish before it could be reported, and `--keep`
/// could not work at all.
fn probe_root() -> Result<PathBuf, String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let root = std::env::temp_dir().join(format!("dibs-depth-probe-{}-{nanos}", std::process::id()));
    refuse_live_store(&root)?;
    std::fs::create_dir_all(&root).map_err(|e| format!("could not create {}: {e}", root.display()))?;
    // Re-check after resolving symlinks: on macOS `/var` is a symlink to
    // `/private/var`, so the string that was checked above is not the string the
    // database will actually be opened at.
    let root = root
        .canonicalize()
        .map_err(|e| format!("could not resolve {}: {e}", root.display()))?;
    refuse_live_store(&root)?;
    Ok(root)
}

/// Refuse to measure anywhere near the user's live clipboard database.
///
/// In code and not only in a brief, because the next person to reach for this
/// harness will read the code. Dibs is running while this runs — it polls the
/// pasteboard five times a second — so a second writer against `dibs.db` is a
/// real data-loss risk, not a tidiness concern.
fn refuse_live_store(path: &Path) -> Result<(), String> {
    let text = path.to_string_lossy().to_string();
    // Both folders by name — the one before 0.5.0 and Dibs's since — though the generic needle
    // already covers both under a real home: a history copied elsewhere keeps its folder's name,
    // and is still somebody's history.
    for needle in [dibs_lib::bridge_0_5_0::OLD_BUNDLE_ID, "com.ataiva.dibs", "Library/Application Support"] {
        if text.contains(needle) {
            return Err(format!(
                "refusing to use {text:?}: it contains {needle:?}, and this harness must never \
                 open the real clipboard store"
            ));
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        for folder in [dibs_lib::bridge_0_5_0::OLD_BUNDLE_ID, "com.ataiva.dibs"] {
            let live = Path::new(&home).join("Library").join("Application Support").join(folder);
            // Compare as prefixes on the un-resolved form too, so a `HOME` that is
            // itself a symlink cannot smuggle the path past the string check.
            if path.starts_with(&live) || live.starts_with(path) {
                return Err(format!(
                    "refusing to use {text:?}: it overlaps the live store at {}",
                    live.display()
                ));
            }
        }
    }
    Ok(())
}

fn check_free_space(root: &Path, args: &Args, biggest: u64) -> Result<(), String> {
    let out = std::process::Command::new("df")
        .args(["-k", &root.to_string_lossy()])
        .output()
        .map_err(|e| format!("could not run df: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let avail_kib: u64 = text
        .lines()
        .nth(1)
        .and_then(|line| line.split_whitespace().nth(3))
        .and_then(|f| f.parse().ok())
        .ok_or_else(|| format!("could not read available space out of df: {text:?}"))?;
    let blobs = if args.mix == Mix::Real {
        (biggest / args.image_rate) * args.image_flavors as u64 * args.image_bytes as u64
    } else {
        0
    };
    // 23 GiB of database at 1,000,000 realistic rows is the extrapolation from a
    // calibrated 20,000-row store; it is an estimate and is printed as one.
    let estimate_kib = (blobs + 23 * (1u64 << 30)) / 1024;
    println!(
        "# --million: estimating {} GiB of writes against {} GiB available",
        estimate_kib / (1u64 << 20),
        avail_kib / (1u64 << 20)
    );
    if avail_kib < estimate_kib + 20 * (1u64 << 20) {
        return Err(format!(
            "refusing: {} GiB available is not enough for an estimated {} GiB plus 20 GiB headroom",
            avail_kib / (1u64 << 20),
            estimate_kib / (1u64 << 20)
        ));
    }
    Ok(())
}

// ── one rung ─────────────────────────────────────────────────────────────────

struct Timing {
    shape: &'static str,
    limit: u32,
    mode: &'static str,
    query: String,
    median_ms: f64,
    min_ms: f64,
    max_ms: f64,
    returned: usize,
    /// Which of the three scaling laws this cell obeys. Without it the four
    /// numbers read as one quantity, and they are not one quantity: `list_all`
    /// grows with the row count, the index path with the match count, and the
    /// scan does not grow past `SCAN_MAX_ROWS` at all.
    law: &'static str,
}

struct Rung {
    n: u64,
    mix: &'static str,
    rss_baseline_kib: u64,
    rss_peak_kib: u64,
    rss_end_kib: u64,
    insert_secs: f64,
    /// Wall time the RSS sampler spent inside the insert loop, and how many
    /// times it ran. Reported rather than hidden: it is subtracted from
    /// `insert_secs`, and a reader is entitled to see how big the subtraction was.
    sample_secs: f64,
    samples: u64,
    rows: u64,
    pinned: u64,
    flavor_bytes: u64,
    /// `clips::total_bytes` — the number `clipboard.maxTotalBytes` is enforced
    /// against. Kept apart from `flavor_bytes` because they were the same number
    /// until the budget began counting the database as well, and the 2 GiB table
    /// below is about the distance between this and the disk.
    budget_bytes: u64,
    db_bytes: u64,
    wal_bytes: u64,
    shm_bytes: u64,
    blob_bytes: u64,
    blob_files: u64,
    text_bytes: u64,
    backfill_done: i64,
    dbstat: Result<Vec<(String, u64)>, String>,
    plans: Vec<(String, Vec<String>)>,
    timings: Vec<Timing>,
    eviction: Eviction,
    draining: Draining,
}

/// What the shipped byte budget costs one capture at this depth.
///
/// Measured because it was not: every rung of this harness runs with both budgets
/// off, so the byte phase `evict` runs after every capture under the shipped
/// defaults never appeared in a single table. With a 999-item cap that was harmless
/// (the walk had at most 999 rows to look at); with the cap gone, the byte budget is
/// the only budget left and it sees the whole history.
struct Eviction {
    /// `clips::total_bytes`, read by every `evict` while `clipboard.maxTotalBytes`
    /// is on — which it is by default.
    check_ms: f64,
    /// One `evict` with the byte budget one byte under the store's own total: the
    /// steady state of a history that has reached its budget, where each capture
    /// pushes it over by about one clip.
    at_budget_ms: f64,
    /// Clips that pass removed, averaged over the reps.
    removed_per_pass: f64,
    /// One `evict` with the budget 4 MiB under the total: one large capture (a
    /// screenshot is ~15 MB) arriving at the budget over a history of short text.
    /// The verifier measured this at 12.1 s and 5,690 clips in one pass at 1M,
    /// before a pass was bounded.
    over_ms: f64,
    over_removed: usize,
    /// The passes after it until the backlog is gone, as later captures would run
    /// them, and the slowest of them.
    settle_passes: usize,
    settle_max_ms: f64,
}

/// What a capture and a panel open cost while the drain (`clips::run_drain`) works
/// through a byte backlog, against the same calls with none.
///
/// Measured because the verifier found the drain's own cost was the panel's: 32-clip
/// passes 25 ms apart held the store 79% of the time at a million clips, so a panel
/// open took 49 ms (p50) and a capture 148 ms, against 1.4 ms each with no backlog.
struct Draining {
    idle: Latency,
    during: Latency,
    /// Each drain pass, from the policy read that starts it to the report that ends it.
    pass_ms: Vec<f64>,
    /// Pass time over the wall time the drain ran.
    busy: f64,
    removed: usize,
    /// The backlog the drain was given, in bytes over the budget.
    backlog_bytes: u64,
}

/// One sample every ~50 ms: a panel open (the empty-query page), a 3-character
/// search, and every third round a capture — `clips::insert` alone, and then with the
/// `clips::evict` the capture pipeline runs after it.
#[derive(Default)]
struct Latency {
    open: Vec<f64>,
    search: Vec<f64>,
    insert: Vec<f64>,
    capture: Vec<f64>,
}

fn percentile(values: &[f64], p: f64) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

impl Rung {
    fn sqlite_bytes(&self) -> u64 {
        self.db_bytes + self.wal_bytes + self.shm_bytes
    }

    fn json(&self) -> String {
        let mut out = String::new();
        let _ = write!(
            out,
            r#"{{"n":{},"mix":"{}","profile":"{PROFILE}","rows":{},"pinned":{},"#,
            self.n, self.mix, self.rows, self.pinned
        );
        let _ = write!(
            out,
            r#""rss_baseline_kib":{},"rss_peak_kib":{},"rss_end_kib":{},"insert_secs":{:.3},"sampler_secs":{:.3},"samples":{},"#,
            self.rss_baseline_kib,
            self.rss_peak_kib,
            self.rss_end_kib,
            self.insert_secs,
            self.sample_secs,
            self.samples
        );
        let _ = write!(
            out,
            r#""db_bytes":{},"wal_bytes":{},"shm_bytes":{},"blob_bytes":{},"blob_files":{},"#,
            self.db_bytes, self.wal_bytes, self.shm_bytes, self.blob_bytes, self.blob_files
        );
        let _ = write!(
            out,
            r#""flavor_bytes":{},"budget_bytes":{},"text_bytes":{},"backfill_done":{},"#,
            self.flavor_bytes, self.budget_bytes, self.text_bytes, self.backfill_done
        );
        let _ = write!(
            out,
            r#""eviction":{{"check_ms":{:.3},"at_budget_ms":{:.3},"removed_per_pass":{:.2},"over_ms":{:.3},"over_removed":{},"settle_passes":{},"settle_max_ms":{:.3}}},"#,
            self.eviction.check_ms,
            self.eviction.at_budget_ms,
            self.eviction.removed_per_pass,
            self.eviction.over_ms,
            self.eviction.over_removed,
            self.eviction.settle_passes,
            self.eviction.settle_max_ms
        );
        let d = &self.draining;
        let _ = write!(
            out,
            r#""draining":{{"open_p50_ms":[{:.3},{:.3}],"capture_p50_ms":[{:.3},{:.3}],"capture_max_ms":[{:.3},{:.3}],"passes":{},"pass_p50_ms":{:.3},"busy":{:.3},"removed":{}}},"#,
            percentile(&d.idle.open, 0.5),
            percentile(&d.during.open, 0.5),
            percentile(&d.idle.capture, 0.5),
            percentile(&d.during.capture, 0.5),
            percentile(&d.idle.capture, 1.0),
            percentile(&d.during.capture, 1.0),
            d.pass_ms.len(),
            percentile(&d.pass_ms, 0.5),
            d.busy,
            d.removed
        );
        let dbstat = match &self.dbstat {
            Ok(rows) => rows
                .iter()
                .map(|(name, bytes)| format!(r#""{name}":{bytes}"#))
                .collect::<Vec<_>>()
                .join(","),
            Err(err) => format!(r#""unavailable":"{}""#, err.escape_debug()),
        };
        let _ = write!(out, r#""dbstat":{{{dbstat}}},"search":["#);
        let cells = self
            .timings
            .iter()
            .map(|t| {
                format!(
                    r#"{{"shape":"{}","limit":{},"mode":"{}","query":"{}","median_ms":{:.3},"min_ms":{:.3},"max_ms":{:.3},"returned":{},"law":"{}"}}"#,
                    t.shape,
                    t.limit,
                    t.mode,
                    t.query.escape_debug(),
                    t.median_ms,
                    t.min_ms,
                    t.max_ms,
                    t.returned,
                    t.law
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let _ = write!(out, "{cells}]}}");
        out
    }
}

fn measure(n: u64, args: &Args, root: &Path, baseline_kib: u64) -> Result<Rung, String> {
    // A directory per rung, so each rung's bytes-on-disk are its own and not a
    // running total, and so one rung's WAL cannot be charged to the next.
    let dir = root.join(format!("n{n}-{}", args.mix.as_str()));
    refuse_live_store(&dir)?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
    let db_path = dir.join("dibs.db");

    eprintln!("… {n} rows, mix {}: opening {}", args.mix.as_str(), db_path.display());
    let store = Store::open(&db_path).map_err(|e| format!("Store::open: {e}"))?;

    // A fresh store must need no backfill: migration 7 sets
    // `clip_search_backfill.done = 1` when `(SELECT MAX(rowid) FROM clips) IS
    // NULL`. Asserted rather than assumed, because a backfill running during the
    // measurement would be a second workload inside the RSS number.
    let backfill_done: i64 = {
        let conn = store.conn();
        conn.query_row("SELECT done FROM clip_search_backfill WHERE id = 1", [], |r| r.get(0))
            .map_err(|e| format!("reading clip_search_backfill: {e}"))?
    };
    if backfill_done != 1 {
        return Err(format!(
            "a fresh store reported clip_search_backfill.done = {backfill_done}; the backfill \
             would run inside the measurement"
        ));
    }

    let policy = EvictionPolicy {
        max_items: args.cap,
        max_total_bytes: args.byte_cap,
        purge_after_days: 0,
    };

    // The two spill-boundary clips go in first and count towards `n`. Their
    // 128 KiB does NOT count towards `text_bytes`: they are a control, not
    // corpus, and at the 251-row rung they would otherwise be most of the text
    // column and make the bytes-per-text-byte ratio a statement about them.
    check_spill_boundary(&store, &dir)?;
    let mut text_bytes = 0u64;

    let sample_every = (n / 200).clamp(1, 1_000);
    let mut peak_kib = rss_kib()?.max(baseline_kib);
    let mut pinned = 0u64;
    // The sampler's own cost, subtracted from the insert figure.
    //
    // Not a nicety — it was half the number. `rss_kib` forks `ps`, which costs
    // the better part of 10 ms, and the loop samples ~200 times per rung. The
    // first version of this harness timed the whole loop and reported 512 µs per
    // clip at 10,000 rows; about 2.4 s of that 5.1 s was `ps`. A sampler inside
    // the thing it samples has to pay for itself out of its own column.
    let mut sample_secs = 0.0f64;
    let mut samples = 0u64;
    let started = Instant::now();

    for i in FIRST_CORPUS_INDEX..n {
        let clip = synth_clip(i, args, &dir, &mut text_bytes)?;
        let inserted = clips::insert(&store, &clip).map_err(|e| format!("insert {i}: {e}"))?;
        if args.pin_rate > 0 && i % args.pin_rate == 0 {
            clips::set_pinned(&store, &inserted.id, true)
                .map_err(|e| format!("set_pinned {i}: {e}"))?;
            pinned += 1;
        }
        // Eviction on the write path, exactly where capture/pipeline.rs:240 puts
        // it. With both budgets at 0 it does nothing, which is the point: the
        // shape of the write path is held constant while the cap is taken off.
        clips::evict(&store, &policy).map_err(|e| format!("evict {i}: {e}"))?;

        if i % sample_every == 0 {
            // PEAK and not start-versus-end: eviction and FTS5 segment merges
            // are spiky, and a delta between two endpoints cannot see a spike
            // between them.
            let t = Instant::now();
            peak_kib = peak_kib.max(rss_kib()?);
            sample_secs += t.elapsed().as_secs_f64();
            samples += 1;
        }
    }
    let loop_secs = started.elapsed().as_secs_f64();
    let insert_secs = loop_secs - sample_secs;
    let end_kib = rss_kib()?;
    peak_kib = peak_kib.max(end_kib);

    let rows = clips::count(&store).map_err(|e| format!("count: {e}"))?;

    // **The one check that makes every number below mean anything.**
    //
    // With both budgets off the store must hold exactly what was asked for. If it
    // does not, something evicted, and then the flat memory line, the small
    // database and the fast searches are all true statements about a DIFFERENT,
    // smaller store — which is the most flattering possible way for this harness
    // to lie. A run with `--cap 999` at n = 100_000 would print a beautiful
    // result and the only tell would be a reader noticing the `rows` column.
    // This repository has found five silently-dead gates; an instrument whose
    // headline figures are void unless a human reads one column is the same
    // shape, so it fails here instead.
    if args.cap == 0 && args.byte_cap == 0 && rows != n {
        return Err(format!(
            "asked for {n} rows and the store holds {rows}: something trimmed with both \
             budgets off, so every figure for this rung describes a different store"
        ));
    }

    // Flavour bytes read here rather than through `clips::total_bytes`, which no
    // longer means this: it is the budget's measure, recorded separately below.
    let flavor_bytes: u64 = {
        let conn = store.conn();
        conn.query_row("SELECT COALESCE(SUM(byte_size), 0) FROM clip_flavors", [], |r| {
            r.get::<_, i64>(0)
        })
        .map_err(|e| format!("summing flavour bytes: {e}"))?
        .max(0) as u64
    };

    // Checkpoint before stat'ing, so the pages the WAL is holding are charged to
    // the database file rather than counted twice or lost. The `-wal` size after
    // a TRUNCATE checkpoint is also the honest answer to "how big is the WAL at
    // rest", which is not the same question as how big it gets mid-write.
    {
        let conn = store.conn();
        let _: i64 = conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
            .map_err(|e| format!("wal_checkpoint: {e}"))?;
    }

    let dbstat = read_dbstat(&store);
    let plans = read_plans(&store)?;
    let timings = time_searches(&store, args)?;
    // After the checkpoint, so the budget reads the same settled file the storage
    // table stats; before the eviction timing, which removes clips.
    let budget_bytes = clips::total_bytes(&store).map_err(|e| format!("total_bytes: {e}"))?;

    // **Sample again, because the read path is the only part that scales.**
    //
    // `end_kib` above is taken the instant the insert loop stops, so everything
    // from the checkpoint to the six timed searches ran unsampled — and the
    // index path still sorts every match into a temp b-tree whenever it cannot
    // read display order off the index (see `plans`; until migration 8 the
    // panel-open list did the same to every ROW), which is the single operation
    // here most likely to allocate at depth. Measured
    // against an independent instrument (`/usr/bin/time -l`, i.e. getrusage), the
    // pre-fix peak under-reported the true process maximum by 2.5 MiB at 10k,
    // 2.6 MiB at 100k and **6.1 MiB at 1M — a gap that grows with n**, which is
    // exactly the term a flatness claim must not be blind to. The conclusion
    // survived (rusage itself is flat: 18.3 -> 22.1 MiB for 100x the rows) but
    // the instrument was measuring the flat half and missing the sloped one.
    peak_kib = peak_kib.max(rss_kib()?);

    let (blob_bytes, blob_files) = walk_blobs(&clips::blob_root(&dir));
    let (db_bytes, wal_bytes, shm_bytes) = (
        file_bytes(&db_path),
        file_bytes(&dir.join("dibs.db-wal")),
        file_bytes(&dir.join("dibs.db-shm")),
    );
    // Last of all, after every file has been stat'ed: it removes the oldest clips —
    // the first of which is the spill-boundary control and its blob file — and
    // writes to the WAL, and every figure above is about the store as inserted. The
    // first run of this table timed it earlier and the storage table lost that blob
    // and gained half a MiB of WAL.
    let eviction = time_eviction(&store, args)?;
    // After that, for the same reason, and last because it stops the store's drain.
    let draining = time_draining(&store)?;

    let rung = Rung {
        n,
        sample_secs,
        samples,
        mix: args.mix.as_str(),
        rss_baseline_kib: baseline_kib,
        rss_peak_kib: peak_kib,
        rss_end_kib: end_kib,
        insert_secs,
        rows,
        pinned,
        flavor_bytes,
        budget_bytes,
        db_bytes,
        wal_bytes,
        shm_bytes,
        blob_bytes,
        blob_files,
        text_bytes,
        backfill_done,
        dbstat,
        plans,
        timings,
        eviction,
        draining,
    };
    Ok(rung)
}

/// Pin the spill boundary at the byte, and check this harness against the
/// production rule while doing it.
///
/// `capture::pipeline::store_flavors` decides with `if (bytes.len() as u64) <
/// INLINE_BLOB_MAX_BYTES`, so 65,535 is the last inline size and 65,536 is the
/// first spilling one. `clips::insert` does not make that decision — it records
/// whichever [`FlavorBytes`] the caller chose — so a harness that called
/// `insert` directly would silently build an all-inline store. These two clips
/// are the control that it has not.
///
/// A hard failure, not a report, and it is not a performance threshold: if it
/// trips, this harness has stopped reproducing the production write path and
/// every other number it prints is about a store the app would not have built.
fn check_spill_boundary(store: &Store, dir: &Path) -> Result<(), String> {
    let last_inline = INLINE_BLOB_MAX_BYTES - 1;
    let first_on_disk = INLINE_BLOB_MAX_BYTES;

    for (index, size) in [(0u64, last_inline), (1, first_on_disk)] {
        let id = clips::new_id();
        let bytes = vec![b'x'; size as usize];
        let flavor = store_flavor(dir, &id, 0, "public.utf8-plain-text", &bytes)?;
        let chose_inline = matches!(flavor.bytes, FlavorBytes::Inline(_));
        if chose_inline != (size < INLINE_BLOB_MAX_BYTES) {
            return Err(format!(
                "store_flavor put {size} bytes {}, which is not what \
                 capture/pipeline.rs:342's `< INLINE_BLOB_MAX_BYTES` decides",
                if chose_inline { "inline" } else { "on disk" }
            ));
        }
        let clip = NewClip {
            id: id.clone(),
            kind: ClipKind::Text,
            hash: format!("{:064x}", 0xB0400Du64 + index),
            preview_text: "spill boundary control".into(),
            source: source(),
            meta: serde_json::json!({}),
            flavors: vec![flavor],
            copied_at: iso8601(EPOCH_SECS),
        };
        clips::insert(store, &clip).map_err(|e| format!("spill control insert: {e}"))?;

        let read_back = clips::get(store, &id)
            .map_err(|e| format!("spill control read-back: {e}"))?
            .ok_or("spill control clip did not read back")?;
        let inline = read_back
            .flavors
            .first()
            .ok_or("spill control clip read back with no flavours")?
            .inline;
        let want = size < INLINE_BLOB_MAX_BYTES;
        if inline != want {
            return Err(format!(
                "a {size}-byte flavour read back inline={inline}, expected inline={want} \
                 (INLINE_BLOB_MAX_BYTES = {INLINE_BLOB_MAX_BYTES})"
            ));
        }
    }
    Ok(())
}

// ── the corpus ───────────────────────────────────────────────────────────────

/// 2026-01-01T00:00:00Z. A fixed base so `copied_at` is deterministic and
/// strictly increasing across a rung, which is what makes the `ORDER BY`s and
/// eviction's age ordering mean anything.
const EPOCH_SECS: i64 = 1_767_225_600;

fn source() -> ClipSource {
    ClipSource {
        bundle_id: Some("com.apple.Safari".into()),
        app_name: Some("Safari".into()),
    }
}

/// Build clip `i` of the corpus.
fn synth_clip(i: u64, args: &Args, dir: &Path, text_bytes: &mut u64) -> Result<NewClip, String> {
    let r = mix64(i);
    let at = iso8601(EPOCH_SECS + i as i64);
    // Hash is `UNIQUE` in the schema and 64 hex characters in production (a
    // sha256). Synthesised rather than computed: a real digest would be the same
    // 64 bytes per row and one more thing to go wrong, and dedupe is not what is
    // under measurement here.
    let hash = format!("{:064x}", mix64(i ^ 0xD15EA5E));

    let is_image = args.mix == Mix::Real && i % args.image_rate == 0;
    if is_image {
        let id = clips::new_id();
        let mut flavors = Vec::with_capacity(args.image_flavors);
        // `public.tiff` first, then PNG: macOS declares TIFF ahead of PNG for a
        // ⌘⇧4 screenshot, and the live blob directory held 50 `public-tiff.bin`
        // against 40 `public-png.bin`.
        let utis = ["public.tiff", "public.png", "public.jpeg", "public.utf8-plain-text"];
        for index in 0..args.image_flavors {
            let uti = utis[index % utis.len()];
            let bytes = vec![(index as u8).wrapping_add(0x41); args.image_bytes];
            flavors.push(store_flavor(dir, &id, index, uti, &bytes)?);
        }
        return Ok(NewClip {
            id,
            kind: ClipKind::Image,
            hash,
            // What `capture::pipeline::preview_text` synthesises for an image —
            // the only searchable thing such a clip has.
            preview_text: "TIFF image 2880×1800".into(),
            source: source(),
            meta: serde_json::json!({}),
            flavors,
            copied_at: at,
        });
    }

    let len = text_len(r);
    let body = synth_text(i, len, (i % CANARY_EVERY == FIRST_CORPUS_INDEX % CANARY_EVERY).then_some(CANARY));
    *text_bytes += body.len() as u64;
    // Kind rotates over the text-ish variants. It changes no byte of storage —
    // `kind` is one short string — but it keeps the corpus from being a single
    // kind, which the renderer's grouping and `DIBS-489`'s row shapes do care
    // about.
    const TEXT_KINDS: &[ClipKind] = &[
        ClipKind::Text,
        ClipKind::Url,
        ClipKind::Json,
        ClipKind::Code,
        ClipKind::Color,
        ClipKind::Email,
        ClipKind::GitSha,
        ClipKind::Number,
    ];
    Ok(NewClip {
        id: clips::new_id(),
        kind: TEXT_KINDS[(r >> 32) as usize % TEXT_KINDS.len()],
        hash,
        preview_text: preview(&body),
        source: source(),
        meta: serde_json::json!({}),
        flavors: vec![NewFlavor {
            uti: "public.utf8-plain-text".into(),
            bytes: FlavorBytes::Inline(body.into_bytes()),
        }],
        copied_at: at,
    })
}

/// `PREVIEW_TEXT_MAX_BYTES` is 4,096 and `capture::pipeline` truncates to it, so
/// a corpus whose previews were full-length would overstate the `clips` table.
fn preview(body: &str) -> String {
    let cap = dibs_lib::contracts::PREVIEW_TEXT_MAX_BYTES;
    if body.len() <= cap {
        return body.to_string();
    }
    let mut end = cap;
    while end > 0 && !body.is_char_boundary(end) {
        end -= 1;
    }
    body[..end].to_string()
}

/// The inline-or-file decision and the on-disk layout, reproducing
/// `capture::pipeline::store_flavors` (`capture/pipeline.rs:334-374`).
///
/// Duplicated rather than called because `store_flavors` and its `sanitize` are
/// private to that module and take a whole pasteboard read. The two facts that
/// must not drift are the strict `<` against `INLINE_BLOB_MAX_BYTES`
/// (`pipeline.rs:342`) and the `{index}-{sanitized_uti}.bin` filename
/// (`pipeline.rs:358`) — the existing test helper in `clips.rs` writes `0.bin`,
/// which production never does, so an orphan sweep walking a harness-built
/// directory would see different names. [`check_spill_boundary`] is the control
/// on the first; this comment is all there is on the second.
fn store_flavor(
    dir: &Path,
    id: &str,
    index: usize,
    uti: &str,
    bytes: &[u8],
) -> Result<NewFlavor, String> {
    if (bytes.len() as u64) < INLINE_BLOB_MAX_BYTES {
        return Ok(NewFlavor {
            uti: uti.to_string(),
            bytes: FlavorBytes::Inline(bytes.to_vec()),
        });
    }
    let blob_dir = clips::blob_dir_for(dir, id);
    std::fs::create_dir_all(&blob_dir).map_err(|e| format!("mkdir {}: {e}", blob_dir.display()))?;
    let sanitized: String = uti
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let path = blob_dir.join(format!("{index}-{sanitized}.bin"));
    std::fs::write(&path, bytes).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(NewFlavor {
        uti: uti.to_string(),
        bytes: FlavorBytes::OnDisk {
            path,
            byte_size: bytes.len() as u64,
        },
    })
}

/// `YYYY-MM-DDTHH:MM:SSZ` from a Unix second.
///
/// Reimplemented because `store::clips::iso8601` is private and
/// `clips::now_iso8601` cannot be given a time — and the timestamps must be
/// injected rather than read from the clock, or 100,000 clips all land in the
/// same second and no `ORDER BY` in the product means anything.
fn iso8601(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Howard Hinnant's civil-from-days, the same algorithm `clips.rs` uses.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        (rem / 60) % 60,
        rem % 60
    )
}

// ── reading the result off the store ─────────────────────────────────────────

fn file_bytes(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn walk_blobs(root: &Path) -> (u64, u64) {
    let mut bytes = 0;
    let mut files = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            match entry.file_type() {
                Ok(t) if t.is_dir() => stack.push(entry.path()),
                Ok(_) => {
                    files += 1;
                    bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
                }
                Err(_) => {}
            }
        }
    }
    (bytes, files)
}

/// Per-table page attribution, so the trigram index's share is *attributed*
/// rather than inferred.
///
/// `dbstat` is a compile-time option (`SQLITE_ENABLE_DBSTAT_VTAB`). The error is
/// returned and printed rather than swallowed: "dbstat is unavailable" and
/// "clip_search_data is 0 bytes" must not look the same in the output.
fn read_dbstat(store: &Store) -> Result<Vec<(String, u64)>, String> {
    let conn = store.conn();
    let mut stmt = conn
        .prepare("SELECT name, SUM(pgsize) FROM dbstat GROUP BY name ORDER BY 2 DESC")
        .map_err(|e| format!("{e}"))?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as u64)))
        .map_err(|e| format!("{e}"))?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| format!("{e}"))
}

/// `EXPLAIN QUERY PLAN` over the four statements `store::search` actually
/// prepares, read from [`search::statement_sql`] rather than transcribed.
///
/// This is the one depth measurement that is a claim about SQLite and not about
/// this laptop: a `USE TEMP B-TREE FOR ORDER BY` in `list_all` means every panel
/// open sorts the whole history before `LIMIT` applies, on any machine, at any
/// clip count. It needs no timing and cannot flake.
fn read_plans(store: &Store) -> Result<Vec<(String, Vec<String>)>, String> {
    let conn = store.conn();
    let mut out = Vec::new();
    for (name, sql) in search::statement_sql(SortBy::FirstCopiedAt) {
        let mut stmt = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .map_err(|e| format!("explaining {name}: {e}"))?;
        // Every statement carries bound parameters and rusqlite checks the count
        // even for an EXPLAIN, so bind one NULL per parameter rather than
        // inventing plausible-looking inputs. NULLs read the GENERIC plan: SQLite
        // re-plans after a bind only where the value could select a partial index,
        // which is how `scan_hits`'s `pinned = 1` once sorted unseen (see
        // `store::search::tests::plan`, which binds real values for that reason).
        // Since migration 8 `clips` has no partial index, so the generic plan is
        // the one that runs.
        let nulls = vec![rusqlite::types::Value::Null; stmt.parameter_count()];
        let rows = stmt
            .query_map(rusqlite::params_from_iter(nulls), |r| r.get::<_, String>(3))
            .map_err(|e| format!("explaining {name}: {e}"))?;
        let detail = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("explaining {name}: {e}"))?;
        out.push((name.to_string(), detail));
    }
    Ok(out)
}

/// Time the shapes `DIBS-082` names in prose, plus the empty query.
///
/// **This is a floor for the roadmap's keystroke-to-painted-row quantity, not
/// that quantity.** It is `store::search::search` wall time and excludes the
/// 60 ms `DEBOUNCE_MS` on `useClips.ts:62`, the IPC hop, serde, React and paint.
/// Report it under its own name or it will be quoted as the end-to-end figure.
fn time_searches(store: &Store, args: &Args) -> Result<Vec<Timing>, String> {
    // (shape, mode, query, sort, scaling law)
    //
    // Six shapes and not the five `DIBS-082`'s prose names, because the first run
    // of this harness showed that the two it calls "bounded" were measuring
    // nothing of the sort: a 1-character query and a common regex each found
    // their 50th hit within the first handful of rows and returned, so both read
    // under half a millisecond at every rung and neither walked anywhere near
    // `SCAN_MAX_ROWS`. The bounded scan's cost is a property of a query that
    // matches *rarely*, and only the sixth shape has one.
    //
    // And two under `lastCopiedAt`, because the index path has two costs and the
    // default sort only shows one of them: that order cannot be read off the front of
    // the index (a rowid says nothing about when a clip was LAST copied), so the
    // history is read in that order instead, bounded, and a query too sparse for the
    // bound still joins and sorts every match. Measuring only the default would hide
    // both exactly where a user who changed the setting would feel them.
    let shapes: [(&str, SearchMode, String, SortBy, &str); 10] = [
        (
            "empty (list_all)",
            SearchMode::Exact,
            String::new(),
            SortBy::FirstCopiedAt,
            "PAGE — read off idx_clips_pinned_<sort> in display order since migration 8, \
             stops at `limit`; the path every panel open takes (it SCANned and sorted every \
             row before)",
        ),
        (
            "empty, numberOfCopies",
            SearchMode::Exact,
            String::new(),
            SortBy::NumberOfCopies,
            "PAGE — under this sort nearly every clip ties at one copy, so a read that \
             stepped to the end of its run of ties read the whole history (3.7 s at 1M, the \
             verifier); the id as the index's third key makes the LIMIT a page. Run with few \
             pins to see it: pins fill the page and hide it",
        ),
        (
            "empty, lastCopiedAt",
            SearchMode::Exact,
            String::new(),
            SortBy::LastCopiedAt,
            "PAGE — read off idx_clips_pinned_last_copied",
        ),
        (
            "1 char",
            SearchMode::Exact,
            "e".into(),
            SortBy::FirstCopiedAt,
            "neither — under TRIGRAM_MIN_CHARS=3 so it scans, but matches almost every row and \
             stops at `limit`",
        ),
        (
            "3 char",
            SearchMode::Exact,
            "the".into(),
            SortBy::FirstCopiedAt,
            "PAGE — read newest-first off the index and checked (indexed_hits_newest); it \
             joined and sorted every match before",
        ),
        (
            "3 char, lastCopiedAt",
            SearchMode::Exact,
            "the".into(),
            SortBy::LastCopiedAt,
            "PAGE — ordered_indexed_hits: no index gives this order, so the history is read in \
             it, bounded like the scan, and a query this common fills the page within a few \
             hundred rows. Every match joined and sorted before (661 ms at 1M, the verifier)",
        ),
        (
            "60 char, lastCopiedAt",
            SearchMode::Exact,
            CANARY.into(),
            SortBy::LastCopiedAt,
            "CAPPED then MATCHES — one hit per 1000 rows cannot fill a page inside the bound, \
             so the ordered read spends it and indexed_hits_sorted answers: the worst case, \
             the scan's bound plus a sort of few matches",
        ),
        (
            "60 char phrase",
            SearchMode::Exact,
            CANARY.into(),
            SortBy::FirstCopiedAt,
            "MATCHES — one planted hit per 1000 rows, so a page of its hits spans past \
             newest_span(limit), the walk gives up proving and indexed_hits_sorted \
             answers; grows with the hits, not the history",
        ),
        (
            "regex, common",
            SearchMode::Regex,
            r"20\d\d-\d\d-\d\d".into(),
            SortBy::FirstCopiedAt,
            "neither — regex never reaches FTS5, but matches often and stops at `limit`",
        ),
        (
            "regex, no match",
            SearchMode::Regex,
            r"zzqx[0-9]{7}".into(),
            SortBy::FirstCopiedAt,
            "ROWS then CAPPED — the only shape that actually walks the scan, to \
             SCAN_MAX_ROWS=20000 / SCAN_MAX_BYTES=16MiB",
        ),
    ];

    let mut out = Vec::new();
    for &limit in &args.limits {
    for (shape, mode, query, sort, law) in shapes.iter().cloned() {
        // One warm-up, discarded: the first call pays statement preparation and
        // page-cache misses that no keystroke after the first one pays.
        let warm = search::search(store, mode, &query, sort, limit)
            .map_err(|e| format!("search {shape:?}: {e}"))?;
        let mut samples = Vec::with_capacity(args.reps);
        for _ in 0..args.reps {
            let t = Instant::now();
            let got = search::search(store, mode, &query, sort, limit)
                .map_err(|e| format!("search {shape:?}: {e}"))?;
            samples.push(t.elapsed());
            std::hint::black_box(got);
        }
        samples.sort_unstable();
        out.push(Timing {
            shape,
            limit,
            mode: mode_name(mode),
            query: query.clone(),
            median_ms: ms(samples[samples.len() / 2]),
            min_ms: ms(samples[0]),
            max_ms: ms(samples[samples.len() - 1]),
            returned: warm.len(),
            law,
        });
    }
    }
    Ok(out)
}

fn mode_name(mode: SearchMode) -> &'static str {
    match mode {
        SearchMode::Exact => "exact",
        SearchMode::Fuzzy => "fuzzy",
        SearchMode::Regex => "regex",
        SearchMode::Mixed => "mixed",
    }
}

/// Time the byte budget the way `capture/pipeline.rs` runs it: `evict` after a
/// capture, under a policy whose only budget is bytes. See [`Eviction`].
fn time_eviction(store: &Store, args: &Args) -> Result<Eviction, String> {
    let mut check = Vec::with_capacity(args.reps);
    for _ in 0..args.reps {
        let t = Instant::now();
        let total = clips::total_bytes(store).map_err(|e| format!("total_bytes: {e}"))?;
        check.push(t.elapsed());
        std::hint::black_box(total);
    }
    check.sort_unstable();

    let mut pass = Vec::with_capacity(args.reps);
    let mut removed = 0usize;
    for _ in 0..args.reps {
        let total = clips::total_bytes(store).map_err(|e| format!("total_bytes: {e}"))?;
        let policy = EvictionPolicy {
            max_items: 0,
            max_total_bytes: total.saturating_sub(1).max(1),
            purge_after_days: 0,
        };
        let t = Instant::now();
        let report = clips::evict(store, &policy).map_err(|e| format!("evict at budget: {e}"))?;
        pass.push(t.elapsed());
        removed += report.removed_ids.len();
    }
    pass.sort_unstable();

    let total = clips::total_bytes(store).map_err(|e| format!("total_bytes: {e}"))?;
    let over = EvictionPolicy {
        max_items: 0,
        max_total_bytes: total.saturating_sub(4 << 20).max(1),
        purge_after_days: 0,
    };
    let t = Instant::now();
    let first = clips::evict(store, &over).map_err(|e| format!("evict 4 MiB over: {e}"))?;
    let over_ms = ms(t.elapsed());
    let (mut settle_passes, mut settle_max_ms, mut backlog) = (0usize, 0f64, first.backlog);
    while backlog && settle_passes < 10_000 {
        let t = Instant::now();
        let report = clips::evict(store, &over).map_err(|e| format!("evict backlog: {e}"))?;
        settle_max_ms = settle_max_ms.max(ms(t.elapsed()));
        settle_passes += 1;
        backlog = report.backlog;
    }

    Ok(Eviction {
        check_ms: ms(check[check.len() / 2]),
        at_budget_ms: ms(pass[pass.len() / 2]),
        removed_per_pass: removed as f64 / args.reps.max(1) as f64,
        over_ms,
        over_removed: first.removed_ids.len(),
        settle_passes,
        settle_max_ms,
    })
}

/// See [`Draining`]. The backlog is 64 MiB of short text over the byte budget — the
/// verifier's shape — which at these depths the drain does not finish inside the window.
fn time_draining(store: &Store) -> Result<Draining, String> {
    const BACKLOG: u64 = 64 << 20;
    let total = clips::total_bytes(store).map_err(|e| format!("total_bytes: {e}"))?;
    let roomy = EvictionPolicy { max_total_bytes: total + (1 << 30), ..EvictionPolicy::UNLIMITED };
    let idle = sample_latency(store, roomy, Duration::from_secs(8), 0)?;

    let over = EvictionPolicy {
        max_total_bytes: total.saturating_sub(BACKLOG).max(1),
        ..EvictionPolicy::UNLIMITED
    };
    let (during, (wall, pass_ms, removed)) = std::thread::scope(|scope| {
        let drain = scope.spawn(move || {
            let began = Instant::now();
            let started = std::cell::Cell::new(None::<Instant>);
            let mut pass_ms = Vec::new();
            let mut removed = 0usize;
            clips::run_drain(
                store,
                || {
                    started.set(Some(Instant::now()));
                    over
                },
                |report| {
                    if let Some(at) = started.get() {
                        pass_ms.push(ms(at.elapsed()));
                    }
                    removed += report.removed_ids.len();
                },
                Duration::from_millis(25),
                Duration::from_secs(60 * 60),
            );
            (began.elapsed(), pass_ms, removed)
        });
        std::thread::sleep(Duration::from_millis(300));
        let during = sample_latency(store, over, Duration::from_secs(15), 1_000_000);
        store.stop_drain();
        (during, drain.join().expect("the drain thread panicked"))
    });
    let during = during?;
    let busy = pass_ms.iter().sum::<f64>() / ms(wall).max(1.0);
    Ok(Draining { idle, during, pass_ms, busy, removed, backlog_bytes: BACKLOG })
}

fn sample_latency(
    store: &Store,
    policy: EvictionPolicy,
    window: Duration,
    first: u64,
) -> Result<Latency, String> {
    let mut lat = Latency::default();
    let end = Instant::now() + window;
    let mut round = 0u64;
    while Instant::now() < end {
        let t = Instant::now();
        search::search(store, SearchMode::Exact, "", SortBy::FirstCopiedAt, 200)
            .map_err(|e| format!("panel open: {e}"))?;
        lat.open.push(ms(t.elapsed()));
        std::thread::sleep(Duration::from_millis(17));
        let t = Instant::now();
        search::search(store, SearchMode::Exact, "the", SortBy::FirstCopiedAt, 200)
            .map_err(|e| format!("search: {e}"))?;
        lat.search.push(ms(t.elapsed()));
        std::thread::sleep(Duration::from_millis(17));
        if round % 3 == 0 {
            let text = format!("a capture while the drain runs, number {}", first + round);
            let clip = NewClip {
                id: clips::new_id(),
                kind: ClipKind::Text,
                hash: format!("drain-{}-{}", first + round, clips::new_id()),
                preview_text: text.clone(),
                source: source(),
                meta: serde_json::json!({}),
                flavors: vec![NewFlavor {
                    uti: "public.utf8-plain-text".into(),
                    bytes: FlavorBytes::Inline(text.into_bytes()),
                }],
                copied_at: clips::now_iso8601(),
            };
            let t = Instant::now();
            clips::insert(store, &clip).map_err(|e| format!("insert: {e}"))?;
            lat.insert.push(ms(t.elapsed()));
            clips::evict(store, &policy).map_err(|e| format!("evict: {e}"))?;
            lat.capture.push(ms(t.elapsed()));
        }
        std::thread::sleep(Duration::from_millis(17));
        round += 1;
    }
    Ok(lat)
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1_000.0
}

// ── the table a human reads ──────────────────────────────────────────────────

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn print_tables(rungs: &[Rung], args: &Args) {
    println!("\n══ STORAGE ═════════════════════════════════════════════════════════════");
    println!(
        "method: PRAGMA wal_checkpoint(TRUNCATE), then stat dibs.db / -wal / -shm, \
         then walk blobs/ . mix={}, cap={} byte_cap={}",
        args.mix.as_str(),
        args.cap,
        args.byte_cap
    );
    println!(
        "{:>9}  {:>7}  {:>10}  {:>9}  {:>9}  {:>11}  {:>7}  {:>9}",
        "rows", "pinned", "db MiB", "wal MiB", "shm MiB", "blobs MiB", "files", "B/clip"
    );
    for r in rungs {
        println!(
            "{:>9}  {:>7}  {:>10.1}  {:>9.1}  {:>9.1}  {:>11.1}  {:>7}  {:>9.0}",
            r.rows,
            r.pinned,
            mib(r.db_bytes),
            mib(r.wal_bytes),
            mib(r.shm_bytes),
            mib(r.blob_bytes),
            r.blob_files,
            (r.sqlite_bytes() + r.blob_bytes) as f64 / r.rows.max(1) as f64
        );
    }
    println!(
        "\nratio of total bytes to plain-text bytes — the repository's own estimate is 1 row copy"
    );
    println!(
        "+ 1 FTS content copy + a trigram index \"roughly 3-5x the text\" (migrations.rs:250-257),"
    );
    println!("so about 5-7x is expected for an all-text store. Blobs are stored at full size.");
    println!("{:>9}  {:>12}  {:>12}  {:>8}", "rows", "text MiB", "total MiB", "x text");
    for r in rungs {
        let total = r.sqlite_bytes() + r.blob_bytes;
        println!(
            "{:>9}  {:>12.1}  {:>12.1}  {:>8.2}",
            r.rows,
            mib(r.text_bytes),
            mib(total),
            total as f64 / r.text_bytes.max(1) as f64
        );
    }
    println!(
        "\nclips inside the shipped 2 GiB clipboard.maxTotalBytes default, extrapolated from"
    );
    println!("this rung's measured bytes per clip, against what the budget is enforced on:");
    println!("clips::total_bytes, read after the checkpoint. Flavour bytes are shown beside it");
    println!("because until the budget counted the database they were the same number.");
    println!(
        "{:>9}  {:>14}  {:>13}  {:>16}  {:>18}  {:>14}",
        "rows", "flavour B/clip", "budget B/clip", "clips in 2 GiB", "disk at that many", "disk / budget"
    );
    for r in rungs {
        let per_flavour = r.flavor_bytes as f64 / r.rows.max(1) as f64;
        let per_budget = r.budget_bytes as f64 / r.rows.max(1) as f64;
        let per_disk = (r.sqlite_bytes() + r.blob_bytes) as f64 / r.rows.max(1) as f64;
        let budget = 2.0 * (1u64 << 30) as f64;
        let clips_in_budget = budget / per_budget.max(1.0);
        println!(
            "{:>9}  {:>14.0}  {:>13.0}  {:>16.0}  {:>15.1} GiB  {:>13.2}x",
            r.rows,
            per_flavour,
            per_budget,
            clips_in_budget,
            clips_in_budget * per_disk / (1u64 << 30) as f64,
            per_disk / per_budget.max(1.0)
        );
    }
    println!("THE LAST COLUMN IS A FINDING, NOT A RATIO FOR INTEREST: how much disk one byte of");
    println!("budget admits. 6a51157 measured 13.85x at 100,000 all-text clips, when the budget");
    println!("was `SUM(byte_size) FROM clip_flavors` — no trigram index, no second and third copy");
    println!("of the text, no uuid key or hash index. Near 1.0x means the budget counts what the");
    println!("disk holds; the remainder is the WAL and SQLite's free pages, which it does not.");

    println!("\n══ EVICTION AT THE BUDGET ══════════════════════════════════════════════");
    println!("method: median of {} calls each, after the searches. `check` is clips::total_bytes,", args.reps);
    println!("which evict reads after EVERY capture while maxTotalBytes is on (the default). `pass`");
    println!("is one evict with the byte budget one byte under the store's total — the steady state");
    println!("of a history at its budget, where each capture pushes it over by about one clip.");
    println!("{:>9}  {:>12}  {:>12}  {:>16}", "rows", "check ms", "pass ms", "removed / pass");
    for r in rungs {
        println!(
            "{:>9}  {:>12.2}  {:>12.2}  {:>16.2}",
            r.rows, r.eviction.check_ms, r.eviction.at_budget_ms, r.eviction.removed_per_pass
        );
    }
    println!("\none capture 4 MiB over the budget (a screenshot over short text), then the later");
    println!("passes that clear what it left, as the next captures would run them:");
    println!(
        "{:>9}  {:>12}  {:>12}  {:>14}  {:>16}",
        "rows", "pass ms", "removed", "later passes", "slowest later ms"
    );
    for r in rungs {
        println!(
            "{:>9}  {:>12.2}  {:>12}  {:>14}  {:>16.2}",
            r.rows,
            r.eviction.over_ms,
            r.eviction.over_removed,
            r.eviction.settle_passes,
            r.eviction.settle_max_ms
        );
    }

    println!("\n══ LATENCY WHILE THE DRAIN RUNS ════════════════════════════════════════");
    println!("method: one round every ~50 ms — panel open (empty query, firstCopiedAt, 200), a");
    println!("3-char exact search, and every third round a capture (clips::insert, then clips::evict");
    println!("as capture/pipeline.rs runs it) — for 8 s with no backlog and no drain, then for 15 s");
    println!("while clips::run_drain (gap 25 ms) works through a byte backlog. ms, profile {PROFILE}.");
    for r in rungs {
        let d = &r.draining;
        println!("\n{} rows, mix {}:", r.rows, r.mix);
        println!("  {:<34} {:>8} {:>8} {:>8} {:>6}", "", "p50", "p90", "max", "n");
        for (when, lat) in [("no backlog, no drain", &d.idle), ("drain clearing the backlog", &d.during)] {
            for (what, v) in [
                ("panel open", &lat.open),
                ("3-char search", &lat.search),
                ("insert", &lat.insert),
                ("capture (insert + evict)", &lat.capture),
            ] {
                println!(
                    "  {:<34} {:>8.1} {:>8.1} {:>8.1} {:>6}",
                    format!("{when}: {what}"),
                    percentile(v, 0.5),
                    percentile(v, 0.9),
                    percentile(v, 1.0),
                    v.len()
                );
            }
        }
        println!(
            "  drain: {} passes over a {} MiB backlog, {} clips removed; a pass p50 {:.1} ms, \
             p90 {:.1}, max {:.1}; the store busy {:.0}% of the time",
            d.pass_ms.len(),
            d.backlog_bytes >> 20,
            d.removed,
            percentile(&d.pass_ms, 0.5),
            percentile(&d.pass_ms, 0.9),
            percentile(&d.pass_ms, 1.0),
            100.0 * d.busy
        );
    }

    println!("\n══ PER-TABLE ATTRIBUTION ═══════════════════════════════════════════════");
    println!("method: SELECT name, SUM(pgsize) FROM dbstat GROUP BY name");
    for r in rungs {
        println!("\n{} rows, mix {}:", r.rows, r.mix);
        match &r.dbstat {
            Err(err) => println!("  dbstat UNAVAILABLE — not zero, unavailable: {err}"),
            Ok(entries) => {
                // Top twelve and a tail count. The schema has ~40 named objects
                // (notes, conversations, latches and their indexes all live in
                // the same file) and printing every one at 0.0 MiB buries the
                // four that decide the answer. The tail is counted, not dropped.
                const SHOWN: usize = 12;
                for (name, bytes) in entries.iter().take(SHOWN) {
                    println!(
                        "  {name:<28} {:>9.1} MiB  {:>5.1}%",
                        mib(*bytes),
                        100.0 * *bytes as f64 / r.db_bytes.max(1) as f64
                    );
                }
                if entries.len() > SHOWN {
                    let rest: u64 = entries.iter().skip(SHOWN).map(|(_, b)| *b).sum();
                    println!(
                        "  {:<28} {:>9.1} MiB  {:>5.1}%   ({} further objects)",
                        "(everything else)",
                        mib(rest),
                        100.0 * rest as f64 / r.db_bytes.max(1) as f64,
                        entries.len() - SHOWN
                    );
                }
                let trigram: u64 = entries
                    .iter()
                    .filter(|(name, _)| name.starts_with("clip_search"))
                    .map(|(_, b)| *b)
                    .sum();
                println!(
                    "  → clip_search* (the trigram index and its stored content) is {:.1} MiB, \
                     {:.0}% of the database",
                    mib(trigram),
                    100.0 * trigram as f64 / r.db_bytes.max(1) as f64
                );
            }
        }
    }

    println!("\n══ MEMORY ══════════════════════════════════════════════════════════════");
    println!(
        "method: `ps -o rss= -p <self>` (KiB) in a process doing nothing else, sampled during \
         the insert"
    );
    println!("loop and reported as a PEAK. A failed read exits non-zero; it does not skip.");
    println!("NOT the webview. The WebKit content process is a different pid and needs a human.");
    println!(
        "{:>9}  {:>12}  {:>12}  {:>12}  {:>14}",
        "rows", "baseline MiB", "peak MiB", "end MiB", "peak growth MiB"
    );
    for r in rungs {
        println!(
            "{:>9}  {:>12.1}  {:>12.1}  {:>12.1}  {:>14.1}",
            r.rows,
            r.rss_baseline_kib as f64 / 1024.0,
            r.rss_peak_kib as f64 / 1024.0,
            r.rss_end_kib as f64 / 1024.0,
            r.rss_peak_kib.saturating_sub(r.rss_baseline_kib) as f64 / 1024.0
        );
    }

    println!("\n══ INSERT ══════════════════════════════════════════════════════════════");
    println!(
        "method: Instant::now around the whole loop, clips::insert + clips::evict per clip, \
         profile {PROFILE}"
    );
    println!(
        "the RSS sampler forks `ps`, so its own wall time is measured and SUBTRACTED here; the"
    );
    println!("last two columns show how big that subtraction was, because it was not small.");
    println!(
        "{:>9}  {:>11}  {:>13}  {:>13}  {:>10}  {:>9}",
        "rows", "insert s", "us/clip", "clips/s", "sampler s", "samples"
    );
    for r in rungs {
        println!(
            "{:>9}  {:>11.2}  {:>13.0}  {:>13.0}  {:>10.2}  {:>9}",
            r.rows,
            r.insert_secs,
            r.insert_secs * 1e6 / r.rows.max(1) as f64,
            r.rows as f64 / r.insert_secs.max(1e-9),
            r.sample_secs,
            r.samples
        );
    }

    println!("\n══ STORE-LEVEL SEARCH ══════════════════════════════════════════════════");
    println!(
        "method: median of {} timed calls to store::search::search after one discarded warm-up,",
        args.reps
    );
    println!(
        "limits={:?} (useClips PAGE, and one scroll), sort=firstCopiedAt unless the shape \
         names another, profile {PROFILE}.",
        args.limits
    );
    println!("THIS IS A FLOOR FOR keystroke-to-first-painted-row, NOT THAT QUANTITY. It excludes");
    println!("the 60 ms DEBOUNCE_MS (useClips.ts:62), the IPC hop, serde, React and paint.");
    for r in rungs {
        println!("\n{} rows, mix {}:", r.rows, r.mix);
        println!(
            "  {:<22} {:>5} {:<6} {:>9} {:>9} {:>9} {:>8}  scales with",
            "shape", "limit", "mode", "median", "min", "max", "returned"
        );
        for t in &r.timings {
            println!(
                "  {:<22} {:>5} {:<6} {:>8.2}ms {:>8.2}ms {:>8.2}ms {:>8}  {}",
                t.shape, t.limit, t.mode, t.median_ms, t.min_ms, t.max_ms, t.returned, t.law
            );
        }
    }

    println!("\n══ QUERY PLANS ═════════════════════════════════════════════════════════");
    println!("method: EXPLAIN QUERY PLAN over search::statement_sql(FirstCopiedAt) — the strings");
    println!("store::search prepares, not a transcription. A claim about SQLite, not this laptop.");
    for r in rungs {
        println!("\n{} rows, mix {}:", r.rows, r.mix);
        for (name, plan) in &r.plans {
            let temp = plan.iter().any(|line| line.contains("TEMP B-TREE"));
            println!("  {name}  temp_b_tree={temp}");
            for line in plan {
                println!("      {line}");
            }
        }
    }

    println!("\n══ CONTROLS ════════════════════════════════════════════════════════════");
    for r in rungs {
        println!(
            "  {} rows: clip_search_backfill.done = {} (1 means no backfill ran inside the \
             measurement)",
            r.rows, r.backfill_done
        );
    }
    println!(
        "  spill boundary: a {}-byte flavour read back inline and a {}-byte one read back \
         on disk, at every rung",
        INLINE_BLOB_MAX_BYTES - 1,
        INLINE_BLOB_MAX_BYTES
    );
    println!("  rss: every read parsed; a failure would have exited non-zero before this line.");
    println!("\n# NO THRESHOLD IS ASSERTED. There is no committed depth budget to assert against:");
    println!("# clips.rs's `growth_mib < 256` is about a 999-cap in-memory store, and every");
    println!("# number in DIBS-491 is PROPOSED. These are figures for a decision, not a gate.");
}
