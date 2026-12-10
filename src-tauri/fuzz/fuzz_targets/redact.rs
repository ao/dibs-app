//! The panic report's redactor (`diagnostics::redact`), which stands between a panic message —
//! where std prints *values*, and in this app a value can be a clip — and a log kept on disk.
//!
//! Property: whatever value std quotes, none of it survives. The messages are the shapes std
//! really produces, built here with the same `Debug` formatting std uses, around a value that
//! carries a marker; the marker must not appear in the redacted text. Arbitrary text is redacted
//! too, for panics.
//!
//! Real panics are raised as well — a `str` sliced off a character boundary, `unwrap` on an `Err`
//! holding the value, `assert_eq!` of two strings — and their actual messages, from this
//! toolchain's std, are what is redacted, so a change in std's wording cannot hide behind a
//! template.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::diagnostics::redact;

const MARKER: &str = "Zq7MARKERq7Z";

#[derive(Debug, arbitrary::Arbitrary)]
struct Input {
    before: String,
    after: String,
    ch: char,
    bytes: Vec<u8>,
    raw: String,
    at: u8,
}

fn assert_redacted(message: &str) {
    let redacted = redact(message);
    assert!(!redacted.contains(MARKER), "a value survived redaction:\n  {message:?}\n→ {redacted:?}");
}

/// The message of the panic `f` raises, on this toolchain.
fn panic_message(f: impl FnOnce() + std::panic::UnwindSafe) -> Option<String> {
    let message = std::sync::Arc::new(std::sync::Mutex::new(None));
    let sink = message.clone();
    let result = dibs_fuzz::tolerating_caught_panics(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            *sink.lock().unwrap() = info.payload_as_str().map(str::to_owned);
        }));
        let result = std::panic::catch_unwind(f);
        std::panic::set_hook(previous);
        result
    });
    result.err().and_then(|_| message.lock().unwrap().take())
}

fuzz_target!(|input: Input| {
    let _ = redact(&input.raw);

    let value = format!("{}{MARKER}{}", input.before, input.after);
    let other = format!("{}{MARKER}", input.after);
    assert_redacted(&format!("called `Result::unwrap()` on an `Err` value: {value:?}"));
    assert_redacted(&format!("called `Option::expect()` on a `None` value: {value:?}"));
    assert_redacted(&format!("assertion `left == right` failed\n  left: {value:?}\n right: {other:?}"));
    assert_redacted(&format!("assertion `left == right` failed: the clip\n  left: {value:?}\n right: {other:?}"));
    assert_redacted(&format!("assertion `left != right` failed\n  left: {:?}\n right: {:?}", (1, &value), [&value]));
    assert_redacted(&format!("called `Result::unwrap()` on an `Err` value: Custom {{ kind: Other, error: {value:?} }}"));
    assert_redacted(&format!("{:?}", vec![value.clone(), other.clone()]));
    assert_redacted(&format!("{:#?}", (value.as_str(), input.ch)));
    let mut bytes = input.bytes.clone();
    bytes.extend_from_slice(MARKER.as_bytes());
    if let Err(e) = String::from_utf8([&[0xff], bytes.as_slice()].concat()) {
        // `FromUtf8Error`'s Debug prints the bytes as a list of numbers.
        let numbers = format!("{:?}", e.as_bytes());
        let redacted = redact(&format!("called `Result::unwrap()` on an `Err` value: {e:?}"));
        assert!(!redacted.contains(&numbers[1..numbers.len() - 1]), "a byte list survived: {redacted:?}");
    }

    // Real panics, with this toolchain's own wording.
    let s = value.clone();
    let at = usize::from(input.at) % (s.len() + 1);
    if let Some(message) = panic_message(move || {
        let _ = &s[at..];
    }) {
        assert_redacted(&message);
    }
    let v = value.clone();
    if let Some(message) = panic_message(move || {
        let r: Result<(), String> = Err(v);
        r.unwrap();
    }) {
        assert_redacted(&message);
    }
    let (a, b) = (value.clone(), other.clone());
    if let Some(message) = panic_message(move || assert_eq!(a, b)) {
        assert_redacted(&message);
    }
});
