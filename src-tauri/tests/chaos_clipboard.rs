//! Chaos for capture: the pasteboard as a hostile peer.
//!
//! macOS gives Dibs a counter and a pasteboard any process can write at any moment, and every
//! test here is a way that peer misbehaves — a storm of thousands of changes a second, a 100 MB
//! image, a 10 MB string, flavours that are empty, not UTF-8, declared and then absent, or that
//! panic on read, a counter that wraps or runs backwards, and a pasteboard that changes between
//! Dibs reading its type list and reading its bytes. What must hold throughout: nothing is
//! captured twice, nothing the user left on the pasteboard is lost, memory stays bounded by the
//! limits, the poller never stalls, and the privacy gate's verdict is about the bytes it lets in.
//!
//! Everything runs against `platform::fake`, with no pasteboard of the machine's own.

mod chaos;

use dibs_lib::capture::{capture_observed_change, capture_once, CaptureOutcome, PollerConfig};
use dibs_lib::platform::fake::{FakeClipboard, FakeFocusedApp};
use dibs_lib::platform::{Clipboard, FlavorRead, PlatformError, CONCEALED_UTIS};
use dibs_lib::settings::Settings;
use dibs_lib::store::{clips, Store};
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TEXT: &str = "public.utf8-plain-text";
const PNG: &str = "public.png";

fn app() -> FakeFocusedApp {
    FakeFocusedApp::with_app("com.example.chaos", "Chaos")
}

/// A pasteboard's contents, as `Clipboard::replace_contents` takes them.
type Flavors = Vec<(String, Vec<u8>)>;

/// A pasteboard that misbehaves on request, over the ordinary fake.
///
/// Each knob is one way a real peer can behave that the ordinary fake never does: a counter set
/// to any value, a flavour that panics or is gone by the time it is read, and — the one that
/// matters for privacy — another application writing between Dibs's type list and its read.
#[derive(Default)]
struct Hostile {
    inner: FakeClipboard,
    /// When set, `change_count` answers this instead of the fake's own counter.
    count: Mutex<Option<u64>>,
    /// A read of this UTI panics, as a bug in a decoder or the bridge might.
    panic_on: Mutex<Option<String>>,
    /// A read of this UTI answers `Absent`: declared on the type list, gone when asked.
    vanish: Mutex<Option<String>>,
    /// Written over the pasteboard at the first read after it is set, as another application
    /// copying in the gap between the type list and the bytes.
    write_before_read: Mutex<Option<Flavors>>,
    /// The change count `types()` was asked at, once per call — one call per capture.
    seen: Mutex<Vec<u64>>,
    /// Every read takes this long: a capture waiting on the store's lock or a slow source app,
    /// so a paste asked for meanwhile lands inside the capture rather than after it.
    slow_reads: Mutex<Option<Duration>>,
}

impl Hostile {
    fn new() -> Self {
        Self::default()
    }
}

impl Clipboard for Hostile {
    fn change_count(&self) -> u64 {
        self.count.lock().unwrap().unwrap_or_else(|| self.inner.change_count())
    }

    fn types(&self) -> Vec<String> {
        self.seen.lock().unwrap().push(self.change_count());
        self.inner.types()
    }

    fn read_at_most(&self, uti: &str, max_bytes: u64) -> FlavorRead {
        if let Some(next) = self.write_before_read.lock().unwrap().take() {
            let flavors: Vec<(&str, Vec<u8>)> = next.iter().map(|(u, b)| (u.as_str(), b.clone())).collect();
            self.inner.set_contents(&flavors);
        }
        if self.panic_on.lock().unwrap().as_deref() == Some(uti) {
            panic!("the pasteboard bridge failed reading {uti}");
        }
        if self.vanish.lock().unwrap().as_deref() == Some(uti) {
            return FlavorRead::Absent;
        }
        if let Some(pause) = *self.slow_reads.lock().unwrap() {
            std::thread::sleep(pause);
        }
        self.inner.read_at_most(uti, max_bytes)
    }

    fn replace_contents(&self, flavors: &[(String, Vec<u8>)]) -> dibs_lib::platform::Result<()> {
        self.inner.replace_contents(flavors)
    }

    fn tiff_from_png(&self, png: &[u8], profile: Option<&[u8]>) -> dibs_lib::platform::Result<Vec<u8>> {
        self.inner.tiff_from_png(png, profile).or(Err(PlatformError::Failed("no rebuild".into())))
    }
}

