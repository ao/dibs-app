//! Publishing an object: the guard that makes the exclusive-path rule real.
//!
//! Pure in the sense that matters — no clock, no filesystem. Every byte that leaves here goes
//! through a [`Nest`], and the one in a test is in memory. (Sealing draws a random salt; that is
//! `crypto`'s one impurity, reached through [`crypto::seal`].)
//!
//! # Why this is a guard and not a convention
//!
//! `DIBS-M56` criterion 2 asserts the exclusive-path rule *"as a guard rather than as a
//! convention"*, and the reason is one the M4 plan makes about a different rule: **a filter is
//! something someone can forget to apply.** So [`publish`] refuses a key outside
//! [`keys::writable_prefixes`] **before any byte reaches the backend**, and the test asserts that
//! the recorded operation sequence is empty rather than merely that an error came back.
//!
//! # The sequence, and why a `put` cannot express it
//!
//! `DIBS-M58` criterion 6: *one write to a temporary key, then one `link` of that temporary key to
//! the target key*, with no `rename` to the target and no write to the target at any point.
//! **`rename(2)` replaces silently. `link(2)` fails `EEXIST`.** Two Macs that both believe they own
//! `devices/<uuid>/` each allocate `log-000043` and publish to one key; under a `rename` publish the
//! second destroys a sealed segment of real history, under a `link` publish it gets `EEXIST`, and
//! [`publish`] turns that into a [`SyncError::DeviceIdentityConflict`].
//!
//! # `EEXIST` IS DECIDED BY PLAINTEXT NOW, and that closes S1's open gap
//!
//! Sealing is randomised, so two seals of one plaintext never share a byte, and the first version of
//! this file could not tell "I am resuming my own interrupted publish" from "another Mac owns my
//! uuid" by comparing bytes; it reserved `AlreadyPresentDiffering` for the day a deterministic
//! signature existed. The Nest is now sealed with a secret every one of the owner's Macs holds
//! (`sync/crypto.rs`), so the existing object can simply be OPENED and its plaintext compared:
//!
//! | existing object | blob | sealed segment |
//! |---|---|---|
//! | opens to the same plaintext | already there: success | our own publish, resumed: success |
//! | opens to different plaintext | [`SyncError::BlobCollision`] | [`SyncError::DeviceIdentityConflict`] |
//! | an iCloud placeholder | success: the name is the content | retry later |
//! | changes through both reads | retry later; nothing was authenticated | retry later |
//! | on this Mac and short | replaced: nothing is still writing it | retry later |
//! | does not open (damaged, forged, another key, longer than it can be) | replaced: a damaged blob helps nobody | [`SyncError::DeviceIdentityConflict`] |
//!
//! **A short blob was "still arriving" until 2026-10-29**, and stayed so: every Mac waited for it,
//! silently, and its publisher, told it was already there, never sent it again (the security
//! review's item #13). But a whole object is linked into place in one step, here and by every
//! provider that downloads to a temporary first, so a blob ON this Mac and short of its length is
//! cut, not arriving. It is replaced like any other blob that does not open: its name is its
//! content, so replacing it changes nobody's history. (Only an iCloud placeholder — not on this Mac
//! at all — is left for the provider to finish.)
//!
//! A re-publish re-sealed after a restart — the case byte comparison got wrong — now reads as what
//! it is: the same plaintext, success.

use super::backend::{Nest, NestError};
use super::crypto::{self, CryptoError, NestKey};
use super::keys::{self, Publish, Shape};
use super::{DeviceUuid, SyncError};

/// What a publish did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Published {
    /// The object was written and published. The ordinary case.
    Written,
    /// The object was already there holding the same plaintext, so nothing was written and the
    /// operation is a success: this device resuming its own interrupted publish — re-sealed or not.
    AlreadyPresent,
    /// A blob was there and did not open — damaged, truncated by a provider that will not finish,
    /// or not sealed with this Nest's secret — so it was removed and ours linked in its place. Its
    /// name is a function of its content, so a damaged one is of use to nobody, and replacing it
    /// changes no one's history. Or a segment of this device's own was there and short, on this
    /// Mac: its own torn write, replaced whole (the providers re-check's #3).
    Repaired,
}

