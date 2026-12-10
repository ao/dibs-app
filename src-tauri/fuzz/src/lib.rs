//! What more than one fuzz target needs: chunking, an event-stream encoder written from the
//! format's table, checksum repair, arbitrary JSON, and a panic hook for code that catches its own.

use arbitrary::{Result, Unstructured};
use std::cell::Cell;
use std::sync::Once;

/// `data` cut at the positions `cuts` names, each taken modulo the length, in order.
///
/// The chunk boundaries a network produces have nothing to do with the frames it carries, and
/// every framer here claims its output does not depend on them. This is how a target asks.
pub fn chunks<'a>(data: &'a [u8], cuts: &[u16]) -> Vec<&'a [u8]> {
    let mut points: Vec<usize> = cuts
        .iter()
        .map(|c| usize::from(*c) % (data.len() + 1))
        .collect();
    points.sort_unstable();
    points.dedup();
    let mut out = Vec::new();
    let mut start = 0;
    for point in points {
        if point > start {
            out.push(&data[start..point]);
            start = point;
        }
    }
    out.push(&data[start..]);
    out
}

/// Three ways to cut `data`: one byte at a time (every boundary at once), in two, and at
/// positions drawn from a generator seeded by the bytes themselves — so a raw-bytes target can be
/// seeded with a real recorded stream and still have its chunking vary from input to input.
pub fn cut_patterns(data: &[u8]) -> Vec<Vec<&[u8]>> {
    let mut state = crc32fast::hash(data) | 1;
    let mut cuts = Vec::new();
    for _ in 0..(data.len() / 7).min(64) {
        // xorshift32: enough to scatter cuts, and deterministic so a crash reproduces.
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        cuts.push(state as u16);
    }
    vec![
        data.chunks(1).collect(),
        chunks(data, &[(data.len() / 2) as u16]),
        chunks(data, &cuts),
    ]
}

/// One header value of the AWS event stream, all ten types.
#[derive(Debug, Clone, arbitrary::Arbitrary)]
pub enum EsValue {
    True,
    False,
    Byte(u8),
    Short(i16),
    Int(i32),
    Long(i64),
    Bytes(Vec<u8>),
    Str(String),
    Timestamp(i64),
    Uuid([u8; 16]),
}

/// A headers block, encoded from the format's table — independently of `ai::eventstream`, so a
/// round trip through the decoder checks it against the specification rather than against itself.
/// Names longer than 255 bytes and values longer than 65,535 are cut, as no encoder can write them.
pub fn es_headers(headers: &[(String, EsValue)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, value) in headers {
        let name = cut(name, 255);
        out.push(name.len() as u8);
        out.extend_from_slice(name.as_bytes());
        match value {
            EsValue::True => out.push(0),
            EsValue::False => out.push(1),
            EsValue::Byte(b) => {
                out.push(2);
                out.push(*b);
            }
            EsValue::Short(v) => {
                out.push(3);
                out.extend_from_slice(&v.to_be_bytes());
            }
            EsValue::Int(v) => {
                out.push(4);
                out.extend_from_slice(&v.to_be_bytes());
            }
            EsValue::Long(v) => {
                out.push(5);
                out.extend_from_slice(&v.to_be_bytes());
            }
            EsValue::Bytes(bytes) => {
                let bytes = &bytes[..bytes.len().min(u16::MAX as usize)];
                out.push(6);
                out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
                out.extend_from_slice(bytes);
            }
            EsValue::Str(s) => {
                let s = cut(s, u16::MAX as usize);
                out.push(7);
                out.extend_from_slice(&(s.len() as u16).to_be_bytes());
                out.extend_from_slice(s.as_bytes());
            }
            EsValue::Timestamp(v) => {
                out.push(8);
                out.extend_from_slice(&v.to_be_bytes());
            }
            EsValue::Uuid(bytes) => {
                out.push(9);
                out.extend_from_slice(bytes);
            }
        }
    }
    out
}

/// The header list as the decoder must return it: names, the string values, `Other` for the rest.
pub fn es_expected_headers(headers: &[(String, EsValue)]) -> Vec<(String, dibs_lib::ai::eventstream::HeaderValue)> {
    use dibs_lib::ai::eventstream::HeaderValue;
    headers
        .iter()
        .map(|(name, value)| {
            let value = match value {
                EsValue::Str(s) => HeaderValue::String(cut(s, u16::MAX as usize).to_owned()),
                _ => HeaderValue::Other,
            };
            (cut(name, 255).to_owned(), value)
        })
        .collect()
}

/// One whole message: prelude, its checksum, headers, payload, the message checksum.
pub fn es_frame(headers: &[u8], payload: &[u8]) -> Vec<u8> {
    let total = (16 + headers.len() + payload.len()) as u32;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(&(headers.len() as u32).to_be_bytes());
    let prelude_crc = crc32fast::hash(&out);
    out.extend_from_slice(&prelude_crc.to_be_bytes());
    out.extend_from_slice(headers);
    out.extend_from_slice(payload);
    let message_crc = crc32fast::hash(&out);
    out.extend_from_slice(&message_crc.to_be_bytes());
    out
}

