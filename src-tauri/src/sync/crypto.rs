//! The Nest's encryption: one secret only the owner's Macs hold, and nothing anyone else can forge.
//!
//! This is the only file in `sync/` that names a cipher. It names no platform API, no
//! `#[cfg(target_os)]` and no filesystem, so the same bytes are produced and consumed on every
//! target: `aws-lc-rs` is already compiled into the app for TLS, and its ChaCha20-Poly1305, HKDF,
//! HMAC and random number generator are what this file is built from.
//!
//! # WHY NOT `age` ANY MORE — the ruling of 2026-10-28
//!
//! The first version sealed every object with `age` to each device's X25519 public key. `age`'s
//! own documentation is explicit that this is not authentication: *anyone who knows a recipient
//! can encrypt a file to it*, and a Nest's recipients are public by design — they sat in
//! `meta/devices/` in the clear. So anyone with write access to the synced folder (a shared iCloud
//! folder's other members, a sync client gone wrong, malware with Drive access but not Keychain
//! access) could write a segment every Mac would decrypt, believe and merge. The record framing
//! reserved 64 bytes for an Ed25519 signature that was never written.
//!
//! The fix is a SHARED SECRET. Every object is sealed with a key derived from one 128-bit secret
//! that only the owner's Macs hold, using an AEAD whose tag a party without the secret cannot
//! produce. That makes a forged, altered or relocated object fail to open — the same check that
//! decrypts it — with no signature, no per-device key pair and no registry of public keys.
//!
//! The cost is stated, not hidden: every Mac holding the secret can write an object any other Mac
//! accepts. That is the right trust boundary for one person's own Macs, and it is the same one
//! iCloud Keychain itself draws.
//!
//! # THE SECRET AND WHAT IS DERIVED FROM IT
//!
//! [`NestKey`] is 16 random bytes. Everything else is derived, with a distinct label each, so no
//! two uses share a key and none can be turned into another:
//!
//! | Derived | How | Used for |
//! |---|---|---|
//! | key id | `HMAC(secret, "dibs/key-id/v1")[..8]` | in every header, so a wrong key is said so rather than reported as damage |
//! | object key | `HKDF(secret, salt, "dibs/nest/object/v1\0" ‖ key)` | one key per object, bound to the object's KEY |
//! | blob-name key | `HKDF(secret, -, "dibs/nest/blob-name/v1")` | blob names, so the folder never shows a content hash |
//! | at-rest key | `HKDF(secret, -, "dibs/at-rest/v1")` | the lattice and the outbox in `dibs.db` |
//! | device-id key | `HKDF(secret, -, "dibs/device-id/v2")` | this Mac's directory name, from its hardware id ([`NestKey::device_tag`]) |
//! | chain key | `HKDF(secret, -, "dibs/segment-chain/v1")` | the chain over each Mac's segments its registry entry carries ([`NestKey::chain_step`]) |
//!
//! Binding the object's key (its path in the Nest) into its encryption key means a segment copied
//! under another device's prefix, or renamed to another number, does not open there at all. The
//! placement check in `record.rs` is still run, and now it is a second line rather than the only one.
//!
//! # THE ENVELOPE
//!
//! ```text
//! HEADER — 56 bytes, authenticated as associated data by every chunk
//!   0   8  magic        b"DIBNEST2"
//!   8   8  key id       which secret sealed it
//!  16  32  salt         random, per object
//!  48   8  inner length u64 LE, the PADDED length of what the chunks hold (below)
//! INNER — what the chunks encrypt, `padded_len(8 + n)` bytes for an n-byte plaintext
//!   0   8  length       u64 LE, the plaintext's own byte count — inside the encryption
//!   8   n  plaintext
//!   …      zeros, to the padded length
//! CHUNKS — max(1, ⌈inner length / 64 KiB⌉) of them
//!   ciphertext (64 KiB, the last may be shorter) ‖ 16-byte Poly1305 tag
//!   nonce = chunk index, u64 BE in bytes 3..11 ‖ 0x01 if last else 0x00
//! ```
//!
//! The 64 KiB chunk and the last-chunk flag are `age`'s STREAM construction, kept on purpose: a
//! download in flight still yields every whole chunk that has arrived. (The engine no longer
//! APPLIES a segment's prefix — a cut needs no secret, and what it cuts off may be the undoing of
//! what it leaves — but a prefix still opens, and the record layer still frames it.)
//!
//! The magic and every label in the table above took Dibs's name once, in 0.5.1, keeping their
//! width and their version numbers. Nothing had to be re-keyed or read twice: no object had ever
//! been sealed under the earlier names, because sync had never been set up on the only install
//! (no sync folder and no sync key, checked 2026-12-08). From here they are a format again, frozen
//! because two builds on two Macs read each other's objects.
//!
//! # PADDING — what the length of a file says (review item #10, 2026-10-29)
//!
//! Version 1 of the envelope, `DIBNEST1`, declared the plaintext's exact length in the clear, and a
//! text clip rides in a segment twice (preview and inline), so a password's length could be read
//! off the folder to a few bytes.
//! Now the exact length is inside the first chunk and the object is padded: to [`MIN_PADDED_BYTES`]
//! below it, and above it to Padmé's buckets (Nikitin et al., "Reducing Metadata Leakage from
//! Encrypted Files and Communication with PURBs", 2019) — the length is rounded up so that only its
//! top `⌊log2 E⌋ + 1` bits survive, where `E = ⌊log2 L⌋`, which leaks O(log log L) bits and costs at
//! most 6.25 % above 1 KiB (3.2 % above 64 KiB). Every clip, registry entry and retirement under
//! 1 KiB — nearly all of them — is one size; an image's size says which of about 16 steps per
//! doubling it is in. Measured over the shapes the folder holds: `docs/superpowers/CONTINUE-sync-and-convergence.md`.
//!
//! # ARRIVAL AND DAMAGE ARE NOW TOLD APART HERE, and `age` could not
//!
//! `age` could not distinguish a file cut mid-chunk from a file with a flipped byte — both read as
//! "decryption error". The envelope declares its plaintext length, so it knows exactly how many
//! bytes a whole object has:
//!
//! * fewer bytes than that, every present chunk authentic → [`Stop::Truncated`], arrival;
//! * a chunk whose bytes are ALL present that fails its tag → [`Stop::Unauthenticated`], damage or
//!   tampering — no download in flight explains it;
//! * more bytes than that → [`Stop::TrailingBytes`], damage.
//!
//! The declared length is authenticated by the first chunk's tag. Until that chunk has arrived it is
//! a claim, and an attacker can make a short object claim to be long — so "truncated" can be a lie
//! that never resolves. The transport's give-up policy owns that case (`sync/engine.rs`): an object
//! that stays truncated while the provider says it is fully downloaded and its length does not move
//! is damage after a bounded number of polls.
//!
//! # KEY MATERIAL
//!
//! [`NestKey`] follows `secrets.rs`'s `ApiKey`: `Debug` and `Display` print a placeholder, there is
//! no `PartialEq`, and [`NestKey::expose_recovery_code`] is the one grep-able way out. Known gap, the
//! same one `secrets.rs:84-88` states: the bytes are not zeroed on drop.

use std::fmt;

use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305, NONCE_LEN};
use aws_lc_rs::{hkdf, hmac};
use sha2::{Digest, Sha256};

