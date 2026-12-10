//! Chaos for time: the wall clock jumping backwards and forwards while Dibs runs — an NTP
//! correction, a Mac whose battery died, a user fixing the date, a VM restored from a snapshot.
//!
//! Every decision that reads the clock takes it as an argument (`evict_at`, `purge_trash_at`,
//! `undo`, `frecency::factor`, `Updates::with_clock`), so these tests move it freely. What must
//! hold: a jump never makes Dibs erase more than the jump itself explains, never sends the
//! update check into a loop, and never makes a learned ranking or ⌘Z do something the user did
//! not ask for. The log rolls over by size, not by date (`diagnostics::RotatingLog`), so it has
//! no clock to confuse.

mod chaos;

use chaos::Rng;
use dibs_lib::capture::{capture_once, CaptureOutcome};
use dibs_lib::platform::fake::{FakeClipboard, FakeFocusedApp};
use dibs_lib::settings::Settings;
use dibs_lib::store::clips::{self, EvictionPolicy};
use dibs_lib::store::{trash, Store};
use dibs_lib::updates::{
    is_automatic_check_due, CheckFailure, CheckResult, InstallFailure, InstallStep, LastCheck, Offer, Swapped,
    Trigger, UpdateSource, Updates,
};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DAY: u64 = 86_400;

fn at(secs: i64) -> SystemTime {
    if secs >= 0 {
        UNIX_EPOCH + Duration::from_secs(secs as u64)
    } else {
        UNIX_EPOCH - Duration::from_secs(secs.unsigned_abs())
    }
}

fn history(n: usize) -> (tempfile::TempDir, Store, Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("dibs.db")).unwrap();
    let settings = Settings::load(dir.path());
    let clipboard = FakeClipboard::new();
    let app = FakeFocusedApp::with_app("com.example.chaos", "Chaos");
    let mut ids = Vec::new();
    for i in 0..n {
        clipboard.set_text(&format!("clip {i}"));
        if let Some(CaptureOutcome::Inserted { clip, .. }) =
            capture_once(&clipboard, &app, &store, &settings, dir.path()).unwrap()
        {
            ids.push(clip.id);
        }
    }
    (dir, store, ids)
}

// ── Retention ──────────────────────────────────────────────────────────────────────────────────

