//! Record payloads: the bytes inside a framed record, to [`merge::Record`] and back.
//!
//! `record.rs` owns the frame — kind, flags, length, checksums — and `merge.rs` owns the values.
//! The step between them was "unimplemented and unassigned" (`merge.rs`'s own words); this is it.
//!
//! # THE FORMAT, AND ITS VERSIONING
//!
//! One JSON object per record, with `"v": 1`. JSON because a payload is opened only after it has
//! been authenticated (`sync/crypto.rs`), so its parser faces nothing a holder of the secret did not
//! write; because a field added later is ignored by an older reader rather than breaking it; and
//! because a support case can read one. Sizes are small next to the 1 MiB record ceiling.
//!
//! Three rules decide what a reader does with what it cannot use, and each is the rule
//! `DIBS-M57` criterion 6 states for an unknown KIND, applied one level down:
//!
//! * an unknown kind is carried, with its bytes ([`merge::Record::Unknown`]);
//! * a known kind at a `v` this build does not know is carried the same way — a Mac from the
//!   future wrote it, and a later build of this one will read it from the stored lattice;
//! * a known kind whose payload does not parse is carried too, and not dropped: dropping it would
//!   make two builds disagree about whether a record exists, and carrying it costs its bytes.
//!
//! Unknown FIELDS in a known `v` are ignored, deliberately — that is what lets `v` stay 1 while
//! fields are added.
//!
//! # CONTENT RIDES ON THE CLIP RECORD, AND THE MERGE NEVER SEES IT
//!
//! A clip's bytes are not a convergence subject (`DIBS-M62` criterion 8: one hash covers only the
//! primary flavour, and two Macs may legitimately hold two different `public.html` bodies for it),
//! so [`merge::Insert`] has no content. The payload carries it beside the insert — small flavours
//! inline, larger ones as references to blobs — and [`decode`] hands it back separately, for the
//! apply step. See [`ClipContent`].

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use super::merge::{
    AliasClaim, Field, FieldEdit, Insert, ItemEdit, ItemKey, ItemRemoval, Literal, Provenance, Record,
    Tombstone,
};
use super::record::{
    self, Write1, KIND_ALIAS_CLAIM, KIND_CLIP, KIND_FIELD_EDIT, KIND_ITEM_EDIT, KIND_ITEM_REMOVAL,
    KIND_TOMBSTONE,
};

/// The payload version this build writes and reads.
pub const PAYLOAD_VERSION: u32 = 1;

/// A flavour at or under this many bytes rides inline in the clip record; a larger one is a blob.
/// Text clips — nearly all of them — fit, so a copy costs one record and no extra file in the folder.
pub const INLINE_FLAVOR_MAX_BYTES: usize = 32 * 1024;

/// The most inline bytes one clip record may carry, so a clip with many small flavours still frames
/// well under `record::MAX_RECORD_BYTES`. Flavours past it become blobs.
pub const INLINE_TOTAL_MAX_BYTES: usize = 256 * 1024;

/// One flavour of a clip, as it travels.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flavor {
    pub uti: String,
    /// The flavour's byte length, whichever way it travels.
    pub size: u64,
    #[serde(flatten)]
    pub body: FlavorBody,
}

impl fmt::Debug for Flavor {
    /// A flavour is the user's clipboard, so only its type and length are printed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let how = match &self.body {
            FlavorBody::Text { .. } => "inline text",
            FlavorBody::Hex { .. } => "inline bytes",
            FlavorBody::Blob { .. } => "blob",
            FlavorBody::TooLarge => "not synced: over sync.maxBlobBytes",
        };
        write!(f, "Flavor({} · {} bytes · {how})", self.uti, self.size)
    }
}

/// How a flavour's bytes travel.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "how", rename_all = "snake_case")]
pub enum FlavorBody {
    /// Inline and valid UTF-8 — the plain text, the HTML, the RTF of nearly every clip.
    Text { text: String },
    /// Inline and not UTF-8, as lowercase hex.
    Hex { hex: String },
    /// In `devices/<uuid>/blobs/<name>.dibs`, under each Mac that published it (providers.md R15);
    /// `name` is `local::blob_name_for` the clip's hash, the type and the size.
    Blob { name: String },
    /// Over `sync.maxBlobBytes`, so not synced. Said, rather than left out, so the other Mac knows
    /// the clip had it and can show "the image is on the Mac you copied it on" instead of nothing.
    TooLarge,
}