/// Plaintext bytes per chunk: 64 KiB, `age`'s STREAM number.
pub const CHUNK_PLAINTEXT_BYTES: usize = 64 * 1024;
/// Poly1305's tag.
pub const CHUNK_TAG_BYTES: usize = 16;
/// `b"DIBNEST2"`, the first eight bytes of every Nest object. `DIBNEST1` declared the plaintext's
/// length in the clear and was not padded; nothing reads it (sync never shipped with it).
pub const MAGIC: &[u8; 8] = b"DIBNEST2";
/// The header's width.
pub const HEADER_BYTES: usize = 56;
/// The plaintext's own length, the first bytes of the first chunk.
pub const LENGTH_PREFIX_BYTES: usize = 8;
/// The size every object's inner bytes are padded up to at least: one bucket for everything small.
pub const MIN_PADDED_BYTES: u64 = 1024;
/// The secret's width: 128 bits, which is what a recovery code a person can type carries.
pub const SECRET_BYTES: usize = 16;
/// The key id's width.
pub const KEY_ID_BYTES: usize = 8;
/// The largest plaintext an object may declare, refused before anything is allocated for it: a
/// corrupted length field must not be able to ask for 16 EiB. Above `sync.maxBlobBytes`' ceiling.
pub const MAX_OBJECT_BYTES: u64 = 256 * 1024 * 1024;

const SALT_BYTES: usize = 32;
const KEY_ID_LABEL: &[u8] = b"dibs/key-id/v1";
const OBJECT_LABEL: &[u8] = b"dibs/nest/object/v1\0";
const BLOB_NAME_LABEL: &[u8] = b"dibs/nest/blob-name/v1";
const AT_REST_LABEL: &[u8] = b"dibs/at-rest/v1";
const ROW_LABEL: &[u8] = b"dibs/at-rest/row/v1\0";
const RECOVERY_LABEL: &[u8] = b"dibs/recovery-code/v1";
const DEVICE_ID_LABEL: &[u8] = b"dibs/device-id/v2";
const SEGMENT_CHAIN_LABEL: &[u8] = b"dibs/segment-chain/v1";

// ---------------------------------------------------------------------------
// Errors and stops
// ---------------------------------------------------------------------------

/// Why a seal or an open failed outright. Every sentence is fixed and carries no key material,
/// because these reach logs and the status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CryptoError {
    /// Not a Nest object at all: the magic is wrong. A `.DS_Store`, a stray file, another tool's.
    NotOurs,
    /// A Nest object sealed with a different secret — another Nest's, or this one's before the
    /// user chose a new one. Not damage, and said differently, because the remedy is the recovery
    /// code from the Mac that made it.
    WrongKey,
    /// The object declares a plaintext larger than [`MAX_OBJECT_BYTES`].
    TooLarge,
    /// The plaintext is larger than this format can seal.
    PlaintextTooLarge,
    /// A strict open met an object that is not whole yet.
    Incomplete,
    /// A strict open met a chunk that did not authenticate, or bytes past the end.
    Unauthenticated,
    /// The system random number generator failed. On macOS this does not happen; it is a variant
    /// rather than a panic because a sync loop must not take the process down.
    Random,
    /// The cipher refused a key or a nonce, which only a bug here can cause.
    Internal,
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            CryptoError::NotOurs => "this is not a Dibs sync file",
            CryptoError::WrongKey => "this file was encrypted by a different sync key",
            CryptoError::TooLarge => "this file declares more data than a sync file can hold",
            CryptoError::PlaintextTooLarge => "this is more data than a sync file can hold",
            CryptoError::Incomplete => "this file has not finished arriving",
            CryptoError::Unauthenticated => "this file is damaged or was altered",
            CryptoError::Random => "the system random number generator failed",
            CryptoError::Internal => "the encryption layer failed",
        })
    }
}

impl std::error::Error for CryptoError {}

/// Why [`open_prefix`] stopped handing up plaintext.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// Every chunk authenticated, the last one carried the last-chunk flag, and nothing follows.
    Complete,
    /// Fewer bytes than a whole object has. Every chunk returned is authentic; the rest has not
    /// arrived. `missing` is how many bytes short the object is of its declared length.
    Truncated { missing: u64 },
    /// A chunk all of whose bytes are present failed its tag: damage or tampering. Every chunk
    /// before it is returned and is authentic.
    Unauthenticated { chunk: u64 },
    /// More bytes than the declared length accounts for. The object is damage; nothing after the
    /// declared end is read.
    TrailingBytes { extra: u64 },
}

impl Stop {
    /// Whether waiting could change the answer: only for a truncated object.
    pub fn more_may_arrive(&self) -> bool {
        matches!(self, Stop::Truncated { .. })
    }

    /// Whether this is a permanent fault in the object.
    pub fn is_damage(&self) -> bool {
        matches!(self, Stop::Unauthenticated { .. } | Stop::TrailingBytes { .. })
    }
}

/// What [`open_prefix`] recovered.
#[derive(Clone, PartialEq, Eq)]
pub struct Opened {
    /// The plaintext of every chunk that authenticated, in order — always a prefix of the real
    /// plaintext, never garbage.
    pub plaintext: Vec<u8>,
    /// Why it stopped.
    pub stop: Stop,
    /// The object's salt: a fingerprint that changes whenever the object is re-sealed, so a resume
    /// point bound to it notices an object replaced under the same key.
    pub salt: [u8; SALT_BYTES],
}

impl fmt::Debug for Opened {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Opened")
            .field("plaintext", &format_args!("<{} bytes>", self.plaintext.len()))
            .field("stop", &self.stop)
            .finish()
    }
}

// ---------------------------------------------------------------------------
// The secret
// ---------------------------------------------------------------------------

/// The Nest's one secret: 16 random bytes held by every Mac that syncs, and by nothing else.
///
/// Stored as its recovery code (see [`RecoveryCode`]) in the Keychain, so the item a person might
/// one day read out of Keychain Access is the same string they would type on another Mac.
#[derive(Clone)]
pub struct NestKey {
    secret: [u8; SECRET_BYTES],
}

impl NestKey {
    /// Mint a new secret. The one impure function in this file: it draws from the system RNG.
    pub fn generate() -> Result<Self, CryptoError> {
        let mut secret = [0u8; SECRET_BYTES];
        random(&mut secret)?;
        Ok(Self { secret })
    }

    /// The secret a recovery code spells.
    pub fn from_recovery_code(code: &RecoveryCode) -> Self {
        Self { secret: code.secret }
    }

    /// The recovery code: the ONE way key material leaves this type, named so that an audit for
    /// "where does the sync secret get read" is a single grep. Callers: the Keychain, and the
    /// Settings row that shows the code to the user who asked for it.
    pub fn expose_recovery_code(&self) -> RecoveryCode {
        RecoveryCode { secret: self.secret }
    }

