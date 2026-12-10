//! The two readers of what this Mac stored or a person typed: a LATTICE ROW
//! (`sync::persist::decode_entry`, the plaintext of one sealed `sync_lattice` row) and a RECOVERY
//! CODE (`sync::crypto::RecoveryCode::parse`).
//!
//! A row is sealed, so in the product its plaintext is what this build or an earlier one wrote —
//! but a database is a file a backup tool, a disk error or a hand repair can change, and a row that
//! opened under the right name is still parsed. A recovery code is typed.
//!
//! - nothing panics;
//! - a row that parses re-encodes to a row that parses to the same entry, so a load → save → load
//!   cannot drift;
//! - a code that parses names one secret, and that secret's own code parses to it — whatever
//!   spelling was typed (case, dashes, spaces, the letters Crockford reads as digits).
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::sync::crypto::{NestKey, RecoveryCode};
use dibs_lib::sync::persist;

#[derive(Debug, arbitrary::Arbitrary)]
struct Input {
    row: Vec<u8>,
    code: String,
}

fuzz_target!(|input: Input| {
    if let Some(entry) = persist::decode_entry(&input.row) {
        let again = persist::decode_entry(&persist::encode_entry(&entry)).expect("an entry re-encodes to a row that parses");
        assert_eq!(again, entry, "load → save → load drifted");
    }

    if let Ok(code) = RecoveryCode::parse(&input.code) {
        let key = NestKey::from_recovery_code(&code);
        let shown = key.expose_recovery_code().expose();
        let back = RecoveryCode::parse(&shown).expect("a code's own spelling parses");
        assert_eq!(NestKey::from_recovery_code(&back).key_id(), key.key_id());
    }
});