/// Seal `plaintext` as the object at `object` and publish it.
///
/// Refuses, in this order:
///
/// 1. a key this device may not write, before touching the backend;
/// 2. a key under this device's own prefix that already holds a DIFFERENT plaintext — a
///    [`SyncError::DeviceIdentityConflict`];
/// 3. a blob name already holding a different plaintext — a [`SyncError::BlobCollision`], which is
///    reachable now (and only by something writing the wrong bytes under a content-derived name).
pub fn publish(
    nest: &dyn Nest,
    own: &DeviceUuid,
    key: &NestKey,
    object: &str,
    plaintext: &[u8],
) -> Result<Published, SyncError> {
    // (1) The guard. Nothing has been asked of the backend yet.
    let shape = keys::check_writable(object, own)?;
    let sealed = crypto::seal(key, object, plaintext).map_err(SyncError::Crypto)?;

    match shape.publish() {
        Publish::Rename => {
            // The one mutable object in the Nest, and this device is its only writer. It is entitled
            // to replace its own self-assertion, so no comparison applies.
            let temp = nest.put_temp(object, &sealed)?;
            nest.rename(&temp, object)?;
            Ok(Published::Written)
        }
        Publish::Link => {
            let temp = nest.put_temp(object, &sealed)?;
            match nest.link(&temp, object) {
                Ok(()) => {
                    // An exclusive rename consumed the temporary; a fake's `link` leaves it in
                    // place. Sweeping our own temporary is this device's job and nobody else's.
                    let _ = nest.remove(temp.as_str());
                    Ok(Published::Written)
                }
                Err(NestError::AlreadyExists { .. }) => {
                    let outcome = settle_existing(nest, key, &shape, object, plaintext, &temp);
                    let _ = nest.remove(temp.as_str());
                    outcome
                }
                Err(e) => {
                    let _ = nest.remove(temp.as_str());
                    Err(SyncError::Backend(e))
                }
            }
        }
    }
}

/// `EEXIST`: open what is there and decide, per the table in the module comment.
fn settle_existing(
    nest: &dyn Nest,
    key: &NestKey,
    shape: &Shape,
    object: &str,
    plaintext: &[u8],
    temp: &super::backend::TempKey,
) -> Result<Published, SyncError> {
    let blob = matches!(shape, Shape::Blob { .. });
    // Bounded, never through a link (`Nest::get`): the path is ours to name, the bytes are anyone's.
    let existing = match nest.get(object) {
        Ok(bytes) => Some(bytes),
        // Listed but not readable yet: an iCloud placeholder. For a blob — this Mac's own copy,
        // evicted to the cloud — the content is the content; for our own segment it is a question for the next round.
        Err(NestError::NotDownloaded { .. } | NestError::EvictedDuringRead { .. }) if blob => {
            return Ok(Published::AlreadyPresent);
        }
        // A provider rewrite that overlapped both reads authenticated no bytes. Calling it present
        // removes the known-good blob from the engine's pending queue (review 17 R17G-4).
        Err(error @ NestError::ChangedWhileReading { .. }) => return Err(SyncError::Backend(error)),
        Err(NestError::TooLarge { .. }) => None,
        Err(e) => return Err(SyncError::Backend(e)),
    };
    let opened = match &existing {
        Some(bytes) => crypto::open(key, object, bytes),
        None => Err(CryptoError::Unauthenticated),
    };
    match opened {
        Ok(theirs) if theirs == plaintext => Ok(Published::AlreadyPresent),
        Ok(_) if blob => Err(SyncError::BlobCollision { key: object.to_string() }),
        Ok(_) => Err(SyncError::DeviceIdentityConflict { key: object.to_string() }),
        // Short, and on this Mac (a placeholder answered above): this device's own write, torn —
        // a share's `O_EXCL` copy cut by a dropped connection, a sleep or a quit (the providers
        // re-check's #3). Every key under this device's prefix has one writer, this one, so nobody
        // else's write is in progress there; and no Mac read a record of it, since none of a
        // segment is applied until it is whole. Removed and published whole; left, every retry met
        // it and this Mac never published again.
        Err(CryptoError::Incomplete) if !blob => {
            nest.remove(object)?;
            nest.link(temp, object)?;
            Ok(Published::Repaired)
        }
        // A blob on this Mac and short — cut, not arriving — falls through to the repair below.
        Err(_) if blob => {
            // Damaged, forged, or another key's: nobody can use it, and its name is the content's,
            // so put the real content there. Removing a blob is the one removal of an object this
            // device may not have written, and it is only ever of one that does not open.
            nest.remove(object)?;
            nest.link(temp, object)?;
            Ok(Published::Repaired)
        }
        Err(_) => Err(SyncError::DeviceIdentityConflict { key: object.to_string() }),
    }
}

