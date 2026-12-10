//! A stand-in for `age`'s STREAM chunking, so the harness can measure what a chunk size does to
//! `DIBS-M57` criterion 7 without pulling in a crypto dependency.
//!
//! WHAT IS REAL HERE: the chunk SIZE and the all-or-nothing-per-chunk property. The C2SP age
//! specification fixes the payload chunk at 64 KiB of plaintext, each chunk separately
//! authenticated, with the final chunk flagged, and requires a conformant decryptor to signal an
//! error if the end of file is reached without a final chunk. Those three facts are what decide
//! criterion 7, and they are modelled faithfully.
//!
//! WHAT IS NOT REAL HERE: the cryptography. The 16-byte tag below is a CRC smeared over 16 bytes,
//! not a Poly1305 tag; there is no X25519 recipient stanza, no HKDF, no nonce. This model therefore
//! says NOTHING about whether Dibs's encryption is correct. It says only what a 64 KiB chunk
//! boundary does to a truncated segment, which is a property of the FRAMING and is the thing
//! `DIBS-M57`'s open question turns on.

use crate::crc::crc32_parts;

/// age's payload chunk size, in plaintext bytes.
pub const CHUNK_PLAINTEXT_BYTES: usize = 64 * 1024;
/// A Poly1305 tag is 16 bytes. Modelled at the same width so byte counts come out right.
pub const TAG_BYTES: usize = 16;

fn tag(plaintext: &[u8], final_chunk: bool) -> [u8; TAG_BYTES] {
    let flag = [u8::from(final_chunk)];
    let c = crc32_parts(&[plaintext, &flag]);
    let mut out = [0u8; TAG_BYTES];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = c.rotate_left((i as u32 % 4) * 8).to_le_bytes()[i % 4] ^ (i as u8);
    }
    out
}

