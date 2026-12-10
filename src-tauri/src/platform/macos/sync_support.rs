//! Sync's three macOS seams: the Keychain that holds the Nest's secret, the hardware id the device
//! id is derived from, and iCloud Drive's placeholders.
//!
//! Here and not in `src/sync/` because each names a macOS API (Security.framework, `ioreg`,
//! `NSURL`, `st_flags`), and `tests/architecture.rs` keeps those in this directory. The traits they implement are the sync module's own: `SyncSecrets`, `HostIdentity`
//! and `FolderProvider`.

use std::io;
use std::path::Path;

use core_foundation::base::{CFType, CFTypeRef, OSStatus, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::data::CFData;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::string::{CFString, CFStringRef};
use objc2_foundation::{NSError, NSString, NSURL};

use crate::sync::backend::local_folder::{FolderProvider, UploadState};
use crate::sync::crypto::{NestKey, RecoveryCode};
use crate::sync::{HostIdentity, KeyStorage, SyncError, SyncSecrets, KEYCHAIN_SERVICE};

#[link(name = "Security", kind = "framework")]
extern "C" {
    static kSecClass: CFStringRef;
    static kSecClassGenericPassword: CFStringRef;
    static kSecAttrService: CFStringRef;
    static kSecAttrAccount: CFStringRef;
    static kSecAttrLabel: CFStringRef;
    static kSecValueData: CFStringRef;
    static kSecAttrSynchronizable: CFStringRef;
    static kSecUseDataProtectionKeychain: CFStringRef;
    static kSecReturnData: CFStringRef;
    static kSecAttrAccessible: CFStringRef;
    static kSecAttrAccessibleAfterFirstUnlock: CFStringRef;
    fn SecItemAdd(attributes: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecItemDelete(query: CFDictionaryRef) -> OSStatus;
}

const ACCOUNT: &str = "nest-secret";
const ERR_SEC_ITEM_NOT_FOUND: OSStatus = -25300;
const ERR_SEC_DUPLICATE_ITEM: OSStatus = -25299;
/// `errSecMissingEntitlement`: what a build with no `keychain-access-groups` entitlement gets for
/// any data-protection-keychain item, synchronizable or not. Measured 2026-10-28 on macOS 26.7.1
/// with an ad-hoc-signed probe; the self-signed "Dibs Signing" identity has no Team ID either.
pub const ERR_SEC_MISSING_ENTITLEMENT: OSStatus = -34018;

fn key(k: CFStringRef) -> CFType {
    // SAFETY: the Security framework's constant keys are valid CFStrings for the process's life.
    unsafe { CFString::wrap_under_get_rule(k) }.as_CFType()
}

fn synchronizable_query(extra: Vec<(CFType, CFType)>) -> CFDictionary<CFType, CFType> {
    // SAFETY: as in `key`.
    let mut pairs = unsafe {
        vec![
            (key(kSecClass), CFString::wrap_under_get_rule(kSecClassGenericPassword).as_CFType()),
            (key(kSecAttrService), CFString::new(KEYCHAIN_SERVICE).as_CFType()),
            (key(kSecAttrAccount), CFString::new(ACCOUNT).as_CFType()),
            (key(kSecAttrSynchronizable), CFBoolean::true_value().as_CFType()),
            (key(kSecUseDataProtectionKeychain), CFBoolean::true_value().as_CFType()),
        ]
    };
    pairs.extend(extra);
    CFDictionary::from_CFType_pairs(&pairs)
}

/// The Nest's secret in the Keychain: a synchronizable iCloud Keychain item when the build's
/// signature allows one, the login keychain on this Mac when it does not.
///
/// The first branch needs `keychain-access-groups`, which only a paid Developer ID with a
/// provisioning profile can sign; until then every store lands in the second and says so
/// (`KeyStorage::ThisMac`), and Settings › Sync tells the user to type the recovery code on their
/// other Mac. The item holds the recovery code's text, so what a person might read out of Keychain
/// Access is the string they would type.
#[derive(Debug, Default)]
pub struct MacSyncSecrets;

impl MacSyncSecrets {
    fn login() -> Result<keyring::Entry, SyncError> {
        keyring::Entry::new(KEYCHAIN_SERVICE, ACCOUNT).map_err(|e| SyncError::SecretStore(e.to_string()))
    }

    fn store_synchronizable(code: &str) -> OSStatus {
        let data = CFData::from_buffer(code.as_bytes());
        // SAFETY: as in `key`.
        let extra = unsafe {
            vec![
                (key(kSecValueData), data.as_CFType()),
                (key(kSecAttrLabel), CFString::new("Dibs sync key").as_CFType()),
                (key(kSecAttrAccessible), CFString::wrap_under_get_rule(kSecAttrAccessibleAfterFirstUnlock).as_CFType()),
            ]
        };
        let query = synchronizable_query(extra);
        // SAFETY: a valid dictionary, and no result is asked for.
        let mut status = unsafe { SecItemAdd(query.as_concrete_TypeRef(), std::ptr::null_mut()) };
        if status == ERR_SEC_DUPLICATE_ITEM {
            let delete = synchronizable_query(Vec::new());
            // SAFETY: a valid dictionary.
            unsafe { SecItemDelete(delete.as_concrete_TypeRef()) };
            // SAFETY: as above.
            status = unsafe { SecItemAdd(query.as_concrete_TypeRef(), std::ptr::null_mut()) };
        }
        status
    }

    fn load_synchronizable() -> Option<String> {
        // SAFETY: as in `key`.
        let query = synchronizable_query(vec![(key(unsafe { kSecReturnData }), CFBoolean::true_value().as_CFType())]);
        let mut result: CFTypeRef = std::ptr::null();
        // SAFETY: a valid dictionary and an out-pointer the call fills with a retained CFData.
        let status = unsafe { SecItemCopyMatching(query.as_concrete_TypeRef(), &mut result) };
        if status != 0 || result.is_null() {
            return None;
        }
        // SAFETY: `kSecReturnData` with one match returns a CFData, retained for us.
        let data = unsafe { CFData::wrap_under_create_rule(result as _) };
        String::from_utf8(data.bytes().to_vec()).ok()
    }
}

impl SyncSecrets for MacSyncSecrets {
    fn load_key(&self) -> Result<Option<NestKey>, SyncError> {
        let code = match Self::load_synchronizable() {
            Some(code) => Some(code),
            None => match Self::login()?.get_password() {
                Ok(code) => Some(code),
                Err(keyring::Error::NoEntry) => None,
                Err(e) => return Err(SyncError::SecretStore(e.to_string())),
            },
        };
        let Some(code) = code else { return Ok(None) };
        let code = RecoveryCode::parse(&code)
            .map_err(|e| SyncError::SecretStore(format!("the stored sync key is not a recovery code: {e}")))?;
        Ok(Some(NestKey::from_recovery_code(&code)))
    }

    fn store_key(&self, key: &NestKey) -> Result<KeyStorage, SyncError> {
        let code = key.expose_recovery_code().expose();
        match Self::store_synchronizable(&code) {
            0 => {
                // Not also on this Mac: one item, so there is one place to forget it from.
                let _ = Self::login()?.delete_credential();
                Ok(KeyStorage::ICloudKeychain)
            }
            _ => {
                Self::login()?.set_password(&code).map_err(|e| SyncError::SecretStore(e.to_string()))?;
                Ok(KeyStorage::ThisMac)
            }
        }
    }

    fn delete_key(&self) -> Result<(), SyncError> {
        let query = synchronizable_query(Vec::new());
        // SAFETY: a valid dictionary.
        let status = unsafe { SecItemDelete(query.as_concrete_TypeRef()) };
        if status != 0 && status != ERR_SEC_ITEM_NOT_FOUND && status != ERR_SEC_MISSING_ENTITLEMENT {
            return Err(SyncError::SecretStore(format!("the Keychain refused to forget the sync key ({status})")));
        }
        match Self::login()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(SyncError::SecretStore(e.to_string())),
        }
    }
}

/// `IOPlatformUUID`, read with `ioreg`. Stable across reinstalls on one Mac and different on every
/// other — which is what the derived device id needs (`sync::devices::derive_device_id`). A failed
/// read is an error, never a random id (`sync::HostIdentity`'s doc says why).
#[derive(Debug, Default)]
pub struct MacHostIdentity;

impl HostIdentity for MacHostIdentity {
    /// This user account, by its GeneratedUID — the UUID Directory Services gives each account
    /// (the providers re-check's #10): two accounts on one Mac are two devices (the final hunt's
    /// item 6); renaming the account or moving its home folder keeps it the same device; an account
    /// deleted and made again — even with the same uid — is a new one. Where Directory Services
    /// cannot say, the uid alone. Never written anywhere in clear: it goes into the Nest's keyed
    /// device digest.
    fn account_id(&self) -> String {
        extern "C" {
            /// `<membership.h>`: an account's GeneratedUID from its uid; 0 on success.
            fn mbr_uid_to_uuid(uid: libc::uid_t, uu: *mut u8) -> libc::c_int;
        }
        // SAFETY: `getuid` cannot fail and touches nothing.
        let uid = unsafe { libc::getuid() };
        let mut uu = [0u8; 16];
        // SAFETY: a 16-byte buffer, which is what `uuid_t` is; the call writes only into it.
        if unsafe { mbr_uid_to_uuid(uid, uu.as_mut_ptr()) } != 0 {
            return format!("uid={uid}");
        }
        let hex = hex::encode_upper(uu);
        format!("guid={}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
    }

    fn hardware_id(&self) -> Result<String, SyncError> {
        let out = std::process::Command::new("/usr/sbin/ioreg")
            .args(["-rd1", "-c", "IOPlatformExpertDevice"])
            .output()
            .map_err(|e| SyncError::HardwareIdUnreadable(e.to_string()))?;
        let text = String::from_utf8_lossy(&out.stdout);
        parse_platform_uuid(&text).ok_or_else(|| SyncError::HardwareIdUnreadable("ioreg printed no IOPlatformUUID".into()))
    }
}

/// `"IOPlatformUUID" = "564D0A12-…"` out of `ioreg`'s output.
pub fn parse_platform_uuid(ioreg: &str) -> Option<String> {
    let line = ioreg.lines().find(|l| l.contains("\"IOPlatformUUID\""))?;
    let value = line.split('=').nth(1)?.trim().trim_matches('"');
    (!value.is_empty()).then(|| value.to_owned())
}

/// This Mac's name as the user set it in System Settings › General › Sharing, for the devices list.
pub fn computer_name() -> String {
    std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "This Mac".to_owned())
}

/// `SF_DATALESS`, from `<sys/stat.h>` — the same flag `vault::scan::is_dataless` reads.
const SF_DATALESS: u32 = 0x4000_0000;

/// A cloud folder — iCloud Drive, or any File Provider service in `~/Library/CloudStorage` — for a
/// Nest in it: placeholders seen before they are read (`SF_DATALESS`), downloads asked for the way
/// each provider allows (providers.md R18–R19).
///
/// Coordinated writes: `coordinate_write` runs the write directly. A publish never writes in place
/// — a whole temporary staged outside the Nest, then one exclusive rename into it
/// (`sync::backend::local_folder`) — so the sync daemon never sees a half-written object;
/// `NSFileCoordinator` would add the formal coordination Apple recommends, and needs the
/// `NSFileCoordinator` feature of `objc2-foundation` added to `Cargo.toml` (proposed, not done: the
/// manifest is shared).
#[derive(Debug, Default)]
pub struct ICloudFolder;

impl FolderProvider for ICloudFolder {
    fn is_placeholder(&self, path: &Path) -> bool {
        use std::os::macos::fs::MetadataExt;
        std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.st_flags() & SF_DATALESS != 0)
    }

    fn is_placeholder_checked(&self, _path: &Path, facts: crate::fs_anchor::Facts) -> bool {
        facts.flags & SF_DATALESS != 0
    }

    fn request_download(&self, path: &Path) -> io::Result<()> {
        let checked = crate::fs_anchor::CheckedFile::check(path)?;
        let file = checked.open()?;
        self.request_download_file(path, file)
    }

    /// Materialise the anchored file on a capped worker by reading its descriptor. Both iCloud
    /// Drive and third-party File Providers materialise on read; using the descriptor prevents a
    /// parent replacement from redirecting the request to a different cloud object.
    fn request_download_file(&self, path: &Path, file: std::fs::File) -> io::Result<()> {
        let _ = MATERIALISING.ask_file(path, file, |mut file| {
            use std::io::Read;
            set_thread_materialises();
            let mut byte = [0u8; 1];
            let _ = file.read(&mut byte);
        });
        Ok(())
    }

    /// What macOS says of the file's upload (the final round's L9): its uploading error first —
    /// iCloud Drive's "storage is full", a File Provider's refusal — then whether it is uploaded.
    /// `NSURLUbiquitousItemUploadingErrorKey` and `NSURLUbiquitousItemIsUploadedKey`, which iCloud
    /// Drive and the File Provider services answer for their files; a file they do not carry has
    /// neither, and is `Unknown`.
    fn upload_state(&self, path: &Path) -> UploadState {
        use objc2::rc::Retained;
        use objc2::runtime::AnyObject;
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let mut error: Option<Retained<AnyObject>> = None;
        // SAFETY: a resource key Foundation exports, and an out-value the call fills or leaves None.
        let read = unsafe { url.getResourceValue_forKey_error(&mut error, objc2_foundation::NSURLUbiquitousItemUploadingErrorKey) };
        if read.is_ok() {
            if let Some(refused) = error.and_then(|e| e.downcast::<NSError>().ok()) {
                return UploadState::Refused(refused.localizedDescription().to_string());
            }
        }
        let mut uploaded: Option<Retained<AnyObject>> = None;
        // SAFETY: as above.
        let read = unsafe { url.getResourceValue_forKey_error(&mut uploaded, objc2_foundation::NSURLUbiquitousItemIsUploadedKey) };
        match (read, uploaded) {
            (Ok(()), Some(value)) => {
                // SAFETY: the key's value is an NSNumber, which answers `boolValue`.
                let yes: bool = unsafe { objc2::msg_send![&*value, boolValue] };
                if yes {
                    UploadState::Uploaded
                } else {
                    UploadState::Pending
                }
            }
            _ => UploadState::Unknown,
        }
    }
}