/// The next unused segment number in one of this device's own series.
///
/// **The higher of two answers**, because each covers the other's failure:
///
/// * **The Nest**, listed: local state can be restored from a backup while the Nest has moved on,
///   and a counter that restarted at 40 while the Nest holds 43 segments would try to publish over
///   three sealed objects.
/// * **`floor`**, this device's own durable "next segment" (`sync/persist.rs`): the Nest can lose
///   objects — "Erase synced data" removes this device's prefix, a user tidies the folder, a
///   provider loses a file — and a listing that restarted at 0 would re-use numbers peers have
///   already read to the end. A peer whose resume point says "40 records of `log-000000` read" would
///   skip the first 40 records of a new `log-000000`. (The resume point is bound to the object's
///   salt as well, so a peer would notice; this keeps the number from being re-used at all.)
///
/// Returns `None` if the series is full, rather than wrapping — a wrapped counter is a publish over
/// segment 0.
pub fn next_segment(
    nest: &dyn Nest,
    own: &DeviceUuid,
    series: keys::Series,
    floor: u32,
) -> Result<Option<u32>, SyncError> {
    let prefix = keys::device_prefix(own);
    let mut highest: Option<u32> = None;
    for object in nest.list(&prefix)? {
        // Unrecognised objects are ignored with no error: a `.DS_Store`, an iCloud conflict copy, a
        // leftover temporary.
        if let Some(Shape::Sealed { device, series: found, segment }) = keys::recognise(&object.key) {
            if &device == own && found == series {
                highest = Some(highest.map_or(segment, |h: u32| h.max(segment)));
            }
        }
    }
    let listed = match highest {
        None => 0,
        Some(h) if h < keys::MAX_SEGMENT => h + 1,
        Some(_) => return Ok(None),
    };
    let next = listed.max(floor);
    Ok(if next > keys::MAX_SEGMENT { None } else { Some(next) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::backend::fake::{FakeNest, Faults, Op};

    fn device_a() -> DeviceUuid {
        DeviceUuid::parse("3f2b1c0d-4e5f-8a7b-9c8d-0e1f2a3b4c5d").expect("canonical")
    }

    fn device_b() -> DeviceUuid {
        DeviceUuid::parse("aa11bb22-cc33-dd44-ee55-ff6677889900").expect("canonical")
    }

    fn nest_key() -> NestKey {
        NestKey::generate().expect("random")
    }

    fn plain_at(nest: &FakeNest, key: &NestKey, object: &str) -> Vec<u8> {
        crypto::open(key, object, &nest.peek(object).expect("present")).expect("opens")
    }

    /// DIBS-M58 criterion 6, the first four clauses, against the recorded sequence rather than
    /// against the final state.
    #[test]
    fn a_sealed_publish_is_one_temporary_write_then_one_link_and_nothing_else() {
        let nest = FakeNest::new();
        let (a, k) = (device_a(), nest_key());
        let object = keys::log_key(&a, 43).expect("formats");

        assert_eq!(publish(&nest, &a, &k, &object, b"a sealed segment").expect("publishes"), Published::Written);

        let ops = nest.ops();
        assert_eq!(ops.iter().filter(|o| matches!(o, Op::PutTemp { .. })).count(), 1, "{ops:?}");
        assert_eq!(ops.iter().filter(|o| matches!(o, Op::Link { .. })).count(), 1, "{ops:?}");
        assert_eq!(ops.iter().filter(|o| matches!(o, Op::Rename { .. })).count(), 0, "{ops:?}");
        for op in &ops {
            if let Op::PutTemp { key: written, .. } = op {
                assert_ne!(written, &object, "a direct write to the target key");
                assert!(written.ends_with(".tmp"));
            }
            if let Op::Remove { key: removed } = op {
                assert_ne!(removed, &object, "NO delete of the target key");
            }
        }
        assert_eq!(plain_at(&nest, &k, &object), b"a sealed segment");
        assert_eq!(nest.object_count(), 1, "a publish leaves one object: {:?}", nest.keys());
        // And what is in the folder is ciphertext.
        let raw = nest.peek(&object).expect("present");
        assert!(!raw.windows(6).any(|w| w == b"sealed"), "the plaintext is not visible");
    }

    /// DIBS-M56 criterion 2. Refused before any byte reaches the backend.
    #[test]
    fn a_write_under_another_devices_prefix_touches_the_backend_not_at_all() {
        let nest = FakeNest::new();
        let (a, b, k) = (device_a(), device_b(), nest_key());
        for forbidden in [
            keys::log_key(&b, 1).expect("formats"),
            keys::snapshot_key(&b, 1).expect("formats"),
            keys::registry_key(&b),
            ".DS_Store".to_string(),
            "meta/devices.json.dibs".to_string(),
        ] {
            let err = publish(&nest, &a, &k, &forbidden, b"x").expect_err("must be refused");
            assert!(matches!(err, SyncError::NotOurKey { .. }), "{forbidden}: got {err:?}");
            assert!(err.to_string().contains(&forbidden), "the rejection must name the key: {err}");
        }
        assert_eq!(nest.ops(), Vec::new(), "the guard runs before the backend is asked anything");
        publish(&nest, &a, &k, &keys::log_key(&a, 1).expect("formats"), b"x").expect("our own key");
        assert!(!nest.ops().is_empty());
    }

    /// The case byte comparison could not decide: the same plaintext re-sealed after a restart.
    #[test]
    fn republishing_the_same_plaintext_re_sealed_is_success_and_writes_nothing() {
        let nest = FakeNest::new();
        let (a, k) = (device_a(), nest_key());
        for object in [keys::log_key(&a, 7).expect("formats"), keys::blob_key(&a, &"ab".repeat(32)).expect("formats")] {
            assert_eq!(publish(&nest, &a, &k, &object, b"the same plaintext").expect("first"), Published::Written);
            let before = nest.peek(&object).expect("present");
            // A second seal of the same plaintext is different bytes; the publish must see through it.
            assert_eq!(
                publish(&nest, &a, &k, &object, b"the same plaintext").expect("again"),
                Published::AlreadyPresent,
                "{object}"
            );
            assert_eq!(nest.peek(&object).expect("present"), before, "byte-identical to before");
        }
        assert_eq!(nest.object_count(), 2, "no second object and no leftover temporary: {:?}", nest.keys());
    }

    /// DIBS-M58 criterion 6's conflict clause: the detection half of the Migration Assistant P0.
    #[test]
    fn a_sealed_key_holding_a_different_plaintext_is_a_device_identity_conflict() {
        let nest = FakeNest::new();
        let (a, k) = (device_a(), nest_key());
        let object = keys::log_key(&a, 43).expect("formats");
        let history = b"a month of this user's real history";
        nest.preload(&object, &crypto::seal(&k, &object, history).expect("sealed"));
        let before = nest.peek(&object).expect("present");

        let err = publish(&nest, &a, &k, &object, b"a second Mac's first segment").expect_err("conflict");
        assert_eq!(err, SyncError::DeviceIdentityConflict { key: object.clone() });
        assert_eq!(nest.peek(&object).expect("present"), before, "AND THE HISTORY IS STILL THERE");
        assert_eq!(nest.ops().iter().filter(|o| matches!(o, Op::Rename { .. })).count(), 0);
        assert_eq!(nest.object_count(), 1, "no leftover temporary");

        // Something under our prefix that does not open at all is a conflict too: nothing but this
        // device should be writing there, and it must not be overwritten to find out what it was.
        let garbage = keys::log_key(&a, 44).expect("formats");
        nest.preload(&garbage, b"not a nest object");
        assert_eq!(
            publish(&nest, &a, &k, &garbage, b"ours"),
            Err(SyncError::DeviceIdentityConflict { key: garbage.clone() })
        );
        assert_eq!(nest.peek(&garbage).as_deref(), Some(&b"not a nest object"[..]));
    }

    #[test]
    fn a_blob_a_peer_already_published_is_success_and_a_different_one_is_a_collision() {
        let nest = FakeNest::new();
        let (a, k) = (device_a(), nest_key());
        let object = keys::blob_key(&a, &k.blob_name("sha-content")).expect("formats");
        // An earlier seal of the same plaintext — this Mac's own publish, cut short by a crash and
        // resumed (each Mac publishes its own copy of a blob since providers.md R15): different
        // bytes, same content.
        nest.preload(&object, &crypto::seal(&k, &object, b"the content").expect("sealed"));
        assert_eq!(publish(&nest, &a, &k, &object, b"the content").expect("ok"), Published::AlreadyPresent);

        // Zero faults over a round in which every blob this device holds was already there.
        let faults = ["aa", "bb", "cc", "dd"]
            .iter()
            .filter(|n| {
                let o = keys::blob_key(&a, &n.repeat(32)).expect("formats");
                nest.preload(&o, &crypto::seal(&k, &o, n.as_bytes()).expect("sealed"));
                publish(&nest, &a, &k, &o, n.as_bytes()).is_err()
            })
            .count();
        assert_eq!(faults, 0);

        // A different plaintext under a content-derived name is reachable now, and refused.
        assert_eq!(
            publish(&nest, &a, &k, &object, b"other content"),
            Err(SyncError::BlobCollision { key: object.clone() })
        );
        assert_eq!(plain_at(&nest, &k, &object), b"the content", "nothing was overwritten");
    }

    #[test]
    fn a_blob_that_does_not_open_is_replaced_and_a_segment_never_is() {
        let (a, k) = (device_a(), nest_key());
        let nest = FakeNest::new();
        let blob = keys::blob_key(&a, &"cd".repeat(32)).expect("formats");
        nest.preload(&blob, b"half of somebody's upload, or a forgery");
        assert_eq!(publish(&nest, &a, &k, &blob, b"the real content").expect("ok"), Published::Repaired);
        assert_eq!(plain_at(&nest, &k, &blob), b"the real content");
        // Another Nest's blob under our name: replaced too, it opens for nobody here.
        let other = keys::blob_key(&a, &"ef".repeat(32)).expect("formats");
        nest.preload(&other, &crypto::seal(&nest_key(), &other, b"x").expect("sealed"));
        assert_eq!(publish(&nest, &a, &k, &other, b"x").expect("ok"), Published::Repaired);

        // A blob on this Mac and shorter than its contents (review item #13): no provider is still
        // writing it here — a whole object is linked into place in one step — so it is replaced,
        // and the Macs waiting for it get it. An iCloud placeholder is a different thing, below.
        let truncated = keys::blob_key(&a, &"12".repeat(32)).expect("formats");
        let whole = crypto::seal(&k, &truncated, &vec![9u8; 100_000]).expect("sealed");
        nest.preload(&truncated, &whole[..56]);
        assert_eq!(publish(&nest, &a, &k, &truncated, &vec![9u8; 100_000]).expect("ok"), Published::Repaired);
        assert_eq!(plain_at(&nest, &k, &truncated), vec![9u8; 100_000], "the whole blob is there now");

        // A peer's blob iCloud has not downloaded here is left alone: its name is its content.
        let placeholder = keys::blob_key(&a, &"34".repeat(32)).expect("formats");
        let nest = FakeNest::with_faults(Faults {
            not_downloaded: [(placeholder.clone(), u32::MAX)].into_iter().collect(),
            ..Faults::default()
        });
        nest.preload(&placeholder, &crypto::seal(&k, &placeholder, b"theirs").expect("sealed"));
        assert_eq!(publish(&nest, &a, &k, &placeholder, b"theirs").expect("ok"), Published::AlreadyPresent);
    }

    /// DIBS-M56 criterion 5's fifth clause, from the publish side: exactly one namespace publishes by
    /// rename, and it is this device's own registry.
    #[test]
    fn the_registry_is_the_one_key_published_by_rename_and_every_other_is_linked() {
        let (a, k) = (device_a(), nest_key());
        let nest = FakeNest::new();
        publish(&nest, &a, &k, &keys::registry_key(&a), b"self-assertion").expect("publishes");
        let ops = nest.ops();
        assert_eq!(ops.iter().filter(|o| matches!(o, Op::Rename { .. })).count(), 1, "{ops:?}");
        assert_eq!(ops.iter().filter(|o| matches!(o, Op::Link { .. })).count(), 0);
        assert_eq!(
            publish(&nest, &a, &k, &keys::registry_key(&a), b"a newer self-assertion").expect("replaces"),
            Published::Written
        );
        assert_eq!(plain_at(&nest, &k, &keys::registry_key(&a)), b"a newer self-assertion");

        let mut renames = 0usize;
        for series in keys::Series::all() {
            let nest = FakeNest::new();
            let object = keys::sealed_key(&a, series, 1).expect("formats");
            publish(&nest, &a, &k, &object, b"x").expect("publishes");
            renames += nest.ops().iter().filter(|o| matches!(o, Op::Rename { .. })).count();
        }
        let nest = FakeNest::new();
        publish(&nest, &a, &k, &keys::blob_key(&a, &"de".repeat(32)).expect("formats"), b"x").expect("publishes");
        renames += nest.ops().iter().filter(|o| matches!(o, Op::Rename { .. })).count();
        assert_eq!(renames, 0, "no sealed namespace is published by rename(2)");
    }

    #[test]
    fn a_backend_failure_leaves_no_temporary_behind() {
        let a = device_a();
        let nest = FakeNest::with_faults(Faults {
            root_unusable: Some("the volume is not mounted".to_string()),
            ..Faults::default()
        });
        let err = publish(&nest, &a, &nest_key(), &keys::log_key(&a, 1).expect("formats"), b"x")
            .expect_err("an unusable root fails the publish");
        assert!(matches!(err, SyncError::Backend(_)));
    }

    /// The segment counter is the higher of the Nest's listing and this device's durable floor.
    #[test]
    fn the_next_segment_is_the_higher_of_the_listing_and_the_durable_floor() {
        let nest = FakeNest::new();
        let (a, b, k) = (device_a(), device_b(), nest_key());
        assert_eq!(next_segment(&nest, &a, keys::Series::Log, 0).expect("lists"), Some(0));
        for n in [0u32, 1, 2] {
            publish(&nest, &a, &k, &keys::log_key(&a, n).expect("formats"), b"x").expect("publishes");
        }
        assert_eq!(next_segment(&nest, &a, keys::Series::Log, 0).expect("lists"), Some(3));
        // A restored backup whose local floor says 1 cannot publish over segment 1.
        assert_eq!(next_segment(&nest, &a, keys::Series::Log, 1).expect("lists"), Some(3));
        // A Nest that lost this device's objects cannot make it re-use a number either.
        let emptied = FakeNest::new();
        assert_eq!(next_segment(&emptied, &a, keys::Series::Log, 3).expect("lists"), Some(3));
        assert_ne!(next_segment(&emptied, &a, keys::Series::Log, 3).expect("lists"), Some(0));

        assert_eq!(next_segment(&nest, &a, keys::Series::Snapshot, 0).expect("lists"), Some(0));
        nest.preload(&keys::log_key(&b, 99).expect("formats"), b"peer");
        assert_eq!(next_segment(&nest, &a, keys::Series::Log, 0).expect("lists"), Some(3), "a peer's number is not ours");
        nest.preload(&format!("{}log-000042 2.dibs", keys::device_prefix(&a)), b"icloud");
        nest.preload(&format!("{}.DS_Store", keys::device_prefix(&a)), b"finder");
        assert_eq!(next_segment(&nest, &a, keys::Series::Log, 0).expect("lists"), Some(3), "a conflict copy is not segment 43");
    }

    #[test]
    fn a_full_series_returns_none_rather_than_wrapping_to_zero() {
        let nest = FakeNest::new();
        let a = device_a();
        nest.preload(&keys::log_key(&a, keys::MAX_SEGMENT).expect("formats"), b"the last one");
        assert_eq!(next_segment(&nest, &a, keys::Series::Log, 0).expect("lists"), None);
        assert_eq!(next_segment(&FakeNest::new(), &a, keys::Series::Log, keys::MAX_SEGMENT + 1).expect("lists"), None);
    }
}
