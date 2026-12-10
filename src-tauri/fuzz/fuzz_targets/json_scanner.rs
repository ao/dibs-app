//! Gemini's stream framer (`provider::JsonObjectScanner`) against the stream it exists to read:
//! a JSON array of arbitrary objects — strings full of quotes, backslashes and braces — laid out
//! compactly or pretty-printed, cut anywhere. It must hand back exactly the text of each object,
//! in order, and end with nothing incomplete.
#![no_main]

use arbitrary::Unstructured;
use libfuzzer_sys::fuzz_target;
use dibs_fuzz::{chunks, json_object};
use dibs_lib::ai::provider::JsonObjectScanner;

fuzz_target!(|data: &[u8]| {
    let mut u = Unstructured::new(data);
    let Ok(count) = u.int_in_range(0..=6u8) else { return };
    let mut objects = Vec::new();
    for _ in 0..count {
        let Ok(object) = json_object(&mut u, 3) else { return };
        let value = serde_json::Value::Object(object);
        let pretty: bool = u.arbitrary().unwrap_or(false);
        objects.push(if pretty {
            serde_json::to_string_pretty(&value).unwrap()
        } else {
            serde_json::to_string(&value).unwrap()
        });
    }
    let gap: &str = u.choose(&["", " ", "\n", "\r\n  ", "\t"]).unwrap_or(&"");
    let stream = format!("[{gap}{}{gap}]", objects.join(&format!("{gap},{gap}")));
    let cuts: Vec<u16> = u.arbitrary().unwrap_or_default();

    let mut scanner = JsonObjectScanner::new();
    let mut found = Vec::new();
    for piece in chunks(stream.as_bytes(), &cuts) {
        found.extend(scanner.push(piece));
    }

    assert_eq!(found, objects);
    assert!(!scanner.has_incomplete_object(), "a complete array left an object open");
    assert_eq!(scanner.overflow_message(), None);
});