fn previews(store: &Store) -> Vec<String> {
    let conn = store.conn();
    let mut stmt = conn.prepare("SELECT preview_text FROM clips ORDER BY rowid").unwrap();
    let rows = stmt.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    rows
}

fn a_png() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(3, 2, image::Rgba([10, 20, 30, 255]))
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

/// Wait for `cond`, failing on it rather than on a sleep being long enough.
fn wait_for(what: &str, within: Duration, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("timed out after {within:?} waiting for {what}");
}

// ── The gap between the type list and the bytes ───────────────────────────────────────────────

/// The privacy gate decides from the type list, and the bytes are read after it — so a
/// pasteboard that changes in between hands the pipeline the bytes of a copy the gate never saw.
/// The case that matters: the user copies a note, and before Dibs reads it a password manager
/// copies a password marked `ConcealedType`. The gate cleared a plain-text copy; the read returns
/// the password. Spec §7.1's ordering exists so that never reaches the history.
#[test]
fn a_copy_that_changes_between_the_type_list_and_the_read_is_not_recorded_as_the_one_the_gate_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("dibs.db")).unwrap();
    let settings = Settings::load(dir.path());
    let clipboard = Hostile::new();
    clipboard.inner.set_text("an ordinary note");
    *clipboard.write_before_read.lock().unwrap() = Some(vec![
        (TEXT.into(), b"hunter2-the-vault-password".to_vec()),
        (CONCEALED_UTIS[0].into(), Vec::new()),
    ]);

    let outcome = capture_once(&clipboard, &app(), &store, &settings, dir.path()).unwrap();

    let kept = previews(&store);
    assert!(
        !kept.iter().any(|p| p.contains("hunter2")),
        "a concealed copy reached the history through the gap: {kept:?} ({outcome:?})"
    );
    // And the copy now on the pasteboard is still judged on its own type list next time.
    let again = capture_once(&clipboard, &app(), &store, &settings, dir.path()).unwrap();
    assert!(again.is_none(), "the concealed copy was recorded on the next look: {again:?}");
    assert!(!previews(&store).iter().any(|p| p.contains("hunter2")));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn any_concealed_copy_that_arrives_during_the_first_read_is_left_for_its_own_gate(
        marker_index in 0usize..CONCEALED_UTIS.len(),
        marker_case in any::<u64>(),
        extra_names in prop::collection::vec("[a-z0-9]{1,12}", 0..8),
        marker_position in 0usize..10,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("dibs.db")).unwrap();
        let settings = Settings::load(dir.path());
        let clipboard = Hostile::new();
        clipboard.inner.set_text("the ordinary copy whose gate ran");

        let marker = varied_case(CONCEALED_UTIS[marker_index], marker_case);
        let mut replacement: Flavors = extra_names
            .into_iter()
            .map(|name| (format!("com.example.extra.{name}"), b"private bytes".to_vec()))
            .collect();
        replacement.push((TEXT.into(), b"hunter2-the-vault-password".to_vec()));
        let marker_position = marker_position % (replacement.len() + 1);
        replacement.insert(marker_position, (marker.clone(), Vec::new()));
        *clipboard.write_before_read.lock().unwrap() = Some(replacement);

        let first = capture_once(&clipboard, &app(), &store, &settings, dir.path()).unwrap();
        let second = capture_once(&clipboard, &app(), &store, &settings, dir.path()).unwrap();

        prop_assert!(first.is_none(), "the changed copy was recorded under the earlier gate: {first:?}");
        prop_assert!(second.is_none(), "the changed copy escaped its own marker {marker:?}: {second:?}");
        prop_assert!(previews(&store).is_empty(), "a changed concealed copy reached the history");
    }
}

fn varied_case(value: &str, bits: u64) -> String {
    value
        .chars()
        .enumerate()
        .map(|(index, ch)| {
            if bits & (1 << (index % 64)) == 0 {
                ch.to_ascii_lowercase()
            } else {
                ch.to_ascii_uppercase()
            }
        })
        .collect()
}

// ── Storms ─────────────────────────────────────────────────────────────────────────────────────

