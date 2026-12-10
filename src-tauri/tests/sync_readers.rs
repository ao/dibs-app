//! The proptest twins of the `sync_payload` and `sync_lattice` fuzz targets: the same properties of
//! the same readers, at a fixed seed and a bounded number of cases, in every `cargo test`.
//!
//! Each property counts how often its inputs reached the reader's interesting branch — a payload
//! that DID decode to a known record, a row that DID parse, a code that DID parse — and asserts a
//! floor, because a reader fed only bytes it rejects at the first byte is barely exercised.

use std::cell::RefCell;

use dibs_lib::sync::codec::{self, ClipContent, Flavor, FlavorBody};
use dibs_lib::sync::crypto::{NestKey, RecoveryCode};
use dibs_lib::sync::merge::{
    AliasClaim, Field, FieldEdit, Insert, ItemEdit, ItemKey, ItemRemoval, Literal, Provenance, Record, Tombstone,
};
use dibs_lib::sync::persist;
use dibs_lib::sync::record;
use proptest::prelude::*;
use proptest::test_runner::{RngSeed, TestRunner};

fn config(cases: u32, seed: u64) -> ProptestConfig {
    let base = ProptestConfig::default();
    ProptestConfig {
        cases: if std::env::var_os("PROPTEST_CASES").is_some() { base.cases } else { cases },
        rng_seed: if std::env::var_os("PROPTEST_RNG_SEED").is_some() { base.rng_seed } else { RngSeed::Fixed(seed) },
        failure_persistence: None,
        max_shrink_iters: 512,
        ..base
    }
}

fn text() -> impl Strategy<Value = String> {
    prop_oneof![Just(String::new()), "[a-z]{1,8}", "\\PC{0,12}"]
}

fn arb_record() -> impl Strategy<Value = (Record, Option<ClipContent>)> {
    let insert = (text(), text(), any::<u64>(), any::<u64>(), text(), text(), any::<bool>(), prop::option::of(text()), text())
        .prop_map(|(hash, id, count, stamp, preview, uti, pinned, alias, meta)| {
            let content = ClipContent {
                flavors: vec![
                    Flavor { uti: uti.clone(), size: preview.len() as u64, body: FlavorBody::Text { text: preview.clone() } },
                    Flavor { uti: "public.png".into(), size: count, body: FlavorBody::Blob { name: "ab".repeat(32) } },
                    Flavor { uti: "public.movie".into(), size: stamp, body: FlavorBody::TooLarge },
                ],
            };
            let record = Record::Insert(Box::new(Insert {
                hash,
                id,
                copy_count: count,
                incarnation: stamp / 2,
                first_copied_at: "2026-10-28T00:00:00.000Z".into(),
                last_copied_at: "2026-10-28T00:00:01.000Z".into(),
                existence_lamport: stamp,
                utis: [uti].into_iter().collect(),
                preview,
                provenance: Provenance { source_bundle_id: "com.apple.Notes".into(), source_name: "Notes".into() },
                pinned,
                pin_alias: alias,
                meta_json: meta,
            }));
            (record, Some(content))
        });
    let field = prop::sample::select(vec![Field::Pinned, Field::PinAlias, Field::Label, Field::Secret]);
    let literal = prop::option::of(prop_oneof![any::<bool>().prop_map(Literal::Bool), text().prop_map(Literal::Text)]);
    prop_oneof![
        insert,
        (text(), text(), any::<u64>()).prop_map(|(hash, at, stamp)| (
            Record::Tombstone(Tombstone { hash, deleted_at: at, existence_lamport: stamp }),
            None
        )),
        (text(), field, literal, any::<u64>()).prop_map(|(hash, field, value, counter)| (
            Record::FieldEdit(FieldEdit { hash, field, value, counter }),
            None
        )),
        (text(), prop::option::of(text()), any::<u64>()).prop_map(|(letter, hash, counter)| (
            Record::AliasClaim(AliasClaim { letter, hash, counter }),
            None
        )),
        (text(), text(), text(), prop::option::of(text()), any::<u64>()).prop_map(|(c, i, f, value, counter)| (
            Record::ItemEdit(ItemEdit { item: ItemKey::new(&c, &i), field: f, value, counter }),
            None
        )),
        (text(), text(), any::<u64>()).prop_map(|(c, i, counter)| (
            Record::ItemRemoval(ItemRemoval { item: ItemKey::new(&c, &i), counter }),
            None
        )),
    ]
}

/// Every writable record round-trips through its payload, content included.
#[test]
fn every_record_this_build_writes_reads_back_as_itself() {
    let mut runner = TestRunner::new(config(2048, 0x5157_0201));
    let result = runner.run(&arb_record(), |(record, content)| {
        let write = codec::encode(&record, content.as_ref()).expect("encodes");
        let back = codec::decode(&record::Record { kind: write.kind, flags: 0, payload: write.payload, ordinal: 0, interpreted: true });
        prop_assert_eq!(&back.record, &record);
        prop_assert_eq!(back.content, content);
        Ok(())
    });
    if let Err(e) = result {
        panic!("payload round trip: {e}");
    }
}