impl FlavorBody {
    /// The inline bytes, if the flavour travels inline.
    pub fn inline_bytes(&self) -> Option<Vec<u8>> {
        match self {
            FlavorBody::Text { text } => Some(text.as_bytes().to_vec()),
            FlavorBody::Hex { hex } => hex::decode(hex).ok(),
            FlavorBody::Blob { .. } | FlavorBody::TooLarge => None,
        }
    }
}

/// What a clip record carries besides the insert: its flavours.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ClipContent {
    pub flavors: Vec<Flavor>,
}

impl ClipContent {
    /// Every blob this clip's flavours need, by name.
    pub fn blob_names(&self) -> BTreeSet<String> {
        self.flavors
            .iter()
            .filter_map(|f| match &f.body {
                FlavorBody::Blob { name } => Some(name.clone()),
                _ => None,
            })
            .collect()
    }
}

/// A record decoded, with the content the merge does not take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    pub record: Record,
    pub content: Option<ClipContent>,
}

/// Why a record could not be encoded. A writer refuses rather than emitting what no reader accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    /// The record is a kind this build carries but never writes.
    NotWritable,
    /// The encoded payload would be over `record::MAX_RECORD_BYTES`.
    TooLarge { len: usize },
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodecError::NotWritable => f.write_str("this build does not write that kind of record"),
            CodecError::TooLarge { len } => write!(f, "a {len}-byte record is over the ceiling"),
        }
    }
}

impl std::error::Error for CodecError {}

// ---------------------------------------------------------------------------
// The wire shapes
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct Versioned {
    v: u32,
}

#[derive(Serialize, Deserialize)]
struct ClipWire {
    v: u32,
    hash: String,
    id: String,
    copy_count: u64,
    incarnation: u64,
    first_copied_at: String,
    last_copied_at: String,
    stamp: u64,
    utis: Vec<String>,
    preview: String,
    source_bundle_id: String,
    source_name: String,
    pinned: bool,
    pin_alias: Option<String>,
    meta_json: String,
    #[serde(default)]
    flavors: Vec<Flavor>,
}

#[derive(Serialize, Deserialize)]
struct TombstoneWire {
    v: u32,
    hash: String,
    deleted_at: String,
    stamp: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum LiteralWire {
    Bool(bool),
    Text(String),
}

#[derive(Serialize, Deserialize)]
struct FieldEditWire {
    v: u32,
    hash: String,
    field: String,
    value: Option<LiteralWire>,
    counter: u64,
}

#[derive(Serialize, Deserialize)]
struct AliasClaimWire {
    v: u32,
    letter: String,
    hash: Option<String>,
    counter: u64,
}

#[derive(Serialize, Deserialize)]
struct ItemEditWire {
    v: u32,
    collection: String,
    id: String,
    field: String,
    value: Option<String>,
    counter: u64,
}

#[derive(Serialize, Deserialize)]
struct ItemRemovalWire {
    v: u32,
    collection: String,
    id: String,
    counter: u64,
}

fn field_name(field: Field) -> &'static str {
    field.name()
}