/// Thousands of changes a second, of every kind — what a clipboard-syncing tool caught in a
/// loop, or a script, does to the pasteboard. The poller can only see the state at each tick, so
/// most states are never seen; what must hold is that no state is captured twice, that the
/// poller is still polling when the storm ends, that the state the storm leaves behind is
/// captured, and that the history is sound.
///
/// Through `capture_change` with the count the poll saw, as `lib.rs` runs it, so a state is the
/// one the poller handed over and a capture that saw the pasteboard move under it records
/// nothing (stab-fix-capture's change-count re-check).
#[test]
fn a_storm_of_changes_never_captures_a_state_twice_or_stalls_the_poller() {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("dibs.db")).unwrap());
    let settings = Arc::new(Settings::load(dir.path()));
    let clipboard = Arc::new(Hostile::new());
    let png = a_png();
    let storm_for = Duration::from_millis(chaos::rounds("DIBS_CHAOS_STORM_MS", 1_500) as u64);

    // Each capture that recorded something, with the state it recorded: the count the poll saw,
    // which `capture_change` has checked is still the pasteboard's once every read was done.
    let recorded = Arc::new(Mutex::new(Vec::<u64>::new()));
    let poller = {
        let (clipboard, store, settings, root) =
            (clipboard.clone(), store.clone(), settings.clone(), dir.path().to_path_buf());
        let recorded = recorded.clone();
        let config = PollerConfig::with_intervals(
            Duration::from_millis(1),
            Duration::from_millis(20),
            50,
        );
        let _guard = runtime.enter();
        dibs_lib::capture::poller::start(clipboard.clone(), None, config, move |observation, reading| {
            let outcome = capture_observed_change(clipboard.as_ref(), &app(), &store, &settings, &root, observation, reading);
            if matches!(outcome, Ok(Some(_))) {
                recorded.lock().unwrap().push(observation.count);
            }
        })
    };

    let started = Instant::now();
    let mut changes = 0u64;
    while started.elapsed() < storm_for {
        let n = changes;
        match n % 5 {
            0 => clipboard.inner.set_text(&format!("storm text {n}")),
            1 => clipboard.inner.set_contents(&[(PNG, png.clone())]),
            2 => clipboard.inner.set_contents(&[("public.file-url", format!("file:///tmp/storm-{n}").into_bytes())]),
            3 => clipboard.inner.set_contents(&[(TEXT, vec![0xFF, 0xFE, b'x', (n % 251) as u8, 0xC3])]),
            _ => clipboard.inner.set_contents(&[(TEXT, Vec::new())]),
        }
        changes += 1;
    }
    clipboard.inner.set_text("what the storm left behind");
    wait_for("the state the storm left behind", Duration::from_secs(5), || {
        previews(&store).iter().any(|p| p == "what the storm left behind")
    });

    // Still polling, not merely alive: one more copy, captured promptly.
    clipboard.inner.set_text("after the storm");
    wait_for("a copy after the storm", Duration::from_secs(2), || {
        previews(&store).iter().any(|p| p == "after the storm")
    });
    poller.stop();

    let seen = recorded.lock().unwrap().clone();
    let mut per_state: BTreeMap<u64, usize> = BTreeMap::new();
    for count in &seen {
        *per_state.entry(*count).or_default() += 1;
    }
    let twice: Vec<_> = per_state.iter().filter(|(_, n)| **n > 1).collect();
    assert!(twice.is_empty(), "states captured more than once: {twice:?}");
    assert!(chaos::audit(&store).is_empty(), "{:?}", chaos::audit(&store));
    eprintln!(
        "[chaos] storm: {changes} changes in {storm_for:?}, {} captured, {} clips",
        seen.len(),
        previews(&store).len()
    );
}