/// Wrap a plaintext segment as a chunked stream: `[chunk][final flag][tag]` repeated.
pub fn wrap(plaintext: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    if plaintext.is_empty() {
        out.extend_from_slice(&[1u8]);
        out.extend_from_slice(&tag(&[], true));
        return out;
    }
    let chunks: Vec<&[u8]> = plaintext.chunks(CHUNK_PLAINTEXT_BYTES).collect();
    let last = chunks.len() - 1;
    for (i, chunk) in chunks.iter().enumerate() {
        let is_final = i == last;
        out.extend_from_slice(chunk);
        out.push(u8::from(is_final));
        out.extend_from_slice(&tag(chunk, is_final));
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unwrap {
    /// Every chunk authenticated and the final chunk was present.
    Complete,
    /// Whole chunks authenticated, then the stream ran out before a final chunk. This is the
    /// "not arrived yet" state, and the plaintext returned is every complete chunk's plaintext.
    NoFinalChunk { complete_chunks: usize, dropped_bytes: usize },
    /// A chunk's tag did not verify.
    BadTag { chunk: usize },
}

/// Unwrap as far as the bytes allow. Reading 3 of `DIBS-M57`'s three readings: complete chunks
/// authenticate and the reader stops at the first incomplete one.
pub fn unwrap_prefix(stream: &[u8]) -> (Vec<u8>, Unwrap) {
    let framed = CHUNK_PLAINTEXT_BYTES + 1 + TAG_BYTES;
    let mut plaintext = Vec::new();
    let mut offset = 0usize;
    let mut index = 0usize;
    loop {
        let remaining = stream.len() - offset;
        if remaining == 0 {
            return (
                plaintext,
                Unwrap::NoFinalChunk {
                    complete_chunks: index,
                    dropped_bytes: 0,
                },
            );
        }
        if remaining >= framed {
            // A full-width chunk. It can only be a non-final chunk if the flag says so.
            let body = &stream[offset..offset + CHUNK_PLAINTEXT_BYTES];
            let is_final = stream[offset + CHUNK_PLAINTEXT_BYTES] == 1;
            let stated = &stream[offset + CHUNK_PLAINTEXT_BYTES + 1..offset + framed];
            if stated != tag(body, is_final) {
                return (plaintext, Unwrap::BadTag { chunk: index });
            }
            plaintext.extend_from_slice(body);
            offset += framed;
            index += 1;
            if is_final {
                return (plaintext, Unwrap::Complete);
            }
            continue;
        }
        // A short final chunk, or an unfinished one. A short FINAL chunk is legitimate: age allows
        // the last chunk to be shorter. We can only tell by checking the tag, which means trying
        // the one framing a complete short final chunk would have.
        if remaining > TAG_BYTES {
            let body_len = remaining - 1 - TAG_BYTES;
            let body = &stream[offset..offset + body_len];
            let is_final = stream[offset + body_len] == 1;
            let stated = &stream[offset + body_len + 1..offset + remaining];
            if is_final && stated == tag(body, true) {
                plaintext.extend_from_slice(body);
                return (plaintext, Unwrap::Complete);
            }
        }
        // Nothing here authenticates. Every byte from `offset` on is withheld — which is the whole
        // finding for criterion 7: a chunk missing its tail yields NO plaintext at all, however
        // many whole records sit inside it.
        return (
            plaintext,
            Unwrap::NoFinalChunk {
                complete_chunks: index,
                dropped_bytes: remaining,
            },
        );
    }
}

/// Prints the measurement, so the number lands in a harness run rather than only in a test. What
/// it establishes: `DIBS-M57` criterion 7 ("an encrypted segment holding 5 records, truncated at 60%
/// ... returns at least 1 record") is UNSATISFIABLE at its own fixture size, because five small
/// records fit inside one 64 KiB chunk and a partial chunk authenticates nothing.
pub fn probe() {
    use crate::framing::{file_header, frame, replay, KIND_CLIP};
    let build = |count: usize, bytes: usize| -> Vec<u8> {
        let mut seg = file_header();
        for i in 0..count {
            seg.extend_from_slice(&frame(KIND_CLIP, &vec![(i % 251) as u8; bytes]));
        }
        seg
    };
    println!("CHUNK age's payload chunk is {CHUNK_PLAINTEXT_BYTES} plaintext bytes with a {TAG_BYTES}-byte tag (C2SP age.md)");
    for (count, bytes, label) in [
        (5usize, 200usize, "DIBS-M57 criterion 7's own fixture: 5 records"),
        (900, 300, "a segment that spans more than one chunk: 900 records"),
    ] {
        let seg = build(count, bytes);
        let stream = wrap(&seg);
        let cut = (stream.len() * 60) / 100;
        let (plain, state) = unwrap_prefix(&stream[..cut]);
        let r = replay(&plain);
        println!(
            "    {label}: plaintext {} bytes -> stream {} bytes -> cut at 60% ({cut}) -> {} plaintext bytes recovered -> {} record(s) [{state:?}]",
            seg.len(),
            stream.len(),
            plain.len(),
            r.records.len()
        );
        if r.records.is_empty() {
            println!("        ZERO records. criterion 7 demands AT LEAST 1, so it fails here for the encryption layer");
            println!("        and not for the framing. The criterion has to name a segment larger than one chunk,");
            println!("        and DIBS-M59's segment-roll rule has to roll at a multiple of {CHUNK_PLAINTEXT_BYTES}.");
        } else {
            println!("        criterion 7 holds in this regime, and only in this regime.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framing::{file_header, frame, replay, KIND_CLIP};

    fn plaintext_segment(count: usize, payload_bytes: usize) -> Vec<u8> {
        let mut seg = file_header();
        for i in 0..count {
            seg.extend_from_slice(&frame(KIND_CLIP, &vec![(i % 251) as u8; payload_bytes]));
        }
        seg
    }

    #[test]
    fn a_whole_stream_round_trips() {
        for bytes in [0usize, 10, CHUNK_PLAINTEXT_BYTES - 1, CHUNK_PLAINTEXT_BYTES, CHUNK_PLAINTEXT_BYTES + 1, 3 * CHUNK_PLAINTEXT_BYTES] {
            let p = vec![0xABu8; bytes];
            let (back, state) = unwrap_prefix(&wrap(&p));
            assert_eq!(state, Unwrap::Complete, "at {bytes} bytes");
            assert_eq!(back, p, "at {bytes} bytes");
        }
    }

    /// THE MEASUREMENT `DIBS-M57` CRITERION 7 NEEDS AND DOES NOT HAVE. Five small records fit inside
    /// one 64 KiB chunk, so a stream truncated at 60% yields zero plaintext and therefore ZERO
    /// records — which is exactly what criterion 7 forbids ("returns at least 1 record"). The
    /// criterion is unsatisfiable at this fixture size, whatever the record framing does.
    #[test]
    fn criterion_7_is_unsatisfiable_for_five_small_records_in_one_chunk() {
        let seg = plaintext_segment(5, 200);
        assert!(seg.len() < CHUNK_PLAINTEXT_BYTES, "the fixture must fit in one chunk");
        let stream = wrap(&seg);
        let cut = (stream.len() * 60) / 100;
        let (plain, state) = unwrap_prefix(&stream[..cut]);
        assert!(plain.is_empty(), "a partial chunk must yield no plaintext");
        assert_eq!(replay(&plain).records.len(), 0);
        assert!(matches!(state, Unwrap::NoFinalChunk { complete_chunks: 0, .. }), "{state:?}");
    }

    /// AND THE REGIME IN WHICH IT IS SATISFIABLE: a segment that spans more than one chunk. Records
    /// wholly inside chunk 0 survive a cut in chunk 1, so criterion 7's "at least 1" holds — but
    /// only because the segment is bigger than 64 KiB. The criterion has to name a segment size,
    /// and `DIBS-M59`'s segment-roll rule has to roll at a multiple of the chunk size, or the
    /// truncated-tail property is decorative for ordinary clipboard traffic.
    #[test]
    fn criterion_7_holds_once_the_segment_spans_more_than_one_chunk() {
        let seg = plaintext_segment(900, 300);
        assert!(seg.len() > 2 * CHUNK_PLAINTEXT_BYTES, "len {}", seg.len());
        let stream = wrap(&seg);
        let cut = (stream.len() * 60) / 100;
        let (plain, state) = unwrap_prefix(&stream[..cut]);
        let r = replay(&plain);
        assert!(!r.records.is_empty(), "expected at least one record, got {}", r.records.len());
        assert!(matches!(state, Unwrap::NoFinalChunk { .. }), "{state:?}");
        // And the surviving count is bounded by what fits in the whole chunks that arrived.
        assert!(r.records.len() < 900);
    }
}