/// A clock that jumps backwards — by a day or by decades, to before 1970 — must not make the age
/// budget or the delete window's purge take anything: every clip is then "from the future", and
/// the only safe reading of that is "young". A jump forwards takes what the age budget says is
/// old at the new time, and never a pinned clip. That is the budget doing what it was set to do
/// with the time it was given — which is why `clipboard.purgeAfterDays` is off by default.
#[test]
fn a_clock_jump_never_makes_retention_take_a_pinned_clip_or_anything_at_all_going_backwards() {
    let (_dir, store, ids) = history(30);
    clips::set_pinned(&store, &ids[0], true).unwrap();
    for id in &ids[20..25] {
        clips::delete(&store, id).unwrap();
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
    let aged = EvictionPolicy { max_items: 0, max_total_bytes: 0, purge_after_days: 1 };

    for back in [DAY as i64, 400 * DAY as i64, 60 * 365 * DAY as i64, now + 10 * DAY as i64] {
        let then = at(now - back);
        let evicted = clips::evict_at(&store, &aged, then).unwrap();
        assert!(evicted.removed_ids.is_empty(), "{back} s back, the age budget took {:?}", evicted.removed_ids);
        let purged = trash::purge_trash_at(&store, 1, then).unwrap();
        assert!(purged.removed_ids.is_empty(), "{back} s back, the purge took {:?}", purged.removed_ids);
    }
    assert_eq!(chaos::ids(&store).len(), 30);

    // Forwards a year: the age budget takes the unpinned live clips, the purge the held ones —
    // and never the pin. Run to completion, as the drain would.
    let later = at(now + 365 * DAY as i64);
    while !clips::evict_at(&store, &aged, later).unwrap().removed_ids.is_empty() {}
    trash::purge_trash_at(&store, 1, later).unwrap();
    let left = chaos::ids(&store);
    assert!(left.contains(&ids[0]), "a pinned clip was taken by a clock jump");
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(chaos::audit(&store).is_empty(), "{:?}", chaos::audit(&store));
}

/// ⌘Z puts back the newest delete. With the clock gone back between two deletes, the one the
/// user made a moment ago carries the *earlier* stamp — so a ⌘Z that read "newest" off the
/// stamps would bring back the older delete and leave the one they meant in the window.
///
/// **A known defect, not fixed, and why.** It fails today: `store::trash` uses one wall-clock
/// stamp per batch as both its order and its expiry. Ordering by anything else without
/// lengthening the window a deleted clip is held — the promise DIBS-M55 makes — needs a batch
/// sequence beside the stamp, which is a migration, and the next migration number is held for
/// sync (`lib.rs`). Stamping the new batch after the newest one instead would hold it as long
/// past its window as the clock jumped. Needs a decision; recorded in
/// `docs/superpowers/chaos-native-checklist.md` with the other open findings.
#[test]
#[ignore = "known defect: ⌘Z orders delete batches by wall-clock stamp (see the comment); run by scripts/chaos.sh --known"]
fn undo_after_the_clock_went_back_puts_back_the_delete_the_user_just_made() {
    let (dir, store, ids) = history(4);
    let settings = Settings::load(dir.path());
    let (earlier, latest) = (&ids[1], &ids[2]);
    // The first delete was made while the clock was an hour ahead.
    clips::delete(&store, earlier).unwrap();
    let ahead = trash::stamp(SystemTime::now() + Duration::from_secs(3_600));
    store.conn().execute("UPDATE clips SET deleted_at = ?1 WHERE id = ?2", rusqlite::params![ahead, earlier]).unwrap();
    // The clock is corrected, and the user deletes another clip and presses ⌘Z at once.
    clips::delete(&store, latest).unwrap();
    let undone = trash::undo(
        &store,
        trash::keep_days(&settings),
        &EvictionPolicy::from_settings(&settings),
        SystemTime::now(),
    )
    .unwrap();

    let back: Vec<&str> = undone.restored.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(back, [latest.as_str()], "⌘Z put back an older delete instead of the one just made");
}

// ── The update check ───────────────────────────────────────────────────────────────────────────

/// A source that answers every check at once and counts them.
struct Counting {
    checks: AtomicUsize,
}

#[async_trait::async_trait]
impl UpdateSource for Counting {
    async fn check(&self) -> Result<Option<Offer>, (CheckFailure, String)> {
        let n = self.checks.fetch_add(1, Ordering::SeqCst);
        // Alternate between the outcomes, which have different retry intervals.
        if n % 2 == 0 {
            Ok(None)
        } else {
            Err((CheckFailure::Unreachable, "offline".into()))
        }
    }
    async fn install(&self, _: &str, _: &(dyn Fn(InstallStep) + Send + Sync)) -> Result<Swapped, (InstallFailure, String)> {
        Err((InstallFailure::Install, "not in this test".into()))
    }
    fn bundle_intact(&self) -> bool {
        true
    }
}

/// The scheduler wakes every ten minutes and asks `is_due`. Over a simulated year of ticks with
/// the clock jumping by minutes to decades in both directions, a check may follow a jump — one —
/// but two ticks in a row with no jump between them must never both check: that would be the
/// loop `RETRY_AFTER_UNREACHABLE` exists to prevent, against a server the user did not ask
/// Dibs to hammer.
#[test]
fn the_update_scheduler_checks_at_most_once_per_clock_jump_and_never_in_a_loop() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let settings = Arc::new(Settings::load(dir.path()));
    let clock = Arc::new(AtomicI64::new(1_800_000_000));
    let source = Arc::new(Counting { checks: AtomicUsize::new(0) });
    let updates = {
        let clock = clock.clone();
        Updates::new(source.clone() as Arc<dyn UpdateSource>, settings, "0.1.9".into(), None, |_| {})
            .with_clock(move || at(clock.load(Ordering::SeqCst)))
    };
    let mut rng = Rng::from_env("update-clock");
    let mut previous_checked = false;
    let mut jumped = false;
    for _ in 0..(365 * 24 * 6) {
        if rng.range(0, 200) == 0 {
            let by = rng.range(60, 30 * 365 * DAY) as i64;
            let sign = if rng.range(0, 2) == 0 { -1 } else { 1 };
            clock.fetch_add(sign * by, Ordering::SeqCst);
            jumped = true;
        } else {
            clock.fetch_add(600, Ordering::SeqCst);
        }
        let due = updates.is_due();
        if due {
            runtime.block_on(updates.check(Trigger::Automatic));
        }
        assert!(
            !(due && previous_checked && !jumped),
            "two checks ten minutes apart with no clock jump between them, at {}",
            clock.load(Ordering::SeqCst)
        );
        previous_checked = due;
        jumped = false;
    }
    let checks = source.checks.load(Ordering::SeqCst);
    // A year of daily checks with some two-hour retries and one per jump is a few hundred.
    assert!(checks < 365 * 13, "{checks} checks in a simulated year");
}