/// The payload reader over arbitrary input: never a panic, never a drop, and what it reads
/// re-encodes to itself.
#[test]
fn the_payload_reader_carries_what_it_cannot_read_and_reads_the_rest_one_way() {
    let known = RefCell::new((0u64, 0u64));
    let near = (arb_record(), any::<u8>(), any::<usize>(), any::<u8>()).prop_map(|((record, content), flags, at, byte)| {
        let write = codec::encode(&record, content.as_ref()).expect("encodes");
        let mut payload = write.payload;
        // Damage one byte about half the time, so the reader sees near-misses of real payloads.
        if byte % 2 == 0 && !payload.is_empty() {
            let i = at % payload.len();
            payload[i] ^= byte | 1;
        }
        (write.kind, flags & 0x30, payload)
    });
    let raw = (any::<u8>(), any::<u8>(), prop::collection::vec(any::<u8>(), 0..64));
    let mut runner = TestRunner::new(config(4096, 0x5157_0202));
    let result = runner.run(&prop_oneof![3 => near, 1 => raw], |(kind, flags, payload)| {
        let interpreted = (record::KIND_CLIP..=record::KIND_ALIAS_CLAIM).contains(&kind) && flags & 0x0F == 0;
        let decoded = codec::decode(&record::Record { kind, flags, payload: payload.clone(), ordinal: 0, interpreted });
        let mut k = known.borrow_mut();
        k.0 += 1;
        match &decoded.record {
            Record::Unknown { kind: got_kind, flags: got_flags, payload: got } => {
                prop_assert_eq!((*got_kind, *got_flags, got), (kind, flags, &payload), "a carried record lost its bytes");
            }
            record => {
                k.1 += 1;
                let write = codec::encode(record, decoded.content.as_ref()).expect("re-encodes");
                let again = codec::decode(&record::Record { kind: write.kind, flags: 0, payload: write.payload, ordinal: 0, interpreted: true });
                prop_assert_eq!(&again, &decoded, "a payload read two ways");
            }
        }
        Ok(())
    });
    if let Err(e) = result {
        panic!("payload reader: {e}");
    }
    let (cases, read) = known.into_inner();
    assert!(read * 3 >= cases, "payloads that decoded to a known record: {read} of {cases}");
    assert!(read < cases, "and some that did not");
}

/// The lattice-row reader: arbitrary bytes never panic, and a row that parses re-encodes to itself.
/// Fed rows the store really writes, damaged a byte at a time, and raw bytes.
#[test]
fn a_lattice_row_that_parses_re_encodes_to_itself() {
    let parsed = RefCell::new((0u64, 0u64));
    let mut runner = TestRunner::new(config(4096, 0x5157_0203));
    let near = (prop::collection::vec(arb_record(), 1..6), any::<usize>(), any::<u8>()).prop_map(|(records, at, byte)| {
        let log: Vec<_> = records
            .into_iter()
            .enumerate()
            .map(|(i, (r, _))| (dibs_lib::sync::merge::RecordId::new("aaa", 0, i as u32), r))
            .collect();
        let state = dibs_lib::sync::merge::accumulate(&log);
        let entry = state
            .hashes
            .iter()
            .next()
            .map(|(h, s)| persist::Entry::Hash(h.clone(), Box::new(s.clone())))
            .or_else(|| state.items.iter().next().map(|(k, i)| persist::Entry::Item(k.clone(), i.clone())))
            .unwrap_or(persist::Entry::Carried(9, Default::default()));
        let mut row = persist::encode_entry(&entry);
        if byte % 3 == 0 && !row.is_empty() {
            let i = at % row.len();
            row[i] = byte;
        }
        row
    });
    let result = runner.run(&prop_oneof![3 => near, 1 => prop::collection::vec(any::<u8>(), 0..128)], |row| {
        let mut p = parsed.borrow_mut();
        p.0 += 1;
        if let Some(entry) = persist::decode_entry(&row) {
            p.1 += 1;
            let again = persist::decode_entry(&persist::encode_entry(&entry));
            prop_assert_eq!(again, Some(entry), "load → save → load drifted");
        }
        Ok(())
    });
    if let Err(e) = result {
        panic!("lattice row reader: {e}");
    }
    let (cases, ok) = parsed.into_inner();
    assert!(ok * 2 >= cases, "rows that parsed: {ok} of {cases}");
}

/// Any typed string: never a panic, and a code that parses names exactly the secret its own
/// canonical spelling names.
#[test]
fn a_typed_recovery_code_parses_to_one_secret_or_is_refused() {
    let parsed = RefCell::new((0u64, 0u64));
    let codes: Vec<String> = (0..16).map(|_| NestKey::generate().expect("random").expose_recovery_code().expose()).collect();
    let near = (prop::sample::select(codes), any::<usize>(), "[0-9A-Za-z \\-]{0,2}", any::<bool>()).prop_map(|(code, at, insert, lower)| {
        let mut s: String = if lower { code.to_lowercase() } else { code };
        let i = at % (s.len() + 1);
        if insert.is_empty() {
            s = s.replace('-', "");
        } else if s.is_char_boundary(i) {
            s.insert_str(i, &insert);
        }
        s
    });
    let mut runner = TestRunner::new(config(4096, 0x5157_0204));
    let result = runner.run(&prop_oneof![3 => near, 1 => "\\PC{0,40}"], |typed| {
        let mut p = parsed.borrow_mut();
        p.0 += 1;
        if let Ok(code) = RecoveryCode::parse(&typed) {
            p.1 += 1;
            let key = NestKey::from_recovery_code(&code);
            let canonical = key.expose_recovery_code().expose();
            let back = RecoveryCode::parse(&canonical).expect("its own spelling parses");
            prop_assert_eq!(NestKey::from_recovery_code(&back).key_id(), key.key_id());
        }
        Ok(())
    });
    if let Err(e) = result {
        panic!("recovery code reader: {e}");
    }
    let (cases, ok) = parsed.into_inner();
    assert!(ok * 5 >= cases, "codes that parsed: {ok} of {cases}");
    assert!(ok < cases, "and some that did not");
}
