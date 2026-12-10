//! The AWS event stream (`application/vnd.amazon.eventstream`): the binary framing Amazon
//! Bedrock's ConverseStream answers in, reassembled from arbitrarily-chopped chunks.
//!
//! Every message carries its own length and two checksums:
//!
//! | Bytes | Field |
//! |---|---|
//! | 4 | total length, big-endian, counting every byte of the message including these four |
//! | 4 | headers length |
//! | 4 | CRC32 of the eight bytes above — the *prelude* checksum |
//! | headers length | headers, each: name length (1), name, value type (1), value |
//! | the rest | payload |
//! | 4 | CRC32 of every byte before it — the *message* checksum |
//!
//! Hand-rolled rather than taken from `aws-smithy-eventstream`, which the brief allowed. The
//! format is that table and this file is the table; what Dibs needs from a decoder is narrower
//! than what the SDK's offers, and the difference is the point:
//!
//! - **It gives up rather than resynchronising.** A checksum that fails means the length fields
//!   cannot be trusted either, so there is no next message boundary to find. The decoder stops
//!   for good and says why (`failure`), which `ChunkParser::decode_failure` turns into an
//!   `AiError::Decode` — the same contract as `SseBuffer`'s ceiling.
//! - **The ceiling is the one every framer here has.** `provider::MAX_FRAME_BYTES` (1 MiB) rather
//!   than the SDK's 16 MiB, checked against the *announced* length as soon as the prelude's own
//!   checksum has vouched for it, so a hostile or broken peer cannot make Dibs buffer towards
//!   a length it merely claimed. A ConverseStream event is a few hundred bytes.
//! - **The prelude is verified before the rest is waited for.** Twelve bytes are enough to know
//!   the length fields are what the peer meant; a decoder that waited for the announced length
//!   first would sit on a corrupted "4 GB" message forever.
//!
//! Pure over bytes, like `SseBuffer` and `JsonObjectScanner`: the cases that break a framer — a
//! chunk boundary inside a header, two messages in one read, a flipped bit — are three-line tests.

use super::provider::MAX_FRAME_BYTES;

/// Total length, headers length, prelude CRC.
const PRELUDE_LEN: usize = 12;
/// The prelude plus the trailing message CRC: a message with no headers and no payload.
const MIN_MESSAGE_LEN: usize = PRELUDE_LEN + 4;

/// One header value. Only strings are kept: every header Bedrock's stream is read by
/// (`:message-type`, `:event-type`, `:exception-type`, `:error-code`, `:error-message`,
/// `:content-type`) is a string, and the other eight types are parsed only so they can be
/// stepped over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeaderValue {
    String(String),
    /// A value of another type, skipped by length.
    Other,
}

/// One decoded message: its headers and its payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub headers: Vec<(String, HeaderValue)>,
    pub payload: Vec<u8>,
}

impl Message {
    /// The string header `name`, if the message has one.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find_map(|(n, v)| match v {
            HeaderValue::String(s) if n == name => Some(s.as_str()),
            _ => None,
        })
    }
}

/// Reassembles event-stream messages from a byte stream. See the module header.
#[derive(Debug, Default)]
pub struct EventStreamDecoder {
    buf: Vec<u8>,
    /// Set once the stream proved unreadable. Terminal: see the module header.
    failure: Option<String>,
}

impl EventStreamDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed bytes; get back every message they completed.
    ///
    /// Every message completed *before* a failure is still returned, so the text the user has
    /// already read keeps its place when the stream goes wrong later.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<Message> {
        if self.failure.is_some() {
            return Vec::new();
        }
        self.buf.extend_from_slice(chunk);

        let mut out = Vec::new();
        while self.buf.len() >= PRELUDE_LEN {
            match self.next_message() {
                Ok(Some(message)) => out.push(message),
                Ok(None) => break,
                Err(why) => {
                    self.failure = Some(why);
                    // Released at once: nothing after a failure will be read.
                    self.buf = Vec::new();
                    break;
                }
            }
        }
        out
    }

    /// Why this stream stopped being readable, if it did.
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// Whether bytes of an unfinished message are waiting — at the end of a body, a truncation.
    pub fn has_partial(&self) -> bool {
        !self.buf.is_empty()
    }

    /// The message at the front of the buffer: `Ok(None)` when it has not all arrived.
    fn next_message(&mut self) -> Result<Option<Message>, String> {
        let total = be_u32(&self.buf[0..4]) as usize;
        let headers_len = be_u32(&self.buf[4..8]) as usize;
        let prelude_crc = be_u32(&self.buf[8..12]);

        if crc32fast::hash(&self.buf[0..8]) != prelude_crc {
            return Err("a message's length fields failed their checksum".to_owned());
        }
        if !(MIN_MESSAGE_LEN..=MAX_FRAME_BYTES).contains(&total) {
            return Err(format!(
                "a message announced {total} bytes, outside the {MIN_MESSAGE_LEN} to \
                 {MAX_FRAME_BYTES} an event stream message can be"
            ));
        }
        if headers_len > total - MIN_MESSAGE_LEN {
            return Err(format!(
                "a message announced {headers_len} bytes of headers in {total} bytes in all"
            ));
        }
        if self.buf.len() < total {
            return Ok(None);
        }

        let message_crc = be_u32(&self.buf[total - 4..total]);
        if crc32fast::hash(&self.buf[..total - 4]) != message_crc {
            return Err("a message failed its checksum, so it arrived damaged".to_owned());
        }

        let headers = parse_headers(&self.buf[PRELUDE_LEN..PRELUDE_LEN + headers_len])?;
        let payload = self.buf[PRELUDE_LEN + headers_len..total - 4].to_vec();
        self.buf.drain(..total);
        Ok(Some(Message { headers, payload }))
    }
}