/// Dibs's own writes among the user's, the way a paste and a ⌘C follow one another: none of
/// Dibs's may be recorded, and every copy of the user's beside them must be.
///
/// Through stab-fix-paste's design as the merge wired it: `self_write::write` says a write is
/// under way before it starts and marks the counts it made, and the poll takes the capture's
/// turn before it reads the count and hands it to `capture_change`, which ends it after its
/// re-check. The first version of this test, which marked after writing, recorded about a
/// hundred of its own pastes in a second and a half; and without the turn, a paste landing
/// mid-capture moved the count under the re-check, which dropped the user's copy.
///
/// Each round waits for the poll to have taken the user's copy before Dibs writes, because a
/// copy overwritten before any poll has seen it is lost whatever the design — the poll is the
/// only way to see one — and every read is slowed, so the write is asked for while that copy's
/// capture is still reading: the case the turn exists for, every round.
#[test]
fn dibs_own_writes_beside_the_users_copies_are_never_recorded_and_the_users_always_are() {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("dibs.db")).unwrap());
    let settings = Arc::new(Settings::load(dir.path()));
    let clipboard = Arc::new(Hostile::new());
    *clipboard.slow_reads.lock().unwrap() = Some(Duration::from_millis(2));
    let poller = {
        let (clipboard, store, settings, root) =
            (clipboard.clone(), store.clone(), settings.clone(), dir.path().to_path_buf());
        let config = PollerConfig::with_intervals(
            Duration::from_millis(1),
            Duration::from_millis(20),
            50,
        );
        let _guard = runtime.enter();
        dibs_lib::capture::poller::start(clipboard.clone(), None, config, move |observation, reading| {
            let _ = capture_observed_change(clipboard.as_ref(), &app(), &store, &settings, &root, observation, reading);
        })
    };

    let rounds = chaos::rounds("DIBS_CHAOS_OWN_WRITES", 150);
    for i in 0..rounds {
        clipboard.inner.set_text(&format!("the user's copy {i}"));
        let copied = clipboard.change_count();
        wait_for("the poll to take the user's copy", Duration::from_secs(5), || {
            poller.last_change_count() >= copied
        });
        dibs_lib::self_write::write(
            store.as_ref(),
            clipboard.as_ref(),
            &[(TEXT.into(), format!("DIBS-OWN-WRITE {i}").into_bytes())],
            dibs_lib::self_write::WriteProvenance::default(),
        )
        .unwrap();
    }
    clipboard.inner.set_text("after the writes");
    wait_for("a copy after the writes", Duration::from_secs(5), || {
        previews(&store).iter().any(|p| p == "after the writes")
    });
    poller.stop();

    let kept = previews(&store);
    let own: Vec<_> = kept.iter().filter(|p| p.contains("DIBS-OWN-WRITE")).collect();
    assert!(own.is_empty(), "Dibs's own writes were recorded as copies: {own:?}");
    let users = kept.iter().filter(|p| p.starts_with("the user's copy ")).count();
    assert_eq!(users, rounds, "a copy of the user's beside Dibs's write was lost");
    assert!(chaos::audit(&store).is_empty(), "{:?}", chaos::audit(&store));
}

/// A lower `changeCount` may already include a copy made after pasteboard-server reset. Capture
/// what is there rather than inventing an unobservable baseline; later changed counts capture once.
#[test]
fn a_change_count_reset_captures_what_is_there_and_later_changes_once() {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("dibs.db")).unwrap());
    let settings = Arc::new(Settings::load(dir.path()));
    let clipboard = Arc::new(Hostile::new());
    *clipboard.count.lock().unwrap() = Some(10);
    let poller = {
        let (clipboard, store, settings, root) =
            (clipboard.clone(), store.clone(), settings.clone(), dir.path().to_path_buf());
        let _guard = runtime.enter();
        dibs_lib::capture::poller::start(
            clipboard.clone(),
            None,
            PollerConfig::with_intervals(Duration::from_millis(2), Duration::from_millis(20), 50),
            move |observation, reading| {
                let _ = capture_observed_change(clipboard.as_ref(), &app(), &store, &settings, &root, observation, reading);
            },
        )
    };

    clipboard.inner.set_text("at the top");
    *clipboard.count.lock().unwrap() = Some(u64::MAX);
    wait_for("the forward change", Duration::from_secs(2), || {
        previews(&store).iter().any(|p| p == "at the top")
    });

    clipboard.inner.set_text("the server's baseline");
    *clipboard.count.lock().unwrap() = Some(0);
    wait_for("the reset copy", Duration::from_secs(2), || {
        previews(&store).iter().any(|p| p == "the server's baseline")
    });

    for (count, text) in [(7, "first copy in the new epoch"), (1 << 63, "jumped")] {
        clipboard.inner.set_text(text);
        *clipboard.count.lock().unwrap() = Some(count);
        wait_for(text, Duration::from_secs(2), || previews(&store).iter().any(|p| p == text));
    }
    std::thread::sleep(Duration::from_millis(30));
    poller.stop();
    assert_eq!(clipboard.seen.lock().unwrap().len(), 4, "one capture per changed count");
}