/// How many placeholders are downloaded by a read at once (R19: the kernel allows 256 in flight;
/// eight keeps the provider's queue short and this process's threads few).
pub const MATERIALISERS: usize = 8;

/// The reads under way, by path: one per file, at most [`MATERIALISERS`].
pub struct Materialising {
    under_way: std::sync::Mutex<std::collections::BTreeSet<std::path::PathBuf>>,
}

/// Every cloud folder's reads, together.
static MATERIALISING: Materialising = Materialising::idle();

impl Materialising {
    /// One with nothing under way: the app's, and a test's own.
    pub const fn idle() -> Self {
        Self { under_way: std::sync::Mutex::new(std::collections::BTreeSet::new()) }
    }

    /// Run `read` for `path` on a thread of its own, unless one is under way for it or
    /// [`MATERIALISERS`] are: then nothing, and the next round asks again. The thread, when one
    /// was started.
    pub fn ask(&'static self, path: &Path, read: fn(&Path)) -> Option<std::thread::JoinHandle<()>> {
        let path = path.to_path_buf();
        {
            let mut under_way = self.under_way.lock().unwrap_or_else(|e| e.into_inner());
            if under_way.contains(&path) || under_way.len() >= MATERIALISERS {
                return None;
            }
            under_way.insert(path.clone());
        }
        let done = path.clone();
        let started = std::thread::Builder::new().name("dibs-sync-download".into()).spawn(move || {
            read(&path);
            self.under_way.lock().unwrap_or_else(|e| e.into_inner()).remove(&path);
        });
        match started {
            Ok(thread) => Some(thread),
            Err(_) => {
                self.under_way.lock().unwrap_or_else(|e| e.into_inner()).remove(&done);
                None
            }
        }
    }