fn be_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// Parse a headers block whose bytes the message checksum has already vouched for — so a
/// malformed one is a peer that framed it wrongly, not a damaged transfer.
fn parse_headers(mut block: &[u8]) -> Result<Vec<(String, HeaderValue)>, String> {
    fn take<'a>(block: &mut &'a [u8], n: usize) -> Result<&'a [u8], String> {
        if block.len() < n {
            return Err("a message's headers ended in the middle of a header".to_owned());
        }
        let (head, rest) = block.split_at(n);
        *block = rest;
        Ok(head)
    }

    let mut headers = Vec::new();
    while !block.is_empty() {
        let name_len = take(&mut block, 1)?[0] as usize;
        let name = std::str::from_utf8(take(&mut block, name_len)?)
            .map_err(|_| "a header name was not UTF-8".to_owned())?
            .to_owned();
        let value_type = take(&mut block, 1)?[0];
        let value = match value_type {
            // true, false: the type is the value.
            0 | 1 => HeaderValue::Other,
            // byte, short, int, long, timestamp, uuid: fixed widths.
            2 => skip(take(&mut block, 1)?),
            3 => skip(take(&mut block, 2)?),
            4 => skip(take(&mut block, 4)?),
            5 | 8 => skip(take(&mut block, 8)?),
            9 => skip(take(&mut block, 16)?),
            // byte array, string: a two-byte length, then that many bytes.
            6 | 7 => {
                let len = take(&mut block, 2)?;
                let len = u16::from_be_bytes([len[0], len[1]]) as usize;
                let bytes = take(&mut block, len)?;
                if value_type == 7 {
                    HeaderValue::String(
                        std::str::from_utf8(bytes)
                            .map_err(|_| format!("header `{name}` was not UTF-8"))?
                            .to_owned(),
                    )
                } else {
                    HeaderValue::Other
                }
            }
            other => return Err(format!("header `{name}` has unknown value type {other}")),
        };
        headers.push((name, value));
    }
    Ok(headers)
}

fn skip(_: &[u8]) -> HeaderValue {
    HeaderValue::Other
}

/// Build one message the way AWS frames it, for tests here and in `bedrock`.
///
/// String headers only, which is every header the stream is read by; `frame_with_raw_headers`
/// writes anything else.
#[cfg(test)]
pub(crate) fn frame(headers: &[(&str, &str)], payload: &[u8]) -> Vec<u8> {
    let mut block = Vec::new();
    for (name, value) in headers {
        block.push(name.len() as u8);
        block.extend_from_slice(name.as_bytes());
        block.push(7);
        block.extend_from_slice(&(value.len() as u16).to_be_bytes());
        block.extend_from_slice(value.as_bytes());
    }
    frame_with_raw_headers(&block, payload)
}