    /// Which secret this is, publicly: safe to write into every header and to print.
    pub fn key_id(&self) -> KeyId {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.secret);
        let tag = hmac::sign(&key, KEY_ID_LABEL);
        let mut id = [0u8; KEY_ID_BYTES];
        id.copy_from_slice(&tag.as_ref()[..KEY_ID_BYTES]);
        KeyId(id)
    }

    /// The name a blob of `content_hash` goes by in the Nest: 64 lowercase hex characters that say
    /// nothing about the content to anyone without the secret. A raw hash would let anyone who can
    /// list the folder test whether it holds a clip they can guess — a password, an address.
    pub fn blob_name(&self, content_hash: &str) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.derive(BLOB_NAME_LABEL, &[]));
        hex::encode(hmac::sign(&key, content_hash.as_bytes()).as_ref())
    }

    /// The key that seals rows at rest in this Mac's database.
    pub fn at_rest(&self) -> AtRestKey {
        AtRestKey { key: self.derive(AT_REST_LABEL, &[]) }
    }

    /// What this Mac's directory in the Nest is named from: an HMAC of its hardware id under a key
    /// derived from the secret (review item #11). It was a digest of the hardware id and the KEY
    /// ID — and the key id is in every header, so anyone with the folder and a candidate hardware
    /// UUID (an MDM inventory, an analytics feed) could name the Mac behind each directory.
    pub fn device_tag(&self, hardware_id: &str) -> [u8; 32] {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.derive(DEVICE_ID_LABEL, &[]));
        let mut ctx = hmac::Context::with_key(&key);
        // Length-prefixed, so no hardware id can be read as another one plus a suffix.
        ctx.update(&(hardware_id.len() as u64).to_le_bytes());
        ctx.update(hardware_id.as_bytes());
        let mut out = [0u8; 32];
        out.copy_from_slice(ctx.sign().as_ref());
        out
    }

    /// [`Self::device_tag`] of this machine AND a user account on it: both length-prefixed under the
    /// same keyed HMAC, so moving the boundary between them — a character across, one side emptied
    /// into the other, a separator or a NUL inside either — never gives another pair's tag, nor the
    /// machine's tag alone (whose input is one length and one id, 8 bytes shorter than any pair's).
    pub fn device_tag_for(&self, hardware_id: &str, account: &str) -> [u8; 32] {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.derive(DEVICE_ID_LABEL, &[]));
        let mut ctx = hmac::Context::with_key(&key);
        for part in [hardware_id, account] {
            ctx.update(&(part.len() as u64).to_le_bytes());
            ctx.update(part.as_bytes());
        }
        let mut out = [0u8; 32];
        out.copy_from_slice(ctx.sign().as_ref());
        out
    }

    /// A segment's digest for the chain each Mac's registry entry carries (`sync::devices::Head`):
    /// keyed, so the digests a Mac keeps in its database say nothing about a segment to anyone
    /// without the secret.
    pub fn segment_digest(&self, plaintext: &[u8]) -> [u8; 32] {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.derive(SEGMENT_CHAIN_LABEL, &[]));
        let mut ctx = hmac::Context::with_key(&key);
        ctx.update(b"digest\0");
        ctx.update(plaintext);
        let mut out = [0u8; 32];
        out.copy_from_slice(ctx.sign().as_ref());
        out
    }

    /// One link of a device's segment chain: the chain through segment `segment - 1`, then that
    /// segment's digest. A reader that has every one of a device's segments recomputes it, and a
    /// segment replaced, re-numbered or missing changes it.
    pub fn chain_step(&self, device: &[u8; 16], prev: &[u8; 32], segment: u32, digest: &[u8; 32]) -> [u8; 32] {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.derive(SEGMENT_CHAIN_LABEL, &[]));
        let mut ctx = hmac::Context::with_key(&key);
        ctx.update(b"step\0");
        ctx.update(device);
        ctx.update(prev);
        ctx.update(&segment.to_be_bytes());
        ctx.update(digest);
        let mut out = [0u8; 32];
        out.copy_from_slice(ctx.sign().as_ref());
        out
    }

    /// HKDF-SHA256 over the secret: `info = label ‖ context`, an empty salt unless one is given.
    fn derive(&self, label: &[u8], context: &[u8]) -> [u8; 32] {
        derive_with_salt(&self.secret, &[], label, context)
    }
}

impl fmt::Debug for NestKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NestKey(<redacted>)")
    }
}

impl fmt::Display for NestKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

fn derive_with_salt(ikm: &[u8], salt: &[u8], label: &[u8], context: &[u8]) -> [u8; 32] {
    struct Len32;
    impl hkdf::KeyType for Len32 {
        fn len(&self) -> usize {
            32
        }
    }
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(ikm);
    let info = [label, context];
    let mut out = [0u8; 32];
    // `expand` refuses only an output above 255 × 32 bytes and `fill` only a length mismatch;
    // neither is reachable with a fixed 32, so the zero key that would follow is unreachable too.
    if let Ok(okm) = prk.expand(&info, Len32) {
        let _ = okm.fill(&mut out);
    }
    out
}

fn random(out: &mut [u8]) -> Result<(), CryptoError> {
    aws_lc_rs::rand::fill(out).map_err(|_| CryptoError::Random)
}

/// The public name of a secret. Eight bytes, printed as hex.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyId(pub [u8; KEY_ID_BYTES]);

impl KeyId {
    pub fn to_hex(self) -> String {
        hex::encode(self.0)
    }

    /// A key id from its hex form; `None` for anything that is not [`KEY_ID_BYTES`] of hex.
    pub fn from_hex(hex_value: &str) -> Option<Self> {
        let bytes = hex::decode(hex_value).ok()?;
        Some(KeyId(bytes.try_into().ok()?))
    }
}

impl fmt::Debug for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeyId({})", self.to_hex())
    }
}

impl fmt::Display for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

// ---------------------------------------------------------------------------
// The recovery code
// ---------------------------------------------------------------------------

/// The secret as a person types it: 28 characters of Crockford base32 in seven groups of four,
/// `7KQ2-…`, carrying the 128-bit secret and a 12-bit checksum.
///
/// # WHY THIS CODE EXISTS
///
/// The secret lives in a synchronizable iCloud Keychain item where the build allows one, and that
/// needs an entitlement only a paid Developer ID signs; Dibs today is signed with a self-signed
/// identity, which gets the login keychain only (`docs/superpowers/sync-two-mac-test-plan.md`). So
/// this code is how a second Mac joins: the first Mac shows it in Settings › Sync, the person types
/// it on the second. It is also the backstop if iCloud Keychain is off or reset.
///
/// Crockford's alphabet has no I, L, O or U, decodes `i`/`l` as 1 and `o` as 0, and ignores case,
/// dashes and spaces — so a code read aloud, written down or retyped survives the usual confusions.
/// The checksum turns a typo into "that code has a mistake in it" with odds of 4,095 in 4,096,
/// rather than into "this file was encrypted by a different sync key" after a download.
#[derive(Clone)]
pub struct RecoveryCode {
    secret: [u8; SECRET_BYTES],
}

/// Why a typed code was not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryCodeError {
    /// Not 28 characters once dashes and spaces are removed.
    WrongLength { got: usize },
    /// A character outside the alphabet.
    NotInAlphabet { at: usize },
    /// Every character is valid but the checksum does not match: a typo.
    Checksum,
}

impl fmt::Display for RecoveryCodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecoveryCodeError::WrongLength { got } => {
                write!(f, "a recovery code is 28 letters and digits; that was {got}")
            }
            RecoveryCodeError::NotInAlphabet { at } => {
                write!(f, "character {} is not one a recovery code uses", at + 1)
            }
            RecoveryCodeError::Checksum => {
                f.write_str("that code has a mistake in it — check each group of four")
            }
        }
    }
}

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const CODE_CHARS: usize = 28;

impl RecoveryCode {
    /// Parse what a person typed.
    pub fn parse(typed: &str) -> Result<Self, RecoveryCodeError> {
        let mut values = Vec::with_capacity(CODE_CHARS);
        let mut position = 0usize;
        for c in typed.chars() {
            if c == '-' || c.is_whitespace() {
                continue;
            }
            let v = match c.to_ascii_uppercase() {
                'O' => 0,
                'I' | 'L' => 1,
                upper => match CROCKFORD.iter().position(|&a| a as char == upper) {
                    Some(v) => v as u8,
                    None => return Err(RecoveryCodeError::NotInAlphabet { at: position }),
                },
            };
            values.push(v);
            position += 1;
        }
        if values.len() != CODE_CHARS {
            return Err(RecoveryCodeError::WrongLength { got: values.len() });
        }
        // 28 × 5 = 140 bits: the secret's 128, then 12 of checksum.
        let mut bits: u128 = 0;
        let mut tail: u16 = 0;
        for (i, v) in values.iter().enumerate() {
            for b in (0..5).rev() {
                let bit = (v >> b) & 1;
                let index = i * 5 + (4 - b);
                if index < 128 {
                    bits = (bits << 1) | u128::from(bit);
                } else {
                    tail = (tail << 1) | u16::from(bit);
                }
            }
        }
        let code = RecoveryCode { secret: bits.to_be_bytes() };
        if code.checksum() != tail {
            return Err(RecoveryCodeError::Checksum);
        }
        Ok(code)
    }