    /// As [`Self::ask`], but the worker receives an already-opened anchored file. The path is only
    /// the de-duplication key; replacing it cannot change which inode the worker materialises.
    pub fn ask_file(
        &'static self,
        path: &Path,
        file: std::fs::File,
        read: fn(std::fs::File),
    ) -> Option<std::thread::JoinHandle<()>> {
        let path = path.to_path_buf();
        {
            let mut under_way = self.under_way.lock().unwrap_or_else(|e| e.into_inner());
            if under_way.contains(&path) || under_way.len() >= MATERIALISERS {
                return None;
            }
            under_way.insert(path.clone());
        }
        let done = path.clone();
        let started = std::thread::Builder::new().name("dibs-sync-download".into()).spawn(move || {
            read(file);
            self.under_way.lock().unwrap_or_else(|e| e.into_inner()).remove(&path);
        });
        match started {
            Ok(thread) => Some(thread),
            Err(_) => {
                self.under_way.lock().unwrap_or_else(|e| e.into_inner()).remove(&done);
                None
            }
        }
    }

    /// How many reads are under way.
    pub fn under_way(&self) -> usize {
        self.under_way.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

/// `setiopolicy_np(IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES, IOPOL_SCOPE_THREAD,
/// IOPOL_MATERIALIZE_DATALESS_FILES_ON)` for the calling thread: a read of a placeholder on it
/// downloads the file rather than failing `EDEADLK` under a process policy that says not to [A1][A29].
fn set_thread_materialises() {
    extern "C" {
        fn setiopolicy_np(iotype: libc::c_int, scope: libc::c_int, policy: libc::c_int) -> libc::c_int;
    }
    const IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES: libc::c_int = 3;
    const IOPOL_SCOPE_THREAD: libc::c_int = 1;
    const IOPOL_MATERIALIZE_DATALESS_FILES_ON: libc::c_int = 2;
    // SAFETY: three integers from <sys/resource.h>; the call changes only this thread's policy.
    let _ = unsafe { setiopolicy_np(IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES, IOPOL_SCOPE_THREAD, IOPOL_MATERIALIZE_DATALESS_FILES_ON) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_platform_uuid_is_read_from_ioregs_own_words() {
        let sample = "+-o J314sAP  <class IOPlatformExpertDevice>\n    {\n      \"IOPlatformSerialNumber\" = \"C02XXXX\"\n      \"IOPlatformUUID\" = \"564D0A12-3456-5678-9ABC-DEF012345678\"\n    }";
        assert_eq!(parse_platform_uuid(sample).as_deref(), Some("564D0A12-3456-5678-9ABC-DEF012345678"));
        assert_eq!(parse_platform_uuid("no such line"), None);
    }

    /// The final hunt's item 6, and the providers re-check's #10: the account id is this user
    /// account's GeneratedUID — what Directory Services says for it, the same every time — so
    /// renaming the account or moving its home folder keeps the device, and an account deleted and
    /// made again with the same uid is a new one. No path is in it.
    #[test]
    fn this_account_is_named_by_its_generated_uid() {
        let a = MacHostIdentity.account_id();
        assert_eq!(a, MacHostIdentity.account_id());
        let user = std::env::var("USER").expect("a user");
        let out = std::process::Command::new("/usr/bin/dscl").args([".", "-read", &format!("/Users/{user}"), "GeneratedUID"]).output().expect("dscl");
        let said = String::from_utf8_lossy(&out.stdout);
        let generated = said.split_whitespace().last().expect("a GeneratedUID");
        assert_eq!(a, format!("guid={generated}"), "{said}");
        let home = std::env::var("HOME").unwrap_or_default();
        assert!(home.is_empty() || !a.contains(&home), "the home folder's path is in the account id: {a}");
    }

    #[test]
    fn this_mac_has_a_hardware_id_and_it_is_the_same_twice() {
        let a = MacHostIdentity.hardware_id().expect("ioreg answers on a Mac");
        assert_eq!(a, MacHostIdentity.hardware_id().expect("again"));
        assert_eq!(a.len(), 36, "{a}");
    }

    /// The final round's L9: a file no provider carries says nothing of an upload — never a
    /// refusal, so a folder on this Mac is never "not uploading".
    #[test]
    fn a_file_no_provider_carries_has_no_upload_state() {
        let dir = tempfile::tempdir().expect("scratch");
        let file = dir.path().join("x");
        std::fs::write(&file, b"on this Mac").expect("write");
        assert!(!matches!(ICloudFolder.upload_state(&file), UploadState::Refused(_)));
        assert!(!matches!(ICloudFolder.upload_state(&dir.path().join("missing")), UploadState::Refused(_)));
    }

    #[test]
    fn an_ordinary_file_is_not_a_placeholder() {
        let dir = tempfile::tempdir().expect("scratch");
        let file = dir.path().join("x");
        std::fs::write(&file, b"on this Mac").expect("write");
        assert!(!ICloudFolder.is_placeholder(&file));
        assert!(!ICloudFolder.is_placeholder(&dir.path().join("missing")));
    }

    /// R19: a download by a read is started at most once per file at a time, and at most eight at
    /// once — the round that asks never waits on it, and a thousand placeholders are not a thousand
    /// threads.
    #[test]
    fn downloads_by_a_read_are_bounded_and_one_per_file() {
        static SLOW: Materialising = Materialising::idle();
        static GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let held = GATE.lock().expect("the gate");
        fn read(_: &Path) {
            let _wait = GATE.lock();
        }
        let started: Vec<std::thread::JoinHandle<()>> = (0..20).filter_map(|i| SLOW.ask(Path::new(&format!("/x/{}", i % 12)), read)).collect();
        assert_eq!(started.len(), MATERIALISERS);
        assert!(SLOW.ask(Path::new("/x/0"), read).is_none(), "a second read of a file under way");
        assert_eq!(SLOW.under_way(), MATERIALISERS);
        drop(held);
        for thread in started {
            thread.join().expect("a read");
        }
        assert_eq!(SLOW.under_way(), 0, "the reads did not finish");
        let again = SLOW.ask(Path::new("/x/0"), read).expect("a file whose read finished can be asked for again");
        again.join().expect("a read");
    }

    /// The exclusive rename on this Mac's own volume (APFS): it moves, and onto an existing name it
    /// refuses and moves nothing.
    #[test]
    fn the_exclusive_rename_refuses_to_replace() {
        let dir = tempfile::tempdir().expect("scratch");
        let (a, b, target) = (dir.path().join("a"), dir.path().join("b"), dir.path().join("t"));
        std::fs::write(&a, b"first").expect("write");
        std::fs::write(&b, b"second").expect("write");
        ICloudFolder.rename_exclusive(&a, &target).expect("publishes");
        let err = ICloudFolder.rename_exclusive(&b, &target).expect_err("refuses");
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&target).expect("read"), b"first");
        assert!(b.exists() && !a.exists(), "the refused source stays; the published one moved");
    }

    /// The Keychain round trip, against the real login keychain. Ignored: it writes a Keychain item
    /// (under its own service, removed at the end) and can prompt on a locked keychain.
    #[test]
    #[ignore = "writes a real Keychain item; run on a Mac by hand"]
    fn the_nest_secret_round_trips_through_the_keychain_and_says_where_it_went() {
        let secrets = MacSyncSecrets;
        let key = NestKey::generate().expect("random");
        let storage = secrets.store_key(&key).expect("stores");
        // A self-signed build has no keychain-access-groups entitlement: this Mac only.
        assert_eq!(storage, KeyStorage::ThisMac);
        assert_eq!(secrets.load_key().expect("loads").expect("present").key_id(), key.key_id());
        secrets.delete_key().expect("forgets");
        assert!(secrets.load_key().expect("loads").is_none());
    }
}
