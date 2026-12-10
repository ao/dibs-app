//! The panic hook, end to end: real panics, through the real hook, into a real file.
//!
//! Its own test binary on purpose. A panic hook is process-global, and `cargo test` runs a
//! binary's tests on parallel threads — installed inside the library's unit tests, it would
//! catch every other test's deliberate panic (the poller's `a_panic_in_one_iteration…`, every
//! `#[should_panic]`) and write them into whatever temp file this test happened to own.
//!
//! What it proves that `diagnostics::tests` cannot: that the hook is actually *called* for a
//! panic the application catches — the capture poller catches a panicking iteration and
//! carries on, so a hook that only ran for fatal panics would miss exactly the panics nobody
//! else would ever hear about — and that what std quotes in its message never reaches disk.
//! Both panics are the shapes of the real hazard: an error carrying a clip's text that gets
//! `unwrap()`ped, and slicing a clip at a byte that is not a char boundary.

use dibs_lib::diagnostics::{install_panic_hook, RotatingLog};

#[test]
fn caught_panics_leave_reports_in_the_log_with_their_place_and_without_their_content() {
    let dir = tempfile::tempdir().expect("temp dir");
    let log = RotatingLog::open(dir.path(), 1 << 20, 1).expect("open the log");
    let path = log.path();
    install_panic_hook(path.clone(), "build 00001 · test · built now".to_string());

    let clip = std::hint::black_box(String::from("hunter2 é is somebody's clip"));

    // `unwrap()` prints the error's `Debug` — here, the clip, in quotes.
    let failed: Result<(), String> = Err(clip.clone());
    assert!(std::panic::catch_unwind(|| failed.clone().unwrap()).is_err());
    // "hunter2 " is eight bytes and `é` is two, so byte 9 is inside the `é` — and std names
    // the character it landed in.
    assert!(std::panic::catch_unwind(|| clip[..9].len()).is_err());
    // Bytes that are not UTF-8 — a clip in another encoding — `unwrap()`ped into a `String`:
    // the error's `Debug` lists every byte in decimal, with no quote anywhere.
    let mut bytes = clip.as_bytes().to_vec();
    bytes.push(0xff);
    assert!(std::panic::catch_unwind(|| String::from_utf8(bytes.clone()).unwrap()).is_err());

    let written = std::fs::read_to_string(&path).expect("read the log");
    for expected in [
        "Dibs panicked",
        "build 00001 · test · built now",
        "tests/panic_log.rs:",
        "called `Result::unwrap()` on an `Err` value",
        "is not a char boundary",
        "end of panic",
    ] {
        assert!(written.contains(expected), "missing {expected:?} in:\n{written}");
    }
    assert_eq!(written.matches("Dibs panicked").count(), 3, "{written}");
    assert!(!written.contains("hunter2"), "the clip reached the log:\n{written}");
    // "hunter2" in decimal, as `FromUtf8Error`'s `Debug` prints it.
    assert!(!written.contains("104, 117, 110"), "the clip's bytes reached the log:\n{written}");
    assert!(written.contains("numbers redacted"), "{written}");
    assert!(!written.contains("'é'"), "the clip's character reached the log:\n{written}");
}