/// A real copy can land after pasteboard-server starts a new counter epoch and before Dibs first
/// observes the lower count. Even when its bytes match the newest clip, the changed state is an
/// ordinary re-copy: it increments the count and the next different copy is captured too.
#[test]
fn a_same_content_copy_before_the_first_reset_observation_is_captured() {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("dibs.db")).unwrap());
    let settings = Arc::new(Settings::load(dir.path()));
    let clipboard = Arc::new(Hostile::new());
    let completed = Arc::new(AtomicUsize::new(0));
    *clipboard.count.lock().unwrap() = Some(10);
    let poller = {
        let (clipboard, store, settings, root, completed) = (
            clipboard.clone(),
            store.clone(),
            settings.clone(),
            dir.path().to_path_buf(),
            completed.clone(),
        );
        let _guard = runtime.enter();
        dibs_lib::capture::poller::start(
            clipboard.clone(),
            None,
            PollerConfig::with_intervals(Duration::from_millis(2), Duration::from_millis(20), 50),
            move |observation, reading| {
                let _ = capture_observed_change(clipboard.as_ref(), &app(), &store, &settings, &root, observation, reading);
                completed.fetch_add(1, Ordering::SeqCst);
            },
        )
    };

    clipboard.inner.set_text("already recorded");
    *clipboard.count.lock().unwrap() = Some(11);
    wait_for("the real copy", Duration::from_secs(2), || completed.load(Ordering::SeqCst) >= 1);
    let original_id: String = store
        .conn()
        .query_row("SELECT id FROM clips WHERE preview_text = 'already recorded'", [], |row| row.get(0))
        .unwrap();
    let original = clips::get(&store, &original_id).unwrap().unwrap();
    assert_eq!(original.copy_count, 1);

    clipboard.inner.set_text("already recorded");
    *clipboard.count.lock().unwrap() = Some(0);
    wait_for("the same-content copy in the new epoch", Duration::from_secs(2), || completed.load(Ordering::SeqCst) >= 2);
    let after_reset_copy = clips::get(&store, &original.id).unwrap().unwrap();
    assert_eq!(after_reset_copy.copy_count, 2, "the same-content copy around the reset was absorbed as a baseline");

    clipboard.inner.set_text("new in the reset epoch");
    *clipboard.count.lock().unwrap() = Some(1);
    wait_for("the real copy after reset", Duration::from_secs(2), || completed.load(Ordering::SeqCst) >= 3);
    assert!(previews(&store).iter().any(|p| p == "new in the reset epoch"));
    poller.stop();
}

/// A lower counter changes no privacy rule. Both a concealed item and a standard generated item
/// are refused from the type list, before any bytes are read.
#[test]
fn a_counter_reset_still_refuses_concealed_and_auto_generated_types_before_reading() {
    for marker in [
        "org.nspasteboard.ConcealedType",
        dibs_lib::self_write::AUTO_GENERATED_UTI,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("dibs.db")).unwrap();
        let settings = Settings::load(dir.path());
        let clipboard = Hostile::new();
        clipboard
            .inner
            .set_contents(&[(TEXT, b"must stay unread".to_vec()), (marker, Vec::new())]);
        *clipboard.count.lock().unwrap() = Some(0);
        clipboard.inner.reset_read_count();

        let outcome = capture_observed_change(
            &clipboard,
            &app(),
            &store,
            &settings,
            dir.path(),
            dibs_lib::capture::CounterObservation { count: 0 },
            dibs_lib::self_write::begin_capture(),
        )
        .unwrap();

        assert!(outcome.is_none(), "{marker} was captured after a reset");
        assert_eq!(
            clipboard.inner.read_call_count(),
            0,
            "{marker} bytes were read before the type-list gate refused them"
        );
        assert!(previews(&store).is_empty());
    }
}

// ── Sizes ──────────────────────────────────────────────────────────────────────────────────────