    /// The code as it is shown: seven groups of four, dash-separated. Key material, like
    /// [`NestKey::expose_recovery_code`]: only the Keychain and the Settings row call it.
    pub fn expose(&self) -> String {
        let bits = u128::from_be_bytes(self.secret);
        let tail = self.checksum();
        let mut out = String::with_capacity(CODE_CHARS + 6);
        for i in 0..CODE_CHARS {
            let mut v = 0u8;
            for b in 0..5 {
                let index = i * 5 + b;
                let bit = if index < 128 {
                    ((bits >> (127 - index)) & 1) as u8
                } else {
                    ((tail >> (139 - index)) & 1) as u8
                };
                v = (v << 1) | bit;
            }
            if i > 0 && i % 4 == 0 {
                out.push('-');
            }
            out.push(CROCKFORD[v as usize] as char);
        }
        out
    }

    fn checksum(&self) -> u16 {
        let digest = Sha256::new().chain_update(RECOVERY_LABEL).chain_update(self.secret).finalize();
        (u16::from(digest[0]) << 4) | u16::from(digest[1] >> 4)
    }
}

impl fmt::Debug for RecoveryCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecoveryCode(<redacted>)")
    }
}

// ---------------------------------------------------------------------------
// Objects in the Nest
// ---------------------------------------------------------------------------

/// How many chunks an object of `len` inner bytes has: at least one, so an empty object still
/// carries a tag and a last-chunk flag.
fn chunk_count(len: u64) -> u64 {
    len.div_ceil(CHUNK_PLAINTEXT_BYTES as u64).max(1)
}

/// The length `inner` bytes are padded to: [`MIN_PADDED_BYTES`] at least, and above it Padmé —
/// rounded up so that only the top `⌊log2 E⌋ + 1` bits of the length remain, `E = ⌊log2 inner⌋`.
/// See the module comment for what that leaks and what it costs.
pub fn padded_len(inner: u64) -> u64 {
    if inner <= MIN_PADDED_BYTES {
        return MIN_PADDED_BYTES;
    }
    let e = 63 - u64::from(inner.leading_zeros());
    let s = 64 - u64::from(e.leading_zeros());
    let mask = (1u64 << (e - s)) - 1;
    (inner + mask) & !mask
}

/// The inner length — the length prefix, the plaintext and its padding — of an `len`-byte plaintext.
fn inner_len(len: u64) -> u64 {
    padded_len(LENGTH_PREFIX_BYTES as u64 + len)
}

/// The byte length of a whole object whose plaintext is `len` bytes.
pub fn sealed_len(len: u64) -> u64 {
    let inner = inner_len(len);
    HEADER_BYTES as u64 + inner + chunk_count(inner) * CHUNK_TAG_BYTES as u64
}

/// The longest object any reader reads: one holding [`MAX_OBJECT_BYTES`] of plaintext. Anything
/// listed longer is refused on its listed length, unread.
pub fn max_sealed_len() -> u64 {
    sealed_len(MAX_OBJECT_BYTES)
}

fn chunk_nonce(index: u64, last: bool) -> Nonce {
    let mut n = [0u8; NONCE_LEN];
    n[3..11].copy_from_slice(&index.to_be_bytes());
    n[11] = u8::from(last);
    Nonce::assume_unique_for_key(n)
}

fn object_key(secret: &NestKey, salt: &[u8], object: &str) -> Result<LessSafeKey, CryptoError> {
    let bytes = derive_with_salt(&secret.secret, salt, OBJECT_LABEL, object.as_bytes());
    UnboundKey::new(&CHACHA20_POLY1305, &bytes)
        .map(LessSafeKey::new)
        .map_err(|_| CryptoError::Internal)
}

/// Seal `plaintext` as the object at `object` (its key in the Nest).
///
/// Not deterministic: a fresh salt per call, so two seals of one plaintext share no byte past the
/// key id. Nothing may compare ciphertexts to decide whether two objects hold the same thing; open
/// both and compare plaintexts (`sync/publish.rs` does exactly that).
pub fn seal(key: &NestKey, object: &str, plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let mut salt = [0u8; SALT_BYTES];
    random(&mut salt)?;
    seal_with_salt(key, object, plaintext, salt)
}

