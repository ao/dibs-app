//! Record bodies, and the record IDENTITY the merge depends on.
//!
//! THE IDENTITY IS THE POINT OF THIS FILE. `DIBS-M62` criterion 3 requires that a log merged twice
//! leaves `copy_count` at 3 rather than 6, and its closing sentence hands the problem on: "A sum
//! that is idempotent is a sum over the set of records keyed by their own identity; the record
//! identity that makes it so is `DIBS-M56`'s to define." `DIBS-M56` defines the key namespace, the
//! six-digit counter, the 999,999 ceiling, the three writable prefixes and an ignore rule — and no
//! record identity. This model uses `(device_id, segment, ordinal)`, all three of which a reader
//! already has: the first two from the object's key and the third from its position in the replay.
//! Nothing is added to the wire for it.
//!
//! The payload codec is a stand-in. Fields are `key=value` joined by the unit separator 0x1F. The
//! real thing will be serde over something versioned; the model needs only something total and
//! deterministic, because what is under test is the framing and the merge rather than the encoding.

use std::collections::BTreeMap;

pub const SEP: u8 = 0x1F;

/// `(device_id, segment, ordinal)`. Ordering matters: the merge sorts by it so that every tie-break
/// that falls through to "the record itself" is still a function of the input set and not of
/// arrival order.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RecordId {
    pub device: String,
    pub segment: u32,
    pub ordinal: u32,
}