/// A 100 MB image is within the default per-type ceiling (256 MiB), so it is read — once, never
/// twice — and stored as a file; one past the ceiling is measured and never copied out of the
/// pasteboard at all, which is the only bound on memory a 1 GB copy has.
#[test]
fn a_huge_image_is_read_once_within_the_ceiling_and_never_copied_past_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("dibs.db")).unwrap();
    let settings = Settings::load(dir.path());

    let clipboard = FakeClipboard::new();
    let hundred = 100 * 1024 * 1024;
    clipboard.set_contents(&[(PNG, vec![0x89; hundred])]);
    let outcome = capture_once(&clipboard, &app(), &store, &settings, dir.path()).unwrap();
    assert!(matches!(outcome, Some(CaptureOutcome::Inserted { .. })), "{outcome:?}");
    assert_eq!(clipboard.bytes_handed_out(), hundred as u64, "the image was read more than once");

    settings.set("clipboard.maxFlavorBytes", serde_json::json!(50 * 1024 * 1024)).unwrap();
    let clipboard = FakeClipboard::new();
    clipboard.set_contents(&[(PNG, vec![0x89; hundred + 1])]);
    let refused = capture_once(&clipboard, &app(), &store, &settings, dir.path()).unwrap();
    assert!(matches!(refused, Some(CaptureOutcome::Refused { .. })), "{refused:?}");
    assert_eq!(clipboard.bytes_handed_out(), 0, "an image past the ceiling was copied out anyway");
    assert!(chaos::audit(&store).is_empty(), "{:?}", chaos::audit(&store));
}

/// A 10 MB string — a log file, a minified bundle — is kept whole (DIBS-065: plain text is never
/// cut), while what the list renders and what search indexes stay capped, and no cap cuts a
/// character in half.
#[test]
fn a_ten_megabyte_string_is_kept_whole_and_its_preview_and_index_stay_capped() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("dibs.db")).unwrap();
    let settings = Settings::load(dir.path());
    // Two- and three-byte characters, so every byte cap lands inside one somewhere.
    let text: String = "é€a".repeat(10 * 1024 * 1024 / 6);
    let clipboard = FakeClipboard::new();
    clipboard.set_text(&text);

    let Some(CaptureOutcome::Inserted { clip, .. }) =
        capture_once(&clipboard, &app(), &store, &settings, dir.path()).unwrap()
    else {
        panic!("a 10 MB string was not recorded");
    };
    assert!(clip.preview_text.len() <= dibs_lib::contracts::PREVIEW_TEXT_MAX_BYTES);
    assert_eq!(clips::plain_text(&store, &clip.id).unwrap().as_deref(), Some(text.as_str()), "the text was cut");
    let indexed: i64 = store
        .conn()
        .query_row("SELECT length(CAST(body AS BLOB)) FROM clip_search", [], |r| r.get(0))
        .unwrap();
    assert!(indexed as usize <= dibs_lib::store::search::SEARCH_TEXT_MAX_BYTES, "{indexed}");
    assert!(chaos::audit(&store).is_empty(), "{:?}", chaos::audit(&store));
}

// ── Odd flavours ───────────────────────────────────────────────────────────────────────────────

/// Bytes that are not UTF-8 under the plain-text type, an empty flavour beside a real one, and
/// a flavour on the type list that is gone by the time it is read. None of these may cost the
/// copy its other flavours, and what is stored must be what was copied, byte for byte — a
/// paste of "almost the same bytes" is a corrupted paste.
#[test]
fn flavours_that_are_empty_not_utf8_or_gone_on_read_cost_the_copy_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("dibs.db")).unwrap();
    let settings = Settings::load(dir.path());

    let not_utf8 = vec![0xFF, 0xFE, b'h', b'i', 0xC3];
    let clipboard = FakeClipboard::new();
    clipboard.set_contents(&[(TEXT, not_utf8.clone())]);
    let Some(CaptureOutcome::Inserted { clip, .. }) =
        capture_once(&clipboard, &app(), &store, &settings, dir.path()).unwrap()
    else {
        panic!("a copy whose text is not UTF-8 was not recorded");
    };
    let sources = clips::paste_sources(&store, &clip.id).unwrap().unwrap();
    assert_eq!(sources[0].1.as_deref(), Some(not_utf8.as_slice()), "the bytes pasted back are not the bytes copied");

    let clipboard = FakeClipboard::new();
    clipboard.set_contents(&[(TEXT, Vec::new())]);
    assert!(capture_once(&clipboard, &app(), &store, &settings, dir.path()).unwrap().is_none());

    let png = a_png();
    let clipboard = Hostile::new();
    clipboard.inner.set_contents(&[(TEXT, b"caption".to_vec()), ("public.rtf", b"{\\rtf1 x}".to_vec()), (PNG, png)]);
    *clipboard.vanish.lock().unwrap() = Some("public.rtf".into());
    let Some(CaptureOutcome::Inserted { clip, .. }) =
        capture_once(&clipboard, &app(), &store, &settings, dir.path()).unwrap()
    else {
        panic!("a copy with one vanished flavour was not recorded");
    };
    let utis: Vec<&str> = clip.flavors.iter().map(|f| f.uti.as_str()).collect();
    assert!(utis.contains(&TEXT) && utis.contains(&PNG) && !utis.contains(&"public.rtf"), "{utis:?}");
    assert!(chaos::audit(&store).is_empty(), "{:?}", chaos::audit(&store));
}