fn field_from(name: &str) -> Option<Field> {
    Some(match name {
        "pinned" => Field::Pinned,
        "pin_alias" => Field::PinAlias,
        "label" => Field::Label,
        "secret" => Field::Secret,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------

/// Encode one record — and, for a clip, its content — as the framed record's kind and payload.
pub fn encode(record: &Record, content: Option<&ClipContent>) -> Result<Write1, CodecError> {
    let (kind, json) = match record {
        Record::Insert(insert) => (
            KIND_CLIP,
            serde_json::to_vec(&ClipWire {
                v: PAYLOAD_VERSION,
                hash: insert.hash.clone(),
                id: insert.id.clone(),
                copy_count: insert.copy_count,
                incarnation: insert.incarnation,
                first_copied_at: insert.first_copied_at.clone(),
                last_copied_at: insert.last_copied_at.clone(),
                stamp: insert.existence_lamport,
                utis: insert.utis.iter().cloned().collect(),
                preview: insert.preview.clone(),
                source_bundle_id: insert.provenance.source_bundle_id.clone(),
                source_name: insert.provenance.source_name.clone(),
                pinned: insert.pinned,
                pin_alias: insert.pin_alias.clone(),
                meta_json: insert.meta_json.clone(),
                flavors: content.map(|c| c.flavors.clone()).unwrap_or_default(),
            }),
        ),
        Record::Tombstone(t) => (
            KIND_TOMBSTONE,
            serde_json::to_vec(&TombstoneWire {
                v: PAYLOAD_VERSION,
                hash: t.hash.clone(),
                deleted_at: t.deleted_at.clone(),
                stamp: t.existence_lamport,
            }),
        ),
        Record::FieldEdit(e) => (
            KIND_FIELD_EDIT,
            serde_json::to_vec(&FieldEditWire {
                v: PAYLOAD_VERSION,
                hash: e.hash.clone(),
                field: field_name(e.field).to_owned(),
                value: e.value.as_ref().map(|l| match l {
                    Literal::Bool(b) => LiteralWire::Bool(*b),
                    Literal::Text(t) => LiteralWire::Text(t.clone()),
                }),
                counter: e.counter,
            }),
        ),
        Record::AliasClaim(c) => (
            KIND_ALIAS_CLAIM,
            serde_json::to_vec(&AliasClaimWire {
                v: PAYLOAD_VERSION,
                letter: c.letter.clone(),
                hash: c.hash.clone(),
                counter: c.counter,
            }),
        ),
        Record::ItemEdit(e) => (
            KIND_ITEM_EDIT,
            serde_json::to_vec(&ItemEditWire {
                v: PAYLOAD_VERSION,
                collection: e.item.collection.clone(),
                id: e.item.id.clone(),
                field: e.field.clone(),
                value: e.value.clone(),
                counter: e.counter,
            }),
        ),
        Record::ItemRemoval(r) => (
            KIND_ITEM_REMOVAL,
            serde_json::to_vec(&ItemRemovalWire {
                v: PAYLOAD_VERSION,
                collection: r.item.collection.clone(),
                id: r.item.id.clone(),
                counter: r.counter,
            }),
        ),
        // A carried record is never re-published: it is another Mac's, under that Mac's key.
        Record::Unknown { .. } => return Err(CodecError::NotWritable),
    };
    // serde_json cannot fail on these shapes: every map key is a string and nothing is a float.
    let payload = json.map_err(|_| CodecError::NotWritable)?;
    if payload.len() > record::MAX_RECORD_BYTES as usize {
        return Err(CodecError::TooLarge { len: payload.len() });
    }
    Ok(Write1 { kind, payload })
}

// ---------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------

/// Decode one replayed record. Never fails and never drops: what cannot be read is carried.
pub fn decode(wire: &record::Record) -> Decoded {
    let carried = || Decoded {
        record: Record::Unknown { kind: wire.kind, flags: wire.flags, payload: wire.payload.clone() },
        content: None,
    };
    if !wire.interpreted {
        return carried();
    }
    // A known kind from a future payload version is carried, like an unknown kind.
    match serde_json::from_slice::<Versioned>(&wire.payload) {
        Ok(Versioned { v: PAYLOAD_VERSION }) => {}
        _ => return carried(),
    }
    let decoded = match wire.kind {
        KIND_CLIP => serde_json::from_slice::<ClipWire>(&wire.payload).ok().map(|w| {
            let content = ClipContent { flavors: w.flavors };
            Decoded {
                record: Record::Insert(Box::new(Insert {
                    hash: w.hash,
                    id: w.id,
                    copy_count: w.copy_count,
                    incarnation: w.incarnation,
                    first_copied_at: w.first_copied_at,
                    last_copied_at: w.last_copied_at,
                    existence_lamport: w.stamp,
                    utis: w.utis.into_iter().collect(),
                    preview: w.preview,
                    provenance: Provenance {
                        source_bundle_id: w.source_bundle_id,
                        source_name: w.source_name,
                    },
                    pinned: w.pinned,
                    pin_alias: w.pin_alias,
                    meta_json: w.meta_json,
                })),
                content: Some(content),
            }
        }),
        KIND_TOMBSTONE => serde_json::from_slice::<TombstoneWire>(&wire.payload).ok().map(|w| Decoded {
            record: Record::Tombstone(Tombstone {
                hash: w.hash,
                deleted_at: w.deleted_at,
                existence_lamport: w.stamp,
            }),
            content: None,
        }),
        KIND_FIELD_EDIT => serde_json::from_slice::<FieldEditWire>(&wire.payload).ok().and_then(|w| {
            Some(Decoded {
                record: Record::FieldEdit(FieldEdit {
                    hash: w.hash,
                    field: field_from(&w.field)?,
                    value: w.value.map(|l| match l {
                        LiteralWire::Bool(b) => Literal::Bool(b),
                        LiteralWire::Text(t) => Literal::Text(t),
                    }),
                    counter: w.counter,
                }),
                content: None,
            })
        }),
        KIND_ALIAS_CLAIM => serde_json::from_slice::<AliasClaimWire>(&wire.payload).ok().map(|w| Decoded {
            record: Record::AliasClaim(AliasClaim { letter: w.letter, hash: w.hash, counter: w.counter }),
            content: None,
        }),
        KIND_ITEM_EDIT => serde_json::from_slice::<ItemEditWire>(&wire.payload).ok().map(|w| Decoded {
            record: Record::ItemEdit(ItemEdit {
                item: ItemKey { collection: w.collection, id: w.id },
                field: w.field,
                value: w.value,
                counter: w.counter,
            }),
            content: None,
        }),
        KIND_ITEM_REMOVAL => serde_json::from_slice::<ItemRemovalWire>(&wire.payload).ok().map(|w| Decoded {
            record: Record::ItemRemoval(ItemRemoval {
                item: ItemKey { collection: w.collection, id: w.id },
                counter: w.counter,
            }),
            content: None,
        }),
        _ => None,
    };
    // A field name this build does not know (a FieldEdit on a field added later) is carried too.
    decoded.unwrap_or_else(carried)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire(write: &Write1) -> record::Record {
        record::Record {
            kind: write.kind,
            flags: 0,
            payload: write.payload.clone(),
            ordinal: 0,
            interpreted: (KIND_CLIP..=KIND_ALIAS_CLAIM).contains(&write.kind),
        }
    }

    fn insert() -> Insert {
        Insert {
            hash: "sha-x".into(),
            id: "0192-id".into(),
            copy_count: 3,
            incarnation: 7,
            first_copied_at: "2026-10-01T09:00:00.000Z".into(),
            last_copied_at: "2026-10-28T09:00:00.000Z".into(),
            existence_lamport: 12,
            utis: ["public.utf8-plain-text".to_owned(), "public.html".to_owned()].into_iter().collect(),
            preview: "a preview".into(),
            provenance: Provenance { source_bundle_id: "com.apple.Safari".into(), source_name: "Safari".into() },
            pinned: true,
            pin_alias: Some("t".into()),
            meta_json: r#"{"label":"deploy"}"#.into(),
        }
    }

    #[test]
    fn every_writable_record_round_trips_and_a_clip_keeps_its_content() {
        let content = ClipContent {
            flavors: vec![
                Flavor { uti: "public.utf8-plain-text".into(), size: 5, body: FlavorBody::Text { text: "hello".into() } },
                Flavor { uti: "public.tiff".into(), size: 2, body: FlavorBody::Hex { hex: "ff00".into() } },
                Flavor { uti: "public.png".into(), size: 900_000, body: FlavorBody::Blob { name: "ab".repeat(32) } },
                Flavor { uti: "public.movie".into(), size: 90_000_000, body: FlavorBody::TooLarge },
            ],
        };
        let records = vec![
            Record::Insert(Box::new(insert())),
            Record::Tombstone(Tombstone { hash: "sha-x".into(), deleted_at: "2026-10-02T00:00:00.000Z".into(), existence_lamport: 9 }),
            Record::FieldEdit(FieldEdit { hash: "h".into(), field: Field::Secret, value: Some(Literal::Bool(true)), counter: 4 }),
            Record::FieldEdit(FieldEdit { hash: "h".into(), field: Field::Label, value: Some(Literal::Text("n".into())), counter: 5 }),
            Record::FieldEdit(FieldEdit { hash: "h".into(), field: Field::PinAlias, value: None, counter: 6 }),
            Record::AliasClaim(AliasClaim { letter: "t".into(), hash: Some("h".into()), counter: 7 }),
            Record::AliasClaim(AliasClaim { letter: "u".into(), hash: None, counter: 8 }),
            Record::ItemEdit(ItemEdit { item: ItemKey::new("notes", "n1"), field: "body".into(), value: Some("text".into()), counter: 9 }),
            Record::ItemEdit(ItemEdit { item: ItemKey::new("settings", "appearance.theme"), field: "value".into(), value: None, counter: 10 }),
            Record::ItemRemoval(ItemRemoval { item: ItemKey::new("notes", "n1"), counter: 11 }),
        ];
        for record in records {
            let clip = matches!(record, Record::Insert(_));
            let write = encode(&record, clip.then_some(&content)).expect("encodes");
            let back = decode(&wire(&write));
            assert_eq!(back.record, record);
            assert_eq!(back.content.as_ref(), clip.then_some(&content));
        }
        assert_eq!(content.blob_names(), ["ab".repeat(32)].into_iter().collect());
        assert_eq!(content.flavors[1].body.inline_bytes(), Some(vec![0xff, 0x00]));
    }

    #[test]
    fn a_carried_record_is_never_written_again() {
        assert_eq!(encode(&Record::unknown(99), None), Err(CodecError::NotWritable));
    }

    #[test]
    fn what_cannot_be_read_is_carried_with_its_bytes_and_never_dropped() {
        let ok = encode(&Record::Tombstone(Tombstone { hash: "h".into(), deleted_at: "t".into(), existence_lamport: 1 }), None)
            .expect("encodes");
        let future = br#"{"v":2,"hash":"h","something":"new"}"#.to_vec();
        let cases: Vec<(u8, Vec<u8>, bool)> = vec![
            (99, ok.payload.clone(), false),                 // an unknown kind
            (KIND_TOMBSTONE, future.clone(), true),          // a known kind at a future version
            (KIND_TOMBSTONE, b"{ not json".to_vec(), true),  // a known kind that does not parse
            (KIND_CLIP, ok.payload.clone(), true),           // a known kind with another kind's payload
            (KIND_FIELD_EDIT, br#"{"v":1,"hash":"h","field":"colour","value":null,"counter":1}"#.to_vec(), true),
        ];
        for (kind, payload, interpreted) in cases {
            let decoded = decode(&record::Record { kind, flags: 0, payload: payload.clone(), ordinal: 3, interpreted });
            assert_eq!(decoded.record, Record::Unknown { kind, flags: 0, payload }, "kind {kind}");
            assert!(decoded.content.is_none());
        }
        // Unknown FIELDS in a known version are ignored: that is how fields are added under v1.
        let mut extended: serde_json::Value = serde_json::from_slice(&ok.payload).expect("json");
        extended["added_later"] = serde_json::json!("a field from a newer build");
        let decoded = decode(&wire(&Write1 { kind: KIND_TOMBSTONE, payload: serde_json::to_vec(&extended).expect("json") }));
        assert!(matches!(decoded.record, Record::Tombstone(_)));
    }

    #[test]
    fn a_flavors_debug_names_its_type_and_length_and_never_its_bytes() {
        let f = Flavor { uti: "public.utf8-plain-text".into(), size: 22, body: FlavorBody::Text { text: "sk-live-8f2b91c04ad7e6".into() } };
        let shown = format!("{f:?}");
        assert!(!shown.contains("sk-live"), "{shown}");
        assert!(shown.contains("22 bytes"));
        let shown = format!("{:?}", Decoded { record: Record::Insert(Box::new(insert())), content: Some(ClipContent { flavors: vec![f] }) });
        assert!(!shown.contains("sk-live") && !shown.contains("a preview"), "{shown}");
    }
}