/// A clock that reads before 1970 — a Mac whose clock battery died, before it reaches a time
/// server — is still one check and then the ordinary wait, not a check on every tick.
#[test]
fn a_clock_before_1970_does_not_turn_the_update_check_into_a_loop() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(AtomicI64::new(-10 * 365 * DAY as i64));
    let source = Arc::new(Counting { checks: AtomicUsize::new(0) });
    let updates = {
        let clock = clock.clone();
        Updates::new(source.clone() as Arc<dyn UpdateSource>, Arc::new(Settings::load(dir.path())), "0.1.9".into(), None, |_| {})
            .with_clock(move || at(clock.load(Ordering::SeqCst)))
    };
    for _ in 0..36 {
        if updates.is_due() {
            runtime.block_on(updates.check(Trigger::Automatic));
        }
        clock.fetch_add(600, Ordering::SeqCst);
    }
    let checks = source.checks.load(Ordering::SeqCst);
    assert!(checks <= 1, "{checks} checks in six hours of a clock that reads 1960");
}

/// The pure half, at the edges: a last check stamped in the future (the clock went back past
/// it) is due once, and one at the epoch, or one from a clock before 1970, cannot overflow.
#[test]
fn whether_a_check_is_due_has_an_answer_for_any_two_instants() {
    let edges = [0u64, 1, 1_800_000_000_000, u64::MAX / 2, u64::MAX];
    for last in edges {
        for now in [at(-1_000_000), at(0), at(1_800_000_000), at(i64::MAX / 4)] {
            for result in [CheckResult::UpToDate, CheckResult::Failed { failure: CheckFailure::Unreachable, detail: String::new() }] {
                let check = LastCheck { at_ms: last, result };
                let _ = std::panic::catch_unwind(|| is_automatic_check_due(true, Some(&check), now))
                    .unwrap_or_else(|_| panic!("is_automatic_check_due panicked at last={last} now={now:?}"));
            }
        }
    }
}

// ── Learned ranking ────────────────────────────────────────────────────────────────────────────

/// Frecency multiplies a match's score; a use stamped in the future (the clock went back) or in
/// the deep past must leave it a finite number between neutral and the cap, or one bad row pins
/// an action to the top of ⌘K forever.
#[test]
fn frecency_stays_between_neutral_and_its_cap_for_any_clock() {
    use dibs_lib::actions::frecency::{factor, Usage, FRECENCY_MAX};
    let instants = [at(-10_000_000_000), at(0), at(1_800_000_000), at(1_800_000_000 + 100 * 365 * DAY as i64)];
    for used in instants {
        for now in instants {
            for count in [0u32, 1, 1_000, u32::MAX] {
                let f = factor(Some(&Usage { count, last_used_at: used }), now);
                assert!(f.is_finite() && (1.0..=FRECENCY_MAX).contains(&f), "count {count}, used {used:?}, now {now:?}: {f}");
            }
        }
    }
}