/// The same type twice on the list. A pasteboard should not say that, and a capture must not
/// lose the copy if one does: two rows for one `(clip, type)` break the flavour table's key.
#[test]
fn a_type_list_that_names_a_type_twice_still_records_the_copy() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("dibs.db")).unwrap();
    let settings = Settings::load(dir.path());
    let clipboard = FakeClipboard::new();
    clipboard.set_contents(&[(TEXT, b"named twice".to_vec()), (TEXT, b"named twice".to_vec())]);
    let outcome = capture_once(&clipboard, &app(), &store, &settings, dir.path());
    assert!(matches!(outcome, Ok(Some(CaptureOutcome::Inserted { .. }))), "{outcome:?}");
}

/// A read that panics — a bug in the bridge, a decoder — is caught by the poller, which goes
/// on to capture the next copy; the panic costs that one copy and nothing else.
#[test]
fn a_flavour_that_panics_on_read_costs_that_copy_and_not_the_poller() {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("dibs.db")).unwrap());
    let settings = Arc::new(Settings::load(dir.path()));
    let clipboard = Arc::new(Hostile::new());
    let panicked = Arc::new(AtomicUsize::new(0));
    let poller = {
        let (clipboard, store, settings, root) =
            (clipboard.clone(), store.clone(), settings.clone(), dir.path().to_path_buf());
        let panicked = panicked.clone();
        let _guard = runtime.enter();
        dibs_lib::capture::poller::start(
            clipboard.clone(),
            None,
            PollerConfig::with_intervals(Duration::from_millis(2), Duration::from_millis(20), 50),
            move |observation, reading| {
                let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    capture_observed_change(clipboard.as_ref(), &app(), &store, &settings, &root, observation, reading)
                }));
                if caught.is_err() {
                    panicked.fetch_add(1, Ordering::SeqCst);
                    std::panic::resume_unwind(Box::new("re-raised for the poller to catch"));
                }
            },
        )
    };
    *clipboard.panic_on.lock().unwrap() = Some(TEXT.into());
    clipboard.inner.set_text("the copy whose read panics");
    wait_for("the panicking capture", Duration::from_secs(2), || panicked.load(Ordering::SeqCst) == 1);
    *clipboard.panic_on.lock().unwrap() = None;
    clipboard.inner.set_text("the copy after it");
    wait_for("the next capture", Duration::from_secs(2), || {
        previews(&store).iter().any(|p| p == "the copy after it")
    });
    assert!(!poller.has_finished());
    poller.stop();
}

/// Memory, measured: a few hundred large copies in a row must not leave the process holding
/// them. Linux-only, because it reads `/proc/self/status`; the bound is generous, and the point
/// is the shape — resident memory that follows the history is the Maccy #384 complaint.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "measures resident memory, which other tests in the same process disturb; run alone by scripts/chaos.sh"]
fn a_long_run_of_large_copies_does_not_grow_resident_memory_with_the_history() {
    fn rss_kib() -> u64 {
        std::fs::read_to_string("/proc/self/status")
            .unwrap()
            .lines()
            .find_map(|l| l.strip_prefix("VmRSS:"))
            .and_then(|v| v.trim().trim_end_matches(" kB").trim().parse().ok())
            .unwrap()
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("dibs.db")).unwrap();
    let settings = Settings::load(dir.path());
    let clipboard = FakeClipboard::new();
    let run = |from: usize, to: usize| {
        for i in from..to {
            clipboard.set_contents(&[(TEXT, format!("large copy {i} ").repeat(70_000).into_bytes())]);
            capture_once(&clipboard, &app(), &store, &settings, dir.path()).unwrap();
        }
    };
    run(0, 20);
    let warm = rss_kib();
    run(20, 300);
    let after = rss_kib();
    eprintln!("[chaos] memory: {warm} KiB warm, {after} KiB after 280 more ~1 MB copies");
    assert!(after < warm + 64 * 1024, "resident memory grew {} KiB over 280 MB of copies", after - warm);
}