/// Rewrite the checksums of the messages `data` announces, so the fuzzer can reach the code
/// behind them. A CRC32 is a wall a mutation-based fuzzer almost never climbs on its own: without
/// this every input dies at the prelude check and the headers parser is never run at all.
pub fn es_repair_checksums(data: &mut [u8], prelude: bool, message: bool) {
    let mut at = 0;
    while at + 12 <= data.len() {
        if prelude {
            let crc = crc32fast::hash(&data[at..at + 8]);
            data[at + 8..at + 12].copy_from_slice(&crc.to_be_bytes());
        }
        let total = u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as usize;
        if total < 16 || data.len() - at < total {
            return;
        }
        if message {
            let crc = crc32fast::hash(&data[at..at + total - 4]);
            data[at + total - 4..at + total].copy_from_slice(&crc.to_be_bytes());
        }
        at += total;
    }
}

/// `s` cut to at most `max` bytes on a character boundary.
pub fn cut(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// An arbitrary JSON value at most `depth` containers deep. Strings lean towards the characters
/// that break a hand-written JSON scanner: quotes, backslashes and braces.
pub fn json_value(u: &mut Unstructured<'_>, depth: u32) -> Result<serde_json::Value> {
    use serde_json::Value;
    let choice = if depth == 0 { u.int_in_range(0..=4)? } else { u.int_in_range(0..=6)? };
    Ok(match choice {
        0 => Value::Null,
        1 => Value::Bool(u.arbitrary()?),
        2 => Value::from(u.arbitrary::<i64>()?),
        3 => serde_json::Number::from_f64(u.arbitrary()?).map_or(Value::Null, Value::Number),
        4 => Value::String(json_string(u)?),
        5 => {
            let n = u.int_in_range(0..=4)?;
            Value::Array((0..n).map(|_| json_value(u, depth - 1)).collect::<Result<_>>()?)
        }
        _ => Value::Object(json_object(u, depth - 1)?),
    })
}

/// An arbitrary JSON object, for the framers that only ever emit objects.
pub fn json_object(u: &mut Unstructured<'_>, depth: u32) -> Result<serde_json::Map<String, serde_json::Value>> {
    let n = u.int_in_range(0..=4)?;
    let mut map = serde_json::Map::new();
    for _ in 0..n {
        let key = json_string(u)?;
        let value = json_value(u, depth)?;
        map.insert(key, value);
    }
    Ok(map)
}

fn json_string(u: &mut Unstructured<'_>) -> Result<String> {
    const AWKWARD: &[&str] = &["\"", "\\", "{", "}", "[", "]", "\\\"", "\"}", "é", "\u{0}", "\n"];
    let mut s = String::new();
    for _ in 0..u.int_in_range(0..=6)? {
        if u.arbitrary()? {
            s.push_str(u.choose(AWKWARD)?);
        } else {
            s.push(u.arbitrary()?);
        }
    }
    Ok(s)
}

thread_local! {
    static GUARDED: Cell<bool> = const { Cell::new(false) };
    static LAST_PANIC: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Run `f`, a call into code that catches its own panics on purpose (the thumbnail decoder,
/// `capture::thumbnail`), without the fuzzer counting a panic that code caught as a crash.
///
/// libFuzzer's Rust shim installs a panic hook that aborts on *every* panic, caught or not. That
/// is right everywhere else, so outside `f` the hook installed here still reports and aborts. Inside
/// it, the panic is only remembered: if `f` catches it, it was handled as designed; if it escapes,
/// the guard below prints it while unwinding, and the shim's own `catch_unwind` aborts — a crash,
/// with its message.
pub fn tolerating_caught_panics<T>(f: impl FnOnce() -> T) -> T {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let abort_on_panic = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if GUARDED.with(Cell::get) {
                LAST_PANIC.with(|last| *last.borrow_mut() = info.to_string());
            } else {
                abort_on_panic(info);
            }
        }));
    });

    struct Unguard;
    impl Drop for Unguard {
        fn drop(&mut self) {
            GUARDED.with(|g| g.set(false));
            if std::thread::panicking() {
                LAST_PANIC.with(|last| eprintln!("a panic escaped the guarded call: {}", last.borrow()));
            }
        }
    }

    GUARDED.with(|g| g.set(true));
    let _unguard = Unguard;
    f()
}

/// Poll a future that has nothing to wait for — an in-memory parse behind an `async fn` — to
/// completion. Panics rather than spinning if it ever does wait, which would be a harness bug.
pub fn ready<F: std::future::Future>(future: F) -> F::Output {
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    let mut future = std::pin::pin!(future);
    for _ in 0..1000 {
        if let std::task::Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return out;
        }
    }
    panic!("an in-memory future did not complete");
}
