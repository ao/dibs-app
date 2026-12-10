//! The record PAYLOAD reader: `sync::codec::decode`, over whatever a framed record carries.
//!
//! The frame is authenticated before a payload reaches this reader, so in the product its input is
//! what a holder of the Nest's secret wrote — another Mac, possibly running a newer or a buggier
//! build. That is still input from outside this process, and the reader's contract is about it:
//!
//! - nothing panics, whatever the kind, the flags or the bytes;
//! - nothing is dropped: what this build cannot read — an unknown kind, a known kind at a future
//!   payload version, a payload that does not parse, a field name it does not know — comes back as
//!   `Record::Unknown` carrying exactly the kind, the flags and the bytes it arrived with;
//! - what it can read re-encodes: `decode(encode(decode(x)))` is `decode(x)`, content included, so
//!   two Macs reading one payload cannot come away with two records.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::sync::codec;
use dibs_lib::sync::merge::Record;
use dibs_lib::sync::record;

#[derive(Debug, arbitrary::Arbitrary)]
struct Input {
    kind: u8,
    flags: u8,
    payload: Vec<u8>,
    /// A payload built as JSON near a real one, so the fuzzer spends its time past the parser.
    json: Option<(u8, String, String, u64, bool)>,
}

fn near_json(choice: u8, a: &str, b: &str, n: u64, flag: bool) -> (u8, Vec<u8>) {
    let v = if flag { 1 } else { 2 };
    let (kind, body) = match choice % 6 {
        0 => (record::KIND_TOMBSTONE, serde_json::json!({"v": v, "hash": a, "deleted_at": b, "stamp": n})),
        1 => (record::KIND_FIELD_EDIT, serde_json::json!({"v": 1, "hash": a, "field": b, "value": flag, "counter": n})),
        2 => (record::KIND_ALIAS_CLAIM, serde_json::json!({"v": 1, "letter": a, "hash": if flag { Some(b) } else { None }, "counter": n})),
        3 => (record::KIND_ITEM_EDIT, serde_json::json!({"v": 1, "collection": a, "id": b, "field": "body", "value": a, "counter": n})),
        4 => (record::KIND_ITEM_REMOVAL, serde_json::json!({"v": 1, "collection": a, "id": b, "counter": n})),
        _ => (record::KIND_CLIP, serde_json::json!({
            "v": 1, "hash": a, "id": b, "copy_count": n, "incarnation": 0, "first_copied_at": b,
            "last_copied_at": b, "stamp": n, "utis": [a], "preview": b, "source_bundle_id": a,
            "source_name": b, "pinned": flag, "pin_alias": null, "meta_json": "{}",
            "flavors": [{"uti": a, "size": n, "how": if flag { "text" } else { "too_large" }, "text": b}]
        })),
    };
    (kind, serde_json::to_vec(&body).unwrap_or_default())
}

fuzz_target!(|input: Input| {
    let (kind, payload) = match &input.json {
        Some((choice, a, b, n, flag)) => near_json(*choice, a, b, *n, *flag),
        None => (input.kind, input.payload.clone()),
    };
    let wire = record::Record {
        kind,
        flags: input.flags,
        payload: payload.clone(),
        ordinal: 0,
        interpreted: (record::KIND_CLIP..=record::KIND_ALIAS_CLAIM).contains(&kind) && input.flags & 0x0F == 0,
    };
    let decoded = codec::decode(&wire);
    match &decoded.record {
        Record::Unknown { kind: k, flags: f, payload: p } => {
            assert_eq!((*k, *f, p), (kind, input.flags, &payload), "a carried record lost its bytes");
        }
        known => {
            let write = codec::encode(known, decoded.content.as_ref()).expect("what was read re-encodes");
            let again = codec::decode(&record::Record { kind: write.kind, flags: 0, payload: write.payload, ordinal: 0, interpreted: true });
            assert_eq!(again, decoded, "a payload read two ways");
        }
    }
});