/// [`seal`] with a chosen salt. PRIVATE, and the review's nit is why: re-using a salt for two
/// different plaintexts at one key re-uses the cipher's nonces, and nothing outside this file has a
/// reason to choose one.
fn seal_with_salt(
    key: &NestKey,
    object: &str,
    plaintext: &[u8],
    salt: [u8; SALT_BYTES],
) -> Result<Vec<u8>, CryptoError> {
    let len = plaintext.len() as u64;
    if len > MAX_OBJECT_BYTES {
        return Err(CryptoError::PlaintextTooLarge);
    }
    let inner = inner_len(len);
    let mut header = [0u8; HEADER_BYTES];
    header[0..8].copy_from_slice(MAGIC);
    header[8..16].copy_from_slice(&key.key_id().0);
    header[16..48].copy_from_slice(&salt);
    header[48..56].copy_from_slice(&inner.to_le_bytes());

    let cipher = object_key(key, &salt, object)?;
    let chunks = chunk_count(inner);
    let prefix = len.to_le_bytes();
    let real_end = LENGTH_PREFIX_BYTES + plaintext.len();
    let mut out = Vec::with_capacity(sealed_len(len) as usize);
    out.extend_from_slice(&header);
    for index in 0..chunks {
        let start = (index as usize) * CHUNK_PLAINTEXT_BYTES;
        let end = (start + CHUNK_PLAINTEXT_BYTES).min(inner as usize);
        let mut chunk = Vec::with_capacity(end - start + CHUNK_TAG_BYTES);
        if start < LENGTH_PREFIX_BYTES {
            chunk.extend_from_slice(&prefix[start..end.min(LENGTH_PREFIX_BYTES)]);
        }
        let (from, to) = (start.max(LENGTH_PREFIX_BYTES), end.min(real_end));
        if to > from {
            chunk.extend_from_slice(&plaintext[from - LENGTH_PREFIX_BYTES..to - LENGTH_PREFIX_BYTES]);
        }
        chunk.resize(end - start, 0);
        cipher
            .seal_in_place_append_tag(chunk_nonce(index, index + 1 == chunks), Aad::from(&header), &mut chunk)
            .map_err(|_| CryptoError::Internal)?;
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// The key id an object claims, without opening it: what a setup flow reads to say "this folder
/// belongs to another sync key" before downloading anything. `None` when it is not one of ours, or
/// too short to say.
pub fn key_id_of(bytes: &[u8]) -> Option<KeyId> {
    if bytes.len() < 16 || &bytes[0..8] != MAGIC {
        return None;
    }
    let mut id = [0u8; KEY_ID_BYTES];
    id.copy_from_slice(&bytes[8..16]);
    Some(KeyId(id))
}

/// The byte length the header at the front of `bytes` says its whole object has: `None` when the
/// header is not all there, is not ours, or declares less than a length prefix or more than any
/// object holds. A CLAIM — only the first chunk's tag authenticates it — for a reader that cannot
/// open the object and must tell a plausible one of another key from a few bytes of junk with the
/// magic (`service::owners_of`).
pub fn declared_sealed_len(bytes: &[u8]) -> Option<u64> {
    if bytes.len() < HEADER_BYTES || &bytes[0..8] != MAGIC {
        return None;
    }
    let inner = u64::from_le_bytes(bytes[48..56].try_into().ok()?);
    if inner < LENGTH_PREFIX_BYTES as u64 || inner > inner_len(MAX_OBJECT_BYTES) {
        return None;
    }
    Some(HEADER_BYTES as u64 + inner + chunk_count(inner) * CHUNK_TAG_BYTES as u64)
}

/// The salt an object's header carries, without opening it: what tells an object replaced under its
/// key from the one a reader read there before. `None` when the header is not all there or not ours.
pub fn salt_of(bytes: &[u8]) -> Option<[u8; SALT_BYTES]> {
    if bytes.len() < HEADER_BYTES || &bytes[0..8] != MAGIC {
        return None;
    }
    let mut salt = [0u8; SALT_BYTES];
    salt.copy_from_slice(&bytes[16..48]);
    Some(salt)
}

/// Open as much of the object at `object` as authenticates, and say why it stopped.
///
/// The function a poll loop needs. Never panics and never allocates more than the bytes it was given
/// plus one chunk. Errors are for objects that are not ours or not our key's — a stopped object is
/// an [`Opened`], however little it yielded.
pub fn open_prefix(key: &NestKey, object: &str, bytes: &[u8]) -> Result<Opened, CryptoError> {
    let magic_present = bytes.len().min(MAGIC.len());
    if bytes[..magic_present] != MAGIC[..magic_present] {
        return Err(CryptoError::NotOurs);
    }
    if bytes.len() < HEADER_BYTES {
        // The header has not arrived. If its key id has, it can already be checked.
        if bytes.len() >= 16 && bytes[8..16] != key.key_id().0 {
            return Err(CryptoError::WrongKey);
        }
        return Ok(Opened {
            plaintext: Vec::new(),
            stop: Stop::Truncated { missing: (HEADER_BYTES - bytes.len()) as u64 },
            salt: [0u8; SALT_BYTES],
        });
    }
    if bytes[8..16] != key.key_id().0 {
        return Err(CryptoError::WrongKey);
    }
    let header = &bytes[..HEADER_BYTES];
    let mut salt = [0u8; SALT_BYTES];
    salt.copy_from_slice(&header[16..48]);
    let mut len_bytes = [0u8; 8];
    len_bytes.copy_from_slice(&header[48..56]);
    let inner = u64::from_le_bytes(len_bytes);
    if inner > inner_len(MAX_OBJECT_BYTES) {
        return Err(CryptoError::TooLarge);
    }
    if inner < LENGTH_PREFIX_BYTES as u64 {
        // Shorter than its own length prefix: nothing this file writes, and the length is
        // authenticated by every chunk, so no download explains it.
        return Ok(Opened { plaintext: Vec::new(), stop: Stop::Unauthenticated { chunk: 0 }, salt });
    }

    let whole = HEADER_BYTES as u64 + inner + chunk_count(inner) * CHUNK_TAG_BYTES as u64;
    let have = bytes.len() as u64;
    let cipher = object_key(key, &salt, object)?;
    let chunks = chunk_count(inner);
    let mut plaintext = Vec::new();
    // The plaintext's end within the inner bytes, once the first chunk has said it.
    let mut real_end: Option<u64> = None;
    let mut offset = HEADER_BYTES;
    for index in 0..chunks {
        let start = index * CHUNK_PLAINTEXT_BYTES as u64;
        let plain_len = (inner - start).min(CHUNK_PLAINTEXT_BYTES as u64) as usize;
        let wire_len = plain_len + CHUNK_TAG_BYTES;
        if bytes.len() - offset < wire_len {
            return Ok(Opened {
                plaintext,
                stop: Stop::Truncated { missing: whole.saturating_sub(have) },
                salt,
            });
        }
        let mut chunk = bytes[offset..offset + wire_len].to_vec();
        let last = index + 1 == chunks;
        let opened = match cipher.open_in_place(chunk_nonce(index, last), Aad::from(header), &mut chunk) {
            Ok(opened) => opened,
            Err(_) => return Ok(Opened { plaintext, stop: Stop::Unauthenticated { chunk: index }, salt }),
        };
        let end = match real_end {
            Some(end) => end,
            None => {
                // Chunk 0 is at least the minimum padded size, so it holds the whole prefix.
                let mut prefix = [0u8; LENGTH_PREFIX_BYTES];
                prefix.copy_from_slice(&opened[..LENGTH_PREFIX_BYTES]);
                let len = u64::from_le_bytes(prefix);
                if len > inner - LENGTH_PREFIX_BYTES as u64 {
                    // A plaintext longer than its own object: only a holder of the secret writes
                    // an authentic chunk, and none writes this.
                    return Ok(Opened { plaintext, stop: Stop::Unauthenticated { chunk: 0 }, salt });
                }
                let end = LENGTH_PREFIX_BYTES as u64 + len;
                real_end = Some(end);
                end
            }
        };
        let (from, to) = (start.max(LENGTH_PREFIX_BYTES as u64), end.min(start + plain_len as u64));
        if to > from {
            plaintext.extend_from_slice(&opened[(from - start) as usize..(to - start) as usize]);
        }
        offset += wire_len;
    }
    if have > whole {
        return Ok(Opened { plaintext, stop: Stop::TrailingBytes { extra: have - whole }, salt });
    }
    Ok(Opened { plaintext, stop: Stop::Complete, salt })
}

/// Open the whole object or fail: for anything that must be all or nothing — a registry file, a
/// blob, the Nest's own marker.
pub fn open(key: &NestKey, object: &str, bytes: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let opened = open_prefix(key, object, bytes)?;
    match opened.stop {
        Stop::Complete => Ok(opened.plaintext),
        Stop::Truncated { .. } => Err(CryptoError::Incomplete),
        Stop::Unauthenticated { .. } | Stop::TrailingBytes { .. } => Err(CryptoError::Unauthenticated),
    }
}

// ---------------------------------------------------------------------------
// Rows at rest
// ---------------------------------------------------------------------------

/// The key that seals this Mac's sync rows in `dibs.db`: the lattice and the outbox.
///
/// The ruling of 2026-10-28: the lattice is encrypted at rest. It holds what the Nest holds — every
/// clip's peer preview, every note's text — and `dibs.db` is a plaintext file a backup, a support
/// request or a stolen disk carries. Derived from the Nest secret, so a Mac that has left a Nest
/// cannot read the lattice it kept for it.
#[derive(Clone)]
pub struct AtRestKey {
    key: [u8; 32],
}

impl AtRestKey {
    /// A row's name, so the database lists HMACs and never a content hash or a note id.
    pub fn row_name(&self, kind: &str, id: &str) -> Vec<u8> {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.key);
        let mut ctx = hmac::Context::with_key(&key);
        ctx.update(kind.as_bytes());
        ctx.update(&[0]);
        ctx.update(id.as_bytes());
        ctx.sign().as_ref().to_vec()
    }

    /// Seal one row: a random nonce, the ciphertext and its tag. `aad` binds the row to its name, so
    /// rows swapped between names do not open.
    pub fn seal_row(&self, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let mut nonce = [0u8; NONCE_LEN];
        random(&mut nonce)?;
        let cipher = self.row_cipher()?;
        let mut body = plaintext.to_vec();
        cipher
            .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(aad), &mut body)
            .map_err(|_| CryptoError::Internal)?;
        let mut out = Vec::with_capacity(NONCE_LEN + body.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Open one row, or say it was altered.
    pub fn open_row(&self, aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if sealed.len() < NONCE_LEN + CHUNK_TAG_BYTES {
            return Err(CryptoError::Unauthenticated);
        }
        let mut nonce = [0u8; NONCE_LEN];
        nonce.copy_from_slice(&sealed[..NONCE_LEN]);
        let cipher = self.row_cipher()?;
        let mut body = sealed[NONCE_LEN..].to_vec();
        let plain = cipher
            .open_in_place(Nonce::assume_unique_for_key(nonce), Aad::from(aad), &mut body)
            .map_err(|_| CryptoError::Unauthenticated)?;
        Ok(plain.to_vec())
    }

    fn row_cipher(&self) -> Result<LessSafeKey, CryptoError> {
        let bytes = derive_with_salt(&self.key, &[], ROW_LABEL, &[]);
        UnboundKey::new(&CHACHA20_POLY1305, &bytes)
            .map(LessSafeKey::new)
            .map_err(|_| CryptoError::Internal)
    }
}

impl fmt::Debug for AtRestKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AtRestKey(<redacted>)")
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> NestKey {
        NestKey::generate().expect("random")
    }

    const OBJECT: &str = "devices/3f2b1c0d-4e5f-8a7b-9c8d-0e1f2a3b4c5d/log-000001.dibs";

    // --- key material -------------------------------------------------------------------------

    #[test]
    fn a_nest_key_and_its_code_refuse_to_print_themselves() {
        let k = key();
        let code = k.expose_recovery_code().expose();
        assert_eq!(code.len(), 34, "28 characters and six dashes: {code}");
        for shown in [format!("{k:?}"), format!("{k}"), format!("{:?}", k.expose_recovery_code())] {
            assert!(!shown.contains(&code), "{shown}");
            assert!(!shown.contains(&code[..9]), "a fragment leaked: {shown}");
            assert!(shown.contains("redacted"), "{shown}");
        }
        // A struct holding one inherits the redaction through its derived Debug.
        #[derive(Debug)]
        #[allow(dead_code)]
        struct Holder {
            key: NestKey,
        }
        assert!(!format!("{:?}", Holder { key: k }).contains(&code[..9]));
    }

    #[test]
    fn a_recovery_code_round_trips_and_survives_the_usual_retyping() {
        for _ in 0..64 {
            let k = key();
            let code = k.expose_recovery_code().expose();
            let back = RecoveryCode::parse(&code).expect("its own code parses");
            assert_eq!(NestKey::from_recovery_code(&back).key_id(), k.key_id());
            // Lowercase, no dashes, spaces instead, and the letters a person confuses.
            let retyped: String = code
                .chars()
                .filter(|c| *c != '-')
                .map(|c| match c {
                    '0' => 'o',
                    '1' => 'l',
                    other => other.to_ascii_lowercase(),
                })
                .collect();
            let spaced = format!(" {} {} ", &retyped[..14], &retyped[14..]);
            let back = RecoveryCode::parse(&spaced).expect("a retyped code parses");
            assert_eq!(NestKey::from_recovery_code(&back).key_id(), k.key_id());
        }
    }

    #[test]
    fn a_typo_in_a_recovery_code_is_caught_by_the_checksum_not_by_a_failed_download() {
        let code = key().expose_recovery_code().expose();
        let chars: Vec<char> = code.chars().filter(|c| *c != '-').collect();
        let mut caught = 0usize;
        let mut tried = 0usize;
        for at in 0..chars.len() {
            for replacement in CROCKFORD.iter().map(|b| *b as char) {
                if replacement == chars[at] {
                    continue;
                }
                let mut typo = chars.clone();
                typo[at] = replacement;
                let typo: String = typo.into_iter().collect();
                tried += 1;
                if RecoveryCode::parse(&typo).err() == Some(RecoveryCodeError::Checksum) {
                    caught += 1;
                }
            }
        }
        // 12 checksum bits: a random substitution slips through about once in 4,096. Asserting a
        // floor rather than "all", because some substitutions are bound to collide.
        assert_eq!(tried, 28 * 31);
        assert!(caught * 100 >= tried * 99, "caught {caught} of {tried}");
        assert_eq!(RecoveryCode::parse("ABCD").err(), Some(RecoveryCodeError::WrongLength { got: 4 }));
        assert!(matches!(
            RecoveryCode::parse("UUUU-UUUU-UUUU-UUUU-UUUU-UUUU-UUUU"),
            Err(RecoveryCodeError::NotInAlphabet { at: 0 })
        ));
    }

    #[test]
    fn every_derived_value_differs_and_none_is_the_secret() {
        let k = key();
        let id = k.key_id();
        let name = k.blob_name("sha-x");
        assert_eq!(name.len(), 64);
        assert!(name.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        assert_ne!(k.blob_name("sha-x"), k.blob_name("sha-y"));
        assert_eq!(k.blob_name("sha-x"), name, "a blob's name is a function of its content");
        assert_ne!(key().blob_name("sha-x"), name, "and of the secret");
        assert_ne!(key().key_id(), id);
        let secret_hex = hex::encode(k.secret);
        assert!(!name.contains(&secret_hex[..16]));
        assert!(!id.to_hex().contains(&secret_hex[..16]));
    }

    // --- objects --------------------------------------------------------------------------------

    #[test]
    fn an_object_round_trips_at_every_size_that_could_go_wrong() {
        let k = key();
        let c = CHUNK_PLAINTEXT_BYTES;
        for len in [0usize, 1, 17, 5290, c - 1, c, c + 1, 2 * c - 1, 2 * c, 2 * c + 999] {
            let plain: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let sealed = seal(&k, OBJECT, &plain).expect("sealed");
            assert_eq!(sealed.len() as u64, sealed_len(len as u64), "len {len}");
            assert_eq!(open(&k, OBJECT, &sealed).expect("opened"), plain, "len {len}");
            let opened = open_prefix(&k, OBJECT, &sealed).expect("opened");
            assert_eq!(opened.stop, Stop::Complete, "len {len}");
        }
    }

    #[test]
    fn a_party_without_the_secret_cannot_make_an_object_that_opens() {
        // THE RULING'S TEST. Under `age` to a public recipient, anyone holding the public key could
        // seal a file every device would accept. Here the forger has everything public — the key
        // id, the format, a real object to copy the header from — and a secret of their own.
        let owner = key();
        let forger = key();
        let real = seal(&owner, OBJECT, b"MGNEST a real segment").expect("sealed");

        // 1. Sealed with their own secret: refused before decryption, as a different key.
        let theirs = seal(&forger, OBJECT, b"MGNEST a forged segment").expect("sealed");
        assert_eq!(open_prefix(&owner, OBJECT, &theirs), Err(CryptoError::WrongKey));

        // 2. Their ciphertext under the owner's key id: the header is ours, the tag is not.
        let mut relabelled = theirs.clone();
        relabelled[8..16].copy_from_slice(&owner.key_id().0);
        let opened = open_prefix(&owner, OBJECT, &relabelled).expect("ours by the header");
        assert_eq!(opened.stop, Stop::Unauthenticated { chunk: 0 });
        assert!(opened.plaintext.is_empty(), "no forged byte may be handed up");

        // 3. The owner's real header with their body spliced in.
        let mut spliced = real[..HEADER_BYTES].to_vec();
        spliced.extend_from_slice(&theirs[HEADER_BYTES..]);
        let opened = open_prefix(&owner, OBJECT, &spliced).expect("ours by the header");
        assert!(opened.stop.is_damage(), "{:?}", opened.stop);
        assert!(opened.plaintext.is_empty());

        // Positive control: the owner's own object opens, so the refusals are not refusing all.
        assert_eq!(open(&owner, OBJECT, &real).expect("opens"), b"MGNEST a real segment");
    }

    #[test]
    fn an_object_moved_to_another_key_does_not_open_there() {
        // The placement check, done by the cipher: the object key is bound into the encryption key.
        let k = key();
        let sealed = seal(&k, OBJECT, b"segment one").expect("sealed");
        let elsewhere = "devices/aa11bb22-cc33-dd44-ee55-ff6677889900/log-000001.dibs";
        let opened = open_prefix(&k, elsewhere, &sealed).expect("our key id");
        assert_eq!(opened.stop, Stop::Unauthenticated { chunk: 0 });
        let renumbered = OBJECT.replace("000001", "000002");
        assert!(open(&k, &renumbered, &sealed).is_err());
        assert!(open(&k, OBJECT, &sealed).is_ok());
    }

    #[test]
    fn every_flipped_byte_is_damage_and_never_yields_a_byte_that_was_not_written() {
        let k = key();
        let plain: Vec<u8> = (0..(CHUNK_PLAINTEXT_BYTES + 3000)).map(|i| (i % 249) as u8).collect();
        let sealed = seal(&k, OBJECT, &plain).expect("sealed");
        // Every byte of the header, and a spread through both chunks.
        let positions: Vec<usize> =
            (0..HEADER_BYTES).chain((HEADER_BYTES..sealed.len()).step_by(997)).collect();
        for at in positions {
            let mut bad = sealed.clone();
            bad[at] ^= 0x41;
            match open_prefix(&k, OBJECT, &bad) {
                Err(CryptoError::NotOurs) => assert!(at < 8, "byte {at}"),
                Err(CryptoError::WrongKey) => assert!((8..16).contains(&at), "byte {at}"),
                Err(CryptoError::TooLarge) => assert!((48..56).contains(&at), "byte {at}"),
                Err(other) => panic!("byte {at}: {other:?}"),
                Ok(opened) => {
                    assert_ne!(opened.stop, Stop::Complete, "byte {at} went unnoticed");
                    assert_eq!(opened.plaintext, plain[..opened.plaintext.len()], "byte {at}");
                    // A flip in the length field can make the object look short or long; any other
                    // flip is a chunk that fails its tag with all its bytes present.
                    if !(48..56).contains(&at) {
                        assert!(opened.stop.is_damage(), "byte {at}: {:?}", opened.stop);
                    }
                }
            }
        }
    }

    #[test]
    fn a_download_in_flight_is_arrival_and_never_damage() {
        // The distinction `age` could not make. Every prefix of a whole object is Truncated, hands
        // up only whole authentic chunks, and is never damage.
        let k = key();
        let plain: Vec<u8> = (0..(2 * CHUNK_PLAINTEXT_BYTES + 77)).map(|i| (i % 241) as u8).collect();
        let sealed = seal(&k, OBJECT, &plain).expect("sealed");
        let wire = CHUNK_PLAINTEXT_BYTES + CHUNK_TAG_BYTES;
        let mut cuts: Vec<usize> = (0..sealed.len()).step_by(1009).collect();
        for boundary in [HEADER_BYTES, HEADER_BYTES + wire, HEADER_BYTES + 2 * wire] {
            cuts.extend([boundary - 1, boundary, boundary + 1]);
        }
        for cut in cuts {
            let opened = open_prefix(&k, OBJECT, &sealed[..cut]).expect("ours");
            assert!(opened.stop.more_may_arrive(), "cut {cut}: {:?}", opened.stop);
            assert!(!opened.stop.is_damage(), "cut {cut}");
            // Whole chunks only, less the length prefix the first one carries.
            let whole_chunks = cut.saturating_sub(HEADER_BYTES) / wire;
            let expected = (whole_chunks * CHUNK_PLAINTEXT_BYTES).saturating_sub(LENGTH_PREFIX_BYTES).min(plain.len());
            assert_eq!(opened.plaintext.len(), expected, "cut {cut}");
            assert_eq!(opened.plaintext, plain[..opened.plaintext.len()], "cut {cut}");
            // Before the header is whole the length is unknown, so what is missing is the header.
            let missing = if cut < HEADER_BYTES { HEADER_BYTES - cut } else { sealed.len() - cut };
            assert_eq!(opened.stop, Stop::Truncated { missing: missing as u64 }, "cut {cut}");
        }
        // Bytes past the end are damage, not more of the object.
        let mut long = sealed.clone();
        long.extend_from_slice(b"junk");
        assert_eq!(open_prefix(&k, OBJECT, &long).expect("ours").stop, Stop::TrailingBytes { extra: 4 });
    }

    #[test]
    fn a_declared_length_over_the_ceiling_is_refused_before_anything_is_allocated() {
        let k = key();
        let mut sealed = seal(&k, OBJECT, b"x").expect("sealed");
        sealed[48..56].copy_from_slice(&(inner_len(MAX_OBJECT_BYTES) + 1).to_le_bytes());
        assert_eq!(open_prefix(&k, OBJECT, &sealed), Err(CryptoError::TooLarge));
        assert!(seal(&k, OBJECT, &vec![0u8; (MAX_OBJECT_BYTES + 1) as usize]).is_err());
    }

    #[test]
    fn short_and_foreign_bytes_are_said_so_rather_than_panicking() {
        let k = key();
        let sealed = seal(&k, OBJECT, b"hello").expect("sealed");
        for n in 0..HEADER_BYTES {
            let opened = open_prefix(&k, OBJECT, &sealed[..n]).expect("a prefix of ours");
            assert!(opened.stop.more_may_arrive(), "{n} bytes");
        }
        assert_eq!(open_prefix(&k, OBJECT, b"\x00\x00\x00"), Err(CryptoError::NotOurs));
        assert_eq!(open_prefix(&k, OBJECT, b"bplist00 a stray file"), Err(CryptoError::NotOurs));
        // A short prefix of somebody else's object is a different key as soon as its id is in.
        let other = seal(&key(), OBJECT, b"hello").expect("sealed");
        assert_eq!(open_prefix(&k, OBJECT, &other[..20]), Err(CryptoError::WrongKey));
        assert_eq!(key_id_of(&sealed), Some(k.key_id()));
        assert_eq!(key_id_of(b"DIBNEST1"), None);
    }

    #[test]
    fn sealing_is_not_deterministic_so_nothing_may_compare_ciphertexts() {
        let k = key();
        let a = seal(&k, OBJECT, b"same").expect("sealed");
        let b = seal(&k, OBJECT, b"same").expect("sealed");
        assert_ne!(a, b);
        assert_eq!(a[..16], b[..16], "the magic and the key id are the same");
        assert_eq!(open(&k, OBJECT, &a), open(&k, OBJECT, &b));
        let opened_a = open_prefix(&k, OBJECT, &a).expect("opens");
        let opened_b = open_prefix(&k, OBJECT, &b).expect("opens");
        assert_ne!(opened_a.salt, opened_b.salt, "the salt is what tells two seals apart");
    }

    /// Review item #10: a short clip's length is not readable from the folder. Six bytes and sixteen
    /// — a PIN and a password — seal to the same length, and the header does not say either.
    #[test]
    fn a_sealed_objects_length_does_not_say_how_long_its_plaintext_is() {
        let k = key();
        let six = seal(&k, OBJECT, &[0u8; 6]).expect("sealed");
        let sixteen = seal(&k, OBJECT, &[0u8; 16]).expect("sealed");
        assert_eq!(six.len(), sixteen.len(), "a PIN and a password must look alike in the folder");
        for (sealed, len) in [(&six, 6u64), (&sixteen, 16u64)] {
            let declared = u64::from_le_bytes(sealed[48..56].try_into().expect("eight bytes"));
            assert_ne!(declared, len, "the header must not carry the plaintext's own length");
        }
        // Positive control: what was sealed still comes back exactly.
        assert_eq!(open(&k, OBJECT, &six).expect("opens"), vec![0u8; 6]);
        assert_eq!(open(&k, OBJECT, &sixteen).expect("opens"), vec![0u8; 16]);
    }

    // --- rows at rest -----------------------------------------------------------------------------

    #[test]
    fn a_row_opens_only_under_its_own_name_and_its_own_key() {
        let k = key();
        let rest = k.at_rest();
        let name = rest.row_name("hash", "sha-x");
        let sealed = rest.seal_row(&name, b"{\"lives\":[]}").expect("sealed");
        assert_eq!(rest.open_row(&name, &sealed).expect("opens"), b"{\"lives\":[]}");
        let other_name = rest.row_name("hash", "sha-y");
        assert_eq!(rest.open_row(&other_name, &sealed), Err(CryptoError::Unauthenticated));
        assert_eq!(key().at_rest().open_row(&name, &sealed), Err(CryptoError::Unauthenticated));
        let mut flipped = sealed.clone();
        let last = flipped.len() - 1;
        flipped[last] ^= 1;
        assert_eq!(rest.open_row(&name, &flipped), Err(CryptoError::Unauthenticated));
        assert_eq!(rest.open_row(&name, &[]), Err(CryptoError::Unauthenticated));
        assert!(!sealed.windows(5).any(|w| w == b"lives"), "the plaintext is not visible");
        assert_ne!(rest.row_name("hash", "sha-x"), rest.row_name("item", "sha-x"));
        assert_eq!(name.len(), 32);
    }

    // --- restored for the 0.4.0 gate: what the v0.2.1 tests guarded and nothing else did -------

    /// The key id is public — it is in every header, and Settings and the log may name it — so it
    /// prints in full, in both forms, and never as anything that leads back to the secret.
    /// (v0.2.1's `a_recipient_prints_in_full_because_it_is_public`, for the one public value the
    /// shared-secret design has.)
    /// A FIXED key for the two searches below, which look for the code's groups in fixed English
    /// sentences: with a random key, a group that happens to spell a word in them fails one run in
    /// a few thousand. The property does not depend on which key it is.
    fn fixed_key() -> NestKey {
        NestKey { secret: [0x5a, 0x17, 0xc3, 0x90, 0x2e, 0x4b, 0xd8, 0x61, 0x0f, 0xa6, 0x33, 0x7c, 0xe9, 0x84, 0x12, 0xbd] }
    }

    #[test]
    fn a_key_id_prints_in_full_because_it_is_public() {
        let k = fixed_key();
        let id = k.key_id();
        let hex = id.to_hex();
        assert_eq!(hex.len(), KEY_ID_BYTES * 2);
        assert!(hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "{hex}");
        assert_eq!(format!("{id}"), hex);
        assert!(format!("{id:?}").contains(&hex), "{id:?}");
        let code = k.expose_recovery_code().expose();
        for shown in [format!("{id}"), format!("{id:?}")] {
            assert!(!shown.contains(&hex::encode(k.secret)), "{shown}");
            for group in code.split('-') {
                assert!(!shown.to_uppercase().contains(group), "a group of the recovery code in {shown}");
            }
        }
    }

    /// Every sentence a sync error can put in a log, a banner or a status line, enumerated and
    /// searched for the secret, its hex and every group of its recovery code. (v0.2.1's
    /// `no_error_message_carries_key_material`, over the shared-secret design's two error types.)
    #[test]
    fn no_error_message_carries_key_material() {
        let k = fixed_key();
        let code = k.expose_recovery_code().expose();
        let secret_hex = hex::encode(k.secret);
        // One character changed to another in the alphabet: the checksum's error. The first change
        // the checksum catches, so the test does not depend on the 1-in-4,096 typo it misses.
        let typo = CROCKFORD
            .iter()
            .map(|c| format!("{}{}", *c as char, &code[1..]))
            .find(|t| RecoveryCode::parse(t).err() == Some(RecoveryCodeError::Checksum))
            .expect("some single-character typo is caught by the checksum");
        let mut messages: Vec<String> = [
            CryptoError::NotOurs,
            CryptoError::WrongKey,
            CryptoError::TooLarge,
            CryptoError::PlaintextTooLarge,
            CryptoError::Incomplete,
            CryptoError::Unauthenticated,
            CryptoError::Random,
            CryptoError::Internal,
        ]
        .iter()
        .map(|e| e.to_string())
        .collect();
        messages.extend(
            [
                RecoveryCode::parse(&code[..10]).err(),
                RecoveryCode::parse(&format!("{}!", &code[..33])).err(),
                RecoveryCode::parse(&typo).err(),
            ]
            .into_iter()
            .map(|e| e.expect("each of the three is refused").to_string()),
        );
        assert_eq!(messages.len(), 11);
        for message in &messages {
            assert!(!message.is_empty());
            assert!(!message.contains(&secret_hex), "{message}");
            for group in code.split('-') {
                assert!(!message.to_uppercase().contains(group), "a group of the code in {message:?}");
            }
        }
    }

    /// The envelope's numbers are a FORMAT now — two builds on two Macs must read each other's
    /// objects — so they are pinned to their values, and the length arithmetic to them. (v0.2.1's
    /// `the_chunk_constants_are_ages_own_numbers`, for the format that replaced age's.) The magic is
    /// pinned to the name 0.5.1 gave it: renamed once for Dibs, at the same width and version, before
    /// any object had been sealed under the earlier one (sync had never been set up on the only
    /// install, checked 2026-12-08), and frozen again from here: a later rename would make every
    /// object already in a Nest read as "not a Dibs sync file" to the build that renamed it.
    #[test]
    fn the_envelope_constants_are_frozen_because_two_builds_read_each_other() {
        assert_eq!(CHUNK_PLAINTEXT_BYTES, 65_536);
        assert_eq!(CHUNK_TAG_BYTES, 16);
        assert_eq!(HEADER_BYTES, 56);
        assert_eq!(MAGIC, b"DIBNEST2");
        assert_eq!(KEY_ID_BYTES, 8);
        assert_eq!(SECRET_BYTES, 16);
        assert_eq!(LENGTH_PREFIX_BYTES, 8);
        assert_eq!(MIN_PADDED_BYTES, 1024);
        // Everything up to 1 KiB less its prefix is one size.
        assert_eq!(sealed_len(0), 56 + 1024 + 16);
        assert_eq!(sealed_len(1016), 56 + 1024 + 16);
        // Padmé above it: 1 KiB + 1 rounds to a 64-byte step (E = 10, S = 4).
        assert_eq!(sealed_len(1017), 56 + 1088 + 16);
        // 128 KiB + 8 has E = 17, S = 5: a 4 KiB step, and three chunks.
        assert_eq!(sealed_len(131_072), 56 + 135_168 + 48);
        assert_eq!(sealed_len(131_073), 56 + 135_168 + 48);
        let k = key();
        assert_eq!(seal(&k, OBJECT, &[7u8; 131_072]).expect("sealed").len() as u64, sealed_len(131_072));
    }

    /// What padding costs, and that it is a bucket: idempotent, monotone, never smaller than what it
    /// pads, never more than 1/16 above it past the minimum — and so never more than 1/32 past 64 KiB.
    #[test]
    fn padding_is_a_bucket_and_costs_at_most_a_sixteenth() {
        let mut previous = 0u64;
        let mut samples: Vec<u64> = (0..5000u64).collect();
        samples.extend((0..40).flat_map(|shift| [1u64 << shift, (1u64 << shift) + 1, (1u64 << shift).saturating_sub(1)]));
        samples.extend([1_000_003, 10 * 1024 * 1024, MAX_OBJECT_BYTES + 8]);
        samples.sort_unstable();
        for n in samples {
            let p = padded_len(n);
            assert!(p >= n && p >= MIN_PADDED_BYTES, "{n} -> {p}");
            assert_eq!(padded_len(p), p, "{n} -> {p} is not a bucket");
            assert!(p >= previous, "not monotone at {n}");
            previous = p;
            if n > MIN_PADDED_BYTES {
                assert!((p - n) * 16 <= n, "{n} -> {p} costs more than a sixteenth");
            }
            if n > 64 * 1024 {
                assert!((p - n) * 32 <= n, "{n} -> {p} costs more than a thirty-second");
            }
        }
    }
}
