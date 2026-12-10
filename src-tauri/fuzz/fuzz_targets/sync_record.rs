//! The Nest's segment framing (`sync::record`): what a Mac reads back from a shared folder that
//! another Mac — or a sync provider, or a stray file — wrote. Not wired to anything yet (`lib.rs`
//! says why), and fuzzed now because it is a parser of bytes from outside, and its claims are
//! easier to keep than to retrofit.
//!
//! Properties:
//! - `replay` never panics and never copies more than it was given (`allocated_bytes`);
//! - a segment `encode_segment` wrote replays to exactly its records, sealed or not;
//! - any prefix of one replays to a prefix of its records and says more may arrive — a download in
//!   flight is never called damage (`DIBS-M57`);
//! - a segment with one byte changed replays to a prefix of its records: the reader stops at the
//!   damage and never resynchronises past it.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::sync::record::{encode_segment, replay, DeviceId, Stop, Write1};

#[derive(Debug, arbitrary::Arbitrary)]
struct Input {
    author: [u8; 16],
    segment: u32,
    records: Vec<(u8, Vec<u8>)>,
    seal: bool,
    cut: u16,
    flip: (u16, u8),
    raw: Vec<u8>,
}

fuzz_target!(|input: Input| {
    let raw = replay(&input.raw);
    assert!(raw.allocated_bytes <= input.raw.len());

    let writes: Vec<Write1> = input.records.iter().map(|(kind, payload)| Write1::new(*kind, payload.clone())).collect();
    let Ok(bytes) = encode_segment(DeviceId(input.author), input.segment, &writes, input.seal) else { return };

    let whole = replay(&bytes);
    let header = whole.header.expect("a segment it wrote has a header");
    assert_eq!((header.author, header.segment), (DeviceId(input.author), input.segment));
    assert_eq!(whole.records.len(), writes.len(), "{:?}", whole.stop);
    for (n, (record, write)) in whole.records.iter().zip(&writes).enumerate() {
        assert_eq!((record.kind, &record.payload, record.ordinal), (write.kind, &write.payload, n as u32));
    }
    if input.seal {
        assert_eq!(whole.stop, Stop::Clean);
    } else {
        assert!(matches!(whole.stop, Stop::Unsealed { .. }), "{:?}", whole.stop);
    }

    let cut = usize::from(input.cut) % (bytes.len() + 1);
    let prefix = replay(&bytes[..cut]);
    assert!(whole.records.starts_with(&prefix.records), "a prefix replayed records the whole did not have");
    if cut < bytes.len() {
        assert!(prefix.stop.more_may_arrive(), "a segment cut at {cut} of {} is {:?}", bytes.len(), prefix.stop);
    }

    let mut flipped = bytes.clone();
    let at = usize::from(input.flip.0) % flipped.len();
    flipped[at] ^= input.flip.1.max(1);
    let damaged = replay(&flipped);
    assert!(
        damaged.records.len() <= whole.records.len() && damaged.records.iter().zip(&whole.records).all(|(a, b)| a == b),
        "a changed byte at {at} replayed records that were never written"
    );
});