impl RecordId {
    pub fn render(&self) -> String {
        format!("{}/{:06}/{}", self.device, self.segment, self.ordinal)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Insert {
    pub hash: String,
    pub id: String,
    pub copy_count: i64,
    pub first_copied_at: String,
    pub last_copied_at: String,
    pub kind: String,
    pub preview_text: String,
    pub source_bundle_id: String,
    pub source_name: String,
    pub lamport: u64,
    /// UTI -> bytes, rendered as hex on the wire. `DIBS-496` criterion 6 requires that a secret
    /// clip's record carries 0 bytes of these; `scenario.rs` exercises that.
    pub flavors: BTreeMap<String, Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tombstone {
    pub hash: String,
    pub deleted_at: String,
    pub lamport: u64,
}

/// One field, one stamp. This is `DIBS-M65`'s third shape — "one counter per clip, carried PER
/// RECORD rather than per row" — which its finding 1 calls "the cheapest shape that satisfies both
/// documents". The plan's single `clips.lamport` column cannot give the per-field independence
/// `DIBS-496` criterion 5 asserts; a record that names the field it edited can.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldEdit {
    pub hash: String,
    pub field: String,
    pub value: Option<String>,
    pub lamport: u64,
}

pub const FIELD_PINNED: &str = "pinned";
pub const FIELD_PIN_ALIAS: &str = "pin_alias";
pub const FIELD_LABEL: &str = "label";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    Insert(Insert),
    Tombstone(Tombstone),
    FieldEdit(FieldEdit),
    /// A kind this build does not interpret. Carried rather than dropped, per `DIBS-M57`
    /// criterion 6, so a count over a replay is a count of what arrived.
    Uninterpreted { kind: u8 },
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn unhex(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len() / 2);
    let mut i = 0;
    while i + 1 < b.len() {
        let hi = (b[i] as char).to_digit(16).unwrap_or(0) as u8;
        let lo = (b[i + 1] as char).to_digit(16).unwrap_or(0) as u8;
        out.push((hi << 4) | lo);
        i += 2;
    }
    out
}

fn encode(pairs: Vec<(String, String)>) -> Vec<u8> {
    let joined: Vec<String> = pairs.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
    joined.join(&(SEP as char).to_string()).into_bytes()
}

fn decode(payload: &[u8]) -> BTreeMap<String, String> {
    let text = String::from_utf8_lossy(payload);
    let mut out = BTreeMap::new();
    if text.is_empty() {
        return out;
    }
    for field in text.split(SEP as char) {
        if let Some((k, v)) = field.split_once('=') {
            out.insert(k.to_string(), v.to_string());
        }
    }
    out
}

pub fn encode_insert(i: &Insert) -> Vec<u8> {
    let mut pairs = vec![
        ("hash".to_string(), i.hash.clone()),
        ("id".to_string(), i.id.clone()),
        ("copy_count".to_string(), i.copy_count.to_string()),
        ("first_copied_at".to_string(), i.first_copied_at.clone()),
        ("last_copied_at".to_string(), i.last_copied_at.clone()),
        ("kind".to_string(), i.kind.clone()),
        ("preview_text".to_string(), i.preview_text.clone()),
        ("source_bundle_id".to_string(), i.source_bundle_id.clone()),
        ("source_name".to_string(), i.source_name.clone()),
        ("lamport".to_string(), i.lamport.to_string()),
    ];
    for (uti, bytes) in &i.flavors {
        pairs.push((format!("flavor.{uti}"), hex(bytes)));
    }
    encode(pairs)
}

pub fn encode_tombstone(t: &Tombstone) -> Vec<u8> {
    encode(vec![
        ("hash".to_string(), t.hash.clone()),
        ("deleted_at".to_string(), t.deleted_at.clone()),
        ("lamport".to_string(), t.lamport.to_string()),
    ])
}

pub fn encode_field_edit(e: &FieldEdit) -> Vec<u8> {
    let mut pairs = vec![
        ("hash".to_string(), e.hash.clone()),
        ("field".to_string(), e.field.clone()),
        ("lamport".to_string(), e.lamport.to_string()),
    ];
    match &e.value {
        // `DIBS-M65` criterion 3: a CLEAR is an edit and has to beat an earlier set, so a null has
        // to travel as a merged value rather than as an absent key. `is_null` is how it travels.
        None => pairs.push(("is_null".to_string(), "1".to_string())),
        Some(v) => pairs.push(("value".to_string(), v.clone())),
    }
    encode(pairs)
}

pub fn decode_record(kind: u8, payload: &[u8]) -> Record {
    let f = decode(payload);
    let get = |k: &str| f.get(k).cloned().unwrap_or_default();
    let num = |k: &str| get(k).parse::<i64>().unwrap_or(0);
    let stamp = |k: &str| get(k).parse::<u64>().unwrap_or(0);
    match kind {
        crate::framing::KIND_CLIP => {
            let mut flavors = BTreeMap::new();
            for (k, v) in &f {
                if let Some(uti) = k.strip_prefix("flavor.") {
                    flavors.insert(uti.to_string(), unhex(v));
                }
            }
            Record::Insert(Insert {
                hash: get("hash"),
                id: get("id"),
                copy_count: num("copy_count"),
                first_copied_at: get("first_copied_at"),
                last_copied_at: get("last_copied_at"),
                kind: get("kind"),
                preview_text: get("preview_text"),
                source_bundle_id: get("source_bundle_id"),
                source_name: get("source_name"),
                lamport: stamp("lamport"),
                flavors,
            })
        }
        crate::framing::KIND_TOMBSTONE => Record::Tombstone(Tombstone {
            hash: get("hash"),
            deleted_at: get("deleted_at"),
            lamport: stamp("lamport"),
        }),
        crate::framing::KIND_FIELD_EDIT => Record::FieldEdit(FieldEdit {
            hash: get("hash"),
            field: get("field"),
            value: if f.contains_key("is_null") { None } else { Some(get("value")) },
            lamport: stamp("lamport"),
        }),
        other => Record::Uninterpreted { kind: other },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_insert_round_trips_including_its_flavours() {
        let mut flavors = BTreeMap::new();
        flavors.insert("public.utf8-plain-text".to_string(), b"hello".to_vec());
        flavors.insert("public.rtf".to_string(), vec![0, 1, 2, 255]);
        let i = Insert {
            hash: "h1".into(),
            id: "aaa".into(),
            copy_count: 3,
            first_copied_at: "2026-01-02T00:00:00.000Z".into(),
            last_copied_at: "2026-01-03T00:00:00.000Z".into(),
            kind: "text".into(),
            preview_text: "hello".into(),
            source_bundle_id: "com.apple.Terminal".into(),
            source_name: "Terminal".into(),
            lamport: 4,
            flavors,
        };
        let back = decode_record(crate::framing::KIND_CLIP, &encode_insert(&i));
        assert_eq!(back, Record::Insert(i));
    }

    /// The clear has to survive the codec as a clear and not as an empty string, or `DIBS-M65`
    /// criterion 3 cannot be written at all.
    #[test]
    fn a_cleared_field_round_trips_as_a_null_and_not_as_an_empty_string() {
        let e = FieldEdit { hash: "h1".into(), field: FIELD_PIN_ALIAS.into(), value: None, lamport: 7 };
        assert_eq!(decode_record(crate::framing::KIND_FIELD_EDIT, &encode_field_edit(&e)), Record::FieldEdit(e));
        let set_empty = FieldEdit { hash: "h1".into(), field: FIELD_PIN_ALIAS.into(), value: Some(String::new()), lamport: 7 };
        assert_eq!(
            decode_record(crate::framing::KIND_FIELD_EDIT, &encode_field_edit(&set_empty)),
            Record::FieldEdit(set_empty)
        );
    }

    #[test]
    fn an_unknown_kind_decodes_as_uninterpreted() {
        assert_eq!(decode_record(99, b"anything"), Record::Uninterpreted { kind: 99 });
    }
}