/// One message around an already-encoded headers block.
#[cfg(test)]
pub(crate) fn frame_with_raw_headers(headers: &[u8], payload: &[u8]) -> Vec<u8> {
    let total = (MIN_MESSAGE_LEN + headers.len() + payload.len()) as u32;
    let mut out = Vec::new();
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

#[cfg(test)]
mod tests {
    use super::*;

    fn delta(text: &str) -> Vec<u8> {
        frame(
            &[
                (":event-type", "contentBlockDelta"),
                (":content-type", "application/json"),
                (":message-type", "event"),
            ],
            format!(r#"{{"contentBlockIndex":0,"delta":{{"text":"{text}"}},"p":"abcdef"}}"#).as_bytes(),
        )
    }

    #[test]
    fn a_whole_message_decodes_with_its_headers_and_payload() {
        let mut decoder = EventStreamDecoder::new();
        let messages = decoder.push(&delta("hello"));

        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].header(":event-type"), Some("contentBlockDelta"));
        assert_eq!(messages[0].header(":message-type"), Some("event"));
        assert_eq!(messages[0].header(":absent"), None);
        assert!(String::from_utf8_lossy(&messages[0].payload).contains("hello"));
        assert!(!decoder.has_partial());
        assert_eq!(decoder.failure(), None);
    }

    #[test]
    fn a_message_split_mid_header_decodes_once_the_rest_arrives() {
        // The case the brief names, and the realistic one: TCP puts a chunk boundary wherever it
        // likes, and a framer that parsed each read on its own would drop the token it cut.
        let bytes = delta("split");
        // Past the prelude and two bytes into the first header's name.
        let cut = PRELUDE_LEN + 3;
        let mut decoder = EventStreamDecoder::new();

        assert!(decoder.push(&bytes[..cut]).is_empty(), "half a message must emit nothing");
        assert!(decoder.has_partial());
        let messages = decoder.push(&bytes[cut..]);
        assert_eq!(messages.len(), 1);
        assert!(String::from_utf8_lossy(&messages[0].payload).contains("split"));
        assert!(!decoder.has_partial());
    }

    #[test]
    fn a_message_fed_one_byte_at_a_time_decodes_exactly_once() {
        // Every possible boundary at once: inside the prelude, between the prelude and its
        // checksum, inside each header, inside the payload and inside the trailing checksum.
        let bytes = [delta("one"), delta("two")].concat();
        let mut decoder = EventStreamDecoder::new();
        let mut messages = Vec::new();
        for byte in &bytes {
            messages.extend(decoder.push(std::slice::from_ref(byte)));
        }
        assert_eq!(messages.len(), 2);
        assert!(String::from_utf8_lossy(&messages[1].payload).contains("two"));
        assert_eq!(decoder.failure(), None);
    }

    #[test]
    fn two_messages_in_one_read_both_decode_in_order() {
        let mut decoder = EventStreamDecoder::new();
        let messages = decoder.push(&[delta("first"), delta("second")].concat());
        assert_eq!(messages.len(), 2);
        assert!(String::from_utf8_lossy(&messages[0].payload).contains("first"));
        assert!(String::from_utf8_lossy(&messages[1].payload).contains("second"));
    }

    #[test]
    fn a_damaged_message_stops_the_stream_rather_than_being_guessed_at() {
        // A flipped bit in the payload. The lengths still look plausible, which is exactly why
        // the checksum is the thing trusted: a decoder that skipped it would hand the parser a
        // corrupted answer and call it text.
        let good = delta("kept");
        let mut bad = delta("damaged");
        let payload_byte = bad.len() - 10;
        bad[payload_byte] ^= 0x01;

        let mut decoder = EventStreamDecoder::new();
        let messages = decoder.push(&[good, bad].concat());

        assert_eq!(messages.len(), 1, "the message before the damage survives");
        let why = decoder.failure().expect("a reason to show the user");
        assert!(why.contains("checksum"), "{why}");
        // Terminal: a later, perfectly good message is not trusted either.
        assert!(decoder.push(&delta("after")).is_empty());
        assert!(!decoder.has_partial(), "the buffer is released");
    }

    #[test]
    fn a_damaged_length_is_caught_from_the_prelude_alone() {
        // A length field that went wrong in transit can claim gigabytes. Twelve bytes are
        // enough to know: the prelude's own checksum fails, and the decoder must not wait for
        // the bytes that length promised.
        let mut bytes = delta("x");
        bytes[1] ^= 0x40;
        let mut decoder = EventStreamDecoder::new();

        assert!(decoder.push(&bytes[..PRELUDE_LEN]).is_empty());
        let why = decoder.failure().expect("caught at the prelude");
        assert!(why.contains("length fields"), "{why}");
    }

    #[test]
    fn a_length_past_the_ceiling_is_refused_even_when_its_checksum_is_right() {
        // An honest prelude for a dishonest size: the peer means it. The ceiling is the one
        // `SseBuffer` and `JsonObjectScanner` use, so no framer here can be made to buffer more.
        let total = (MAX_FRAME_BYTES + 1) as u32;
        let mut prelude = Vec::new();
        prelude.extend_from_slice(&total.to_be_bytes());
        prelude.extend_from_slice(&0u32.to_be_bytes());
        let crc = crc32fast::hash(&prelude);
        prelude.extend_from_slice(&crc.to_be_bytes());

        let mut decoder = EventStreamDecoder::new();
        assert!(decoder.push(&prelude).is_empty());
        let why = decoder.failure().expect("refused at once");
        assert!(why.contains(&(MAX_FRAME_BYTES + 1).to_string()), "{why}");
    }

    #[test]
    fn headers_of_every_type_are_stepped_over_by_their_own_widths() {
        // Bedrock's events carry only strings today. A decoder that assumed so would misread
        // the first message that carried anything else — and misread it silently, because the
        // checksum covers the bytes, not the decoder's idea of them.
        let mut block = Vec::new();
        let mut header = |name: &str, value_type: u8, value: &[u8]| {
            block.push(name.len() as u8);
            block.extend_from_slice(name.as_bytes());
            block.push(value_type);
            block.extend_from_slice(value);
        };
        header("t", 0, &[]);
        header("f", 1, &[]);
        header("b", 2, &[7]);
        header("s", 3, &[0, 7]);
        header("i", 4, &[0, 0, 0, 7]);
        header("l", 5, &[0; 8]);
        header("bytes", 6, &[0, 3, 1, 2, 3]);
        header(":event-type", 7, &[0, 8, b'm', b'e', b't', b'a', b'd', b'a', b't', b'a']);
        header("ts", 8, &[0; 8]);
        header("uuid", 9, &[0; 16]);

        let mut decoder = EventStreamDecoder::new();
        let messages = decoder.push(&frame_with_raw_headers(&block, b"{}"));

        assert_eq!(decoder.failure(), None);
        assert_eq!(messages[0].headers.len(), 10);
        assert_eq!(messages[0].header(":event-type"), Some("metadata"));
        assert_eq!(messages[0].payload, b"{}");
    }

    #[test]
    fn a_header_of_an_unknown_type_is_a_failure_not_a_guess() {
        let block = [1, b'x', 42];
        let mut decoder = EventStreamDecoder::new();
        assert!(decoder.push(&frame_with_raw_headers(&block, b"")).is_empty());
        let why = decoder.failure().unwrap();
        assert!(why.contains("unknown value type 42"), "{why}");
    }

    #[test]
    fn a_body_that_ends_mid_message_is_visible_as_a_partial() {
        // What `finish` reads to tell a truncated answer from a complete one.
        let bytes = delta("cut");
        let mut decoder = EventStreamDecoder::new();
        assert!(decoder.push(&bytes[..bytes.len() - 1]).is_empty());
        assert!(decoder.has_partial());
        assert_eq!(decoder.failure(), None, "short is not damaged");
    }

    /// Properties over generated streams, run by every `cargo test`. The `eventstream` and
    /// `eventstream_roundtrip` fuzz targets in `src-tauri/fuzz/` hold the same claims for longer.
    mod properties {
        use super::*;
        use proptest::prelude::*;
        use proptest::sample::Index;

        proptest! {
            #[test]
            fn messages_decode_to_themselves_wherever_the_bytes_are_cut(
                messages in proptest::collection::vec(
                    (
                        proptest::collection::vec(("[a-z:-]{0,12}", ".{0,24}"), 0..4),
                        proptest::collection::vec(any::<u8>(), 0..64),
                    ),
                    0..6,
                ),
                cuts in proptest::collection::vec(any::<Index>(), 0..8),
            ) {
                // TCP cuts wherever it likes. Whatever the cuts, every message comes out once,
                // whole, in order, and the stream ends clean.
                let mut bytes = Vec::new();
                let mut expected = Vec::new();
                for (headers, payload) in &messages {
                    let pairs: Vec<(&str, &str)> = headers.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
                    bytes.extend(frame(&pairs, payload));
                    expected.push(Message {
                        headers: headers.iter().map(|(n, v)| (n.clone(), HeaderValue::String(v.clone()))).collect(),
                        payload: payload.clone(),
                    });
                }
                let mut points: Vec<usize> = cuts.iter().map(|i| i.index(bytes.len() + 1)).collect();
                points.push(bytes.len());
                points.sort_unstable();
                let mut decoder = EventStreamDecoder::new();
                let mut decoded = Vec::new();
                let mut start = 0;
                for point in points {
                    decoded.extend(decoder.push(&bytes[start..point]));
                    start = point;
                }
                prop_assert_eq!(decoded, expected);
                prop_assert_eq!(decoder.failure(), None);
                prop_assert!(!decoder.has_partial());
            }
        }
    }
}
