//! Keychain-backed secret storage, and the redacting type a key is handed out as.
//!
//! API keys live here and nowhere else: never in settings.json, never sent to
//! a webview, never logged (spec §8.3). The webview asks Rust to make
//! provider calls; it never holds a credential. Keeping `Settings` (JSON on
//! disk) and `Secrets` (OS keychain) as two separate types with no shared
//! storage is what makes "never in settings.json" true by construction
//! rather than by convention.
//!
//! AGENTS.md rule 6 is the invariant. Three things make it structural rather
//! than a rule reviewers must remember:
//!
//! **A keychain read cannot produce a `String`.** `Secrets::get` returns
//! [`ApiKey`], whose `Debug` and `Display` both render `<redacted>` and whose
//! only route to the bytes is `expose()`. `ApiKey` deliberately derives no
//! `Serialize`, and a `#[tauri::command]` must return something serialisable —
//! so the command that would hand a key to the webview does not compile. That
//! is the difference between "we do not do that" and "that cannot be done".
//! `get` is also the one method here that is `pub(crate)`, so nothing outside
//! this crate can read a key even deliberately.
//!
//! **The question the webview is allowed to ask is a boolean.** [`Secrets::has`]
//! answers "is a key stored for this provider", which is everything the
//! settings UI needs to choose between "Connected" and a key field. There is no
//! shape in which a value can come back instead.
//!
//! **A key is validated when it is stored, not when it is sent.** A pasted key
//! with a trailing newline is not a valid HTTP header value, and rejecting it
//! here produces a message next to the field the user just typed into instead
//! of a puzzling failure on their first question.

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

use keyring::Entry;
use thiserror::Error;

/// Namespaces every credential Dibs stores under one keychain service, so
/// they show up together (and are easy to find/wipe) in Keychain Access
/// without colliding with any other app's entries.
///
/// The bundle id's. 0.5.1's first launch moved every key saved before it here,
/// from the old name (`bridge_0_5_0::OLD_KEYCHAIN`), so this is the one place
/// a key is read from.
pub(crate) const SERVICE: &str = "com.ataiva.dibs";

/// The longest key Dibs will store.
///
/// Real keys are 40–200 characters. The ceiling exists because this value comes
/// straight from a text field the user can paste a whole file into, and both the
/// keychain and the HTTP header it eventually becomes have their own limits —
/// hitting ours produces a sentence about the key, hitting theirs produces an
/// opaque platform error.
const MAX_KEY_BYTES: usize = 8 * 1024;

/// Why a secrets operation failed.
///
/// Neither variant ever carries key material: `Keychain` holds the platform's
/// own message, and `Rejected` holds a sentence Dibs wrote about the *shape*
/// of the key. `a_rejection_never_quotes_the_key` pins that, because this string
/// is destined for a UI and for the log.
#[derive(Debug, Error)]
pub enum SecretsError {
    #[error("keychain access failed: {0}")]
    Keychain(String),

    /// The key cannot be stored, because it could not later be sent.
    #[error("{0}")]
    Rejected(String),
}

pub type Result<T> = std::result::Result<T, SecretsError>;

/// An API key in memory, on its way to exactly one HTTP header.
///
/// Wrapping the `String` buys three things a bare `String` cannot: `Debug` and
/// `Display` both render `<redacted>`, so no format string can leak it by
/// accident; `expose()` is a single grep-able name, so an audit for "where does
/// key material get read" is one search; and any struct that holds one inherits
/// the redaction in its own derived `Debug`.
///
/// It lives in this module rather than in `ai::provider` (which re-exports it)
/// so that the type the keychain hands out and the keychain itself cannot drift
/// apart — there is no way to read a secret out of `Secrets` that does not go
/// through this wrapper.
///
/// Known gap: the bytes are not zeroed on drop — that needs the `zeroize`
/// crate, which Dibs does not depend on. A key therefore may persist in freed
/// heap until reused. That is a smaller exposure than the keychain read itself
/// and is called out here rather than left implicit.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    /// Wrap a key already in hand. Used by the providers after a keychain read
    /// and by tests that need a known value without touching the keychain.
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    /// The raw key. Named to make its danger legible at the call site and to
    /// give a security audit exactly one symbol to search for.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

impl fmt::Display for ApiKey {
    /// Redacting `Display` too, because `format!("{key}")` is the easier
    /// mistake to make and a `Display` that printed the key would defeat the
    /// whole type.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// The credential store.
///
/// Holds no key material of its own in the shipped configuration, so there is
/// nothing for `Debug` to leak; every operation opens a fresh keychain `Entry`
/// for the call it is servicing.
pub struct Secrets {
    /// `None` — the shipped configuration — means the login keychain.
    ///
    /// `Some` is the in-memory store used by tests and by the browser harness,
    /// and [`Secrets::in_memory`] is the only way to reach it. That constructor
    /// is compiled out of a release build, so no shipped code path can hold a
    /// key anywhere but the keychain. The field itself stays unconditional: a
    /// `#[cfg]` on every read site would be four chances to get the branch
    /// wrong for one `Option` that is always `None` in production.
    memory: Option<Mutex<HashMap<String, String>>>,
    /// How many times key material has been read — [`Secrets::get`], and [`Secrets::delete`],
    /// which reads the item on macOS before removing it. Test-only:
    /// it is what makes "a closed AI gate reads no keychain item" (DIBS-136 criterion 4) a
    /// number a test can assert rather than a property of the code's shape.
    #[cfg(test)]
    reads: std::sync::atomic::AtomicUsize,
    /// How many times [`Secrets::stored`] asked whether an item is there — never a read. Test-only.
    #[cfg(test)]
    probes: std::sync::atomic::AtomicUsize,
    /// Every read fails, as a locked or denied login keychain's does — [`Secrets::refusing`].
    #[cfg(test)]
    refuses: bool,
}

impl fmt::Debug for Secrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.memory {
            Some(_) => "Secrets(<in-memory>)",
            None => "Secrets(<keychain>)",
        })
    }
}

impl Secrets {
    pub fn new() -> Self {
        Self {
            memory: None,
            #[cfg(test)]
            reads: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            probes: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            refuses: false,
        }
    }

    /// A store that keeps keys in this process and nowhere else.
    ///
    /// For tests and for `dev:web`. Two reasons it exists rather than tests
    /// writing to the real login keychain: a unit test that stores a key would
    /// leave one behind on the developer's machine and pop an authorisation
    /// dialog in CI, and the interesting assertions here ("a stored key never
    /// appears in any output") are unreachable without a store that can hold a
    /// key in the first place — which is why the previous round-trip test was
    /// `#[ignore]`d and therefore never ran.
    ///
    /// Gated on `debug_assertions` as well as `test` so that integration tests,
    /// which link the library without `cfg(test)`, can still use it while a
    /// release build cannot: the constructor simply is not there.
    #[cfg(any(test, debug_assertions))]
    pub fn in_memory() -> Self {
        Self {
            memory: Some(Mutex::new(HashMap::new())),
            #[cfg(test)]
            reads: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            probes: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            refuses: false,
        }
    }

    fn entry(provider: &str) -> Result<Entry> {
        Entry::new(SERVICE, provider).map_err(|e| SecretsError::Keychain(e.to_string()))
    }

    /// Stores `key` under `provider`, overwriting any existing value.
    ///
    /// The key is trimmed and checked first — see [`validate`]. Trimming is not
    /// cosmetic: copying a key out of a provider's dashboard very often takes a
    /// trailing newline with it, and a header value containing one is rejected
    /// by the HTTP client at request time, which surfaces as a failed question
    /// rather than as a rejected paste.
    pub fn set(&self, provider: &str, key: &str) -> Result<()> {
        let key = validate(key)?;

        if let Some(memory) = &self.memory {
            memory
                .lock()
                .unwrap()
                .insert(provider.to_owned(), key.to_owned());
            return Ok(());
        }

        Self::entry(provider)?
            .set_password(key)
            .map_err(|e| SecretsError::Keychain(e.to_string()))
    }

    /// `None` when absent. Errors are logged without the key and folded into
    /// `None`, because callers cannot act differently on "missing" versus
    /// "keychain locked" — both mean "prompt the user for a key".
    ///
    /// Returns an [`ApiKey`], never a `String`: see this module's header for
    /// why that is the load-bearing part of the signature.
    ///
    /// `pub(crate)`, unlike every other method here, because this is the only one
    /// that yields key material and the only caller that has any business with it
    /// is `ai::provider`, one line before the value becomes an HTTP header. It
    /// also means the library's external surface — what an integration test or
    /// any future consumer of this crate can reach — cannot read a stored key at
    /// all, only ask whether one exists.
    pub(crate) fn get(&self, provider: &str) -> Option<ApiKey> {
        match self.read(provider) {
            Ok(key) => key,
            Err(e) => {
                tracing::warn!("keychain read failed for provider {provider}: {e}");
                None
            }
        }
    }

    /// [`Secrets::get`], with "no key is stored" and "the keychain would not say" kept apart:
    /// `Ok(None)` is the first, `Err` the second.
    ///
    /// For a caller whose *other* route is not "ask for a key". Amazon Bedrock signs in with
    /// an AWS profile when no key is stored, so for it a locked or denied keychain read as
    /// `None` sent the question to the profile's account instead of the key's, and said
    /// nothing (`bedrock::Bedrock::sign_in`). Same `pub(crate)` and same reasoning as `get`.
    pub(crate) fn read(&self, provider: &str) -> Result<Option<ApiKey>> {
        #[cfg(test)]
        {
            self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.refuses {
                return Err(SecretsError::Keychain(
                    "the keychain refused (a test store that refuses every read)".to_owned(),
                ));
            }
        }

        if let Some(memory) = &self.memory {
            return Ok(memory.lock().unwrap().get(provider).cloned().map(ApiKey::new));
        }

        match Self::entry(provider)?.get_password() {
            Ok(k) => Ok(Some(ApiKey::new(k))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(SecretsError::Keychain(e.to_string())),
        }
    }

    /// An in-memory store whose every read fails, as a locked or denied keychain does.
    #[cfg(test)]
    pub(crate) fn refusing() -> Self {
        Self {
            refuses: true,
            ..Self::in_memory()
        }
    }

    /// How many reads of key material this store has served. See the field.
    #[cfg(test)]
    pub(crate) fn reads(&self) -> usize {
        self.reads.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// How many times [`Self::stored`] was asked. See the field.
    #[cfg(test)]
    pub(crate) fn probes(&self) -> usize {
        self.probes.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether a key is stored for `provider`, **without reading it**: on macOS an attribute-only
    /// Keychain query (`kSecReturnAttributes`, never `kSecReturnData`) in the login keychain
    /// `keyring` writes to. An item's access list guards its secret, not its attributes, so this
    /// can never raise a Keychain prompt — a code signature changed since the key was stored makes
    /// a *read* ask the user, and this runs at launch, before they have asked anything
    /// (`AiService::hosted_key_stored`).
    ///
    /// `Err` when the Keychain would not say (locked, refused): the caller decides what that
    /// means. Nothing of what the query found is kept or logged — only whether it found anything.
    pub fn stored(&self, provider: &str) -> Result<bool> {
        #[cfg(test)]
        {
            self.probes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.refuses {
                return Err(SecretsError::Keychain(
                    "the keychain refused (a test store that refuses every read)".to_owned(),
                ));
            }
        }

        if let Some(memory) = &self.memory {
            return Ok(memory.lock().unwrap().contains_key(provider));
        }

        #[cfg(target_os = "macos")]
        {
            use security_framework::os::macos::keychain::{SecKeychain, SecPreferencesDomain};
            let login = SecKeychain::default_for_domain(SecPreferencesDomain::User)
                .map_err(|e| SecretsError::Keychain(e.to_string()))?;
            item_is_in(&[login], SERVICE, provider)
        }
        // `keyring` has no attribute-only call; Dibs ships for macOS, where the branch above runs.
        #[cfg(not(target_os = "macos"))]
        {
            self.read(provider).map(|key| key.is_some())
        }
    }

    /// Whether a key is stored for `provider`. Drives whether the settings UI
    /// shows "Connected" or a key-entry field for a given AI provider.
    ///
    /// This — a `bool` — is the only answer about a stored key that ever leaves
    /// the core (AGENTS.md rule 6).
    pub fn has(&self, provider: &str) -> bool {
        self.get(provider).is_some()
    }

    /// Removes `provider`'s key. Deleting an absent entry is not an error —
    /// the caller's intent ("this provider should have no stored key") is
    /// already satisfied.
    ///
    /// keyring 3.x renamed the removal method from `delete_password` (1.x/2.x)
    /// to `delete_credential`; there is no `delete_password` in 3.6.
    pub fn delete(&self, provider: &str) -> Result<()> {
        // Counted as a read, because on macOS it is one: keyring's `delete_credential`
        // finds the item with `find_generic_password` (keyring-3.6.3 `macos.rs:101-106`),
        // which calls `SecKeychainFindGenericPassword` with a non-null data pointer
        // (security-framework-3.7.0 `passwords.rs:96-130`) — the secret is copied into this
        // process before the item is deleted. An in-memory store that deleted without
        // counting was more lenient than production (AGENTS.md §1.5), and a test built on it
        // certified a delete-while-off path that reads the key.
        #[cfg(test)]
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);

        if let Some(memory) = &self.memory {
            memory.lock().unwrap().remove(provider);
            return Ok(());
        }

        match Self::entry(provider)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(SecretsError::Keychain(e.to_string())),
        }
    }
}

/// `errSecItemNotFound`: what a Keychain query that matched nothing returns, which is an answer
/// ("there is none") and not a failure.
#[cfg(target_os = "macos")]
pub(crate) const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

/// Whether a generic password for `service` and `account` is in `keychains`, asking for its
/// attributes only — the query a Keychain item's access list never prompts for. One result at
/// most, and none of it kept.
///
/// `pub(crate)` for the move to the new service name (`bridge_0_5_0::MacKeychain`), which asks the
/// same question of the same item and must not answer it by another set of rules.
#[cfg(target_os = "macos")]
pub(crate) fn item_is_in(keychains: &[security_framework::os::macos::keychain::SecKeychain], service: &str, account: &str) -> Result<bool> {
    use security_framework::item::{ItemClass, ItemSearchOptions};
    let found = ItemSearchOptions::new()
        .keychains(keychains)
        .class(ItemClass::generic_password())
        .service(service)
        .account(account)
        .load_attributes(true)
        .load_data(false)
        .limit(1i64)
        .search();
    match found {
        Ok(items) => Ok(!items.is_empty()),
        Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(false),
        Err(e) => Err(SecretsError::Keychain(e.to_string())),
    }
}

/// Accept a key exactly when it can survive the trip to an HTTP header.
///
/// The rules are the HTTP client's, not ours: `HeaderValue::from_str` takes
/// visible ASCII and spaces, and nothing else. Checking here rather than at send
/// time turns "your first question failed with a header error" into "that key
/// has a newline in it", next to the field. Returns the trimmed key, so the
/// caller cannot forget to store the cleaned value.
///
/// Every rejection message describes the *shape* of the key and never quotes it:
/// this string goes to a UI and to a log.
fn validate(raw: &str) -> Result<&str> {
    let key = raw.trim();

    if key.is_empty() {
        return Err(SecretsError::Rejected(
            "the API key is empty. Paste the key from your provider's dashboard, \
             or remove the stored key instead."
                .to_owned(),
        ));
    }
    if key.len() > MAX_KEY_BYTES {
        return Err(SecretsError::Rejected(format!(
            "that is {} bytes long; an API key is under {MAX_KEY_BYTES}. \
             Check that a whole file was not pasted.",
            key.len()
        )));
    }
    if key.chars().any(char::is_control) {
        return Err(SecretsError::Rejected(
            "the API key contains a control character — usually a stray newline \
             or tab picked up while copying. Paste just the key."
                .to_owned(),
        ));
    }
    if !key.is_ascii() {
        return Err(SecretsError::Rejected(
            "the API key contains a non-ASCII character, which cannot be sent in \
             an HTTP header. Check for a smart quote or an en dash from a \
             document."
                .to_owned(),
        ));
    }

    Ok(key)
}

impl Default for Secrets {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deliberately not shaped like any provider's real key format.
    ///
    /// A secret scanner flagged the previous value (`sk-ant-…`) as a hard-coded
    /// Anthropic key. It was a fixture and always had been — but a scanner that
    /// reports fixtures gets muted, and a muted scanner is how a real key gets
    /// committed. The tests here assert that a value does not leak; none of them
    /// cares what it looks like.
    const SECRET: &str = "DIBS-FIXTURE-not-a-real-key-0123456789";

    #[test]
    fn stores_retrieves_and_deletes_a_key() {
        // Runs for real now, against the in-memory backend. The previous version
        // of this test was `#[ignore]`d because it wrote to the developer's login
        // keychain, which meant the round trip was never actually exercised.
        let s = Secrets::in_memory();

        s.set("anthropic", SECRET).unwrap();
        assert_eq!(s.get("anthropic").unwrap().expose(), SECRET);
        assert!(s.has("anthropic"));

        // Namespaced per provider: storing one must not answer for another.
        assert!(!s.has("openai"));

        s.delete("anthropic").unwrap();
        assert_eq!(s.get("anthropic"), None);
        assert!(!s.has("anthropic"));
    }

    #[test]
    #[ignore = "writes to the real login keychain"]
    fn the_real_keychain_round_trips() {
        // Still here, still ignored: the in-memory backend proves the logic, and
        // only this proves the platform binding. Run it by hand after touching
        // the `keyring` call sites.
        let s = Secrets::new();
        let provider = "dibs-test-provider";

        s.set(provider, "sk-test-123").unwrap();
        assert_eq!(s.get(provider).unwrap().expose(), "sk-test-123");
        s.delete(provider).unwrap();
        assert_eq!(s.get(provider), None);
    }

    #[test]
    fn a_keychain_that_refuses_is_an_error_and_not_an_absent_key() {
        // Review finding 1. `get` folds every failure into `None`, which is right for "prompt
        // for a key" and wrong for Bedrock, where `None` means "sign in with the AWS profile":
        // a locked Keychain sent the question to another account. `read` keeps them apart.
        assert!(matches!(Secrets::refusing().read("bedrock"), Err(SecretsError::Keychain(_))));
        assert_eq!(Secrets::in_memory().read("bedrock").unwrap(), None);
        let s = Secrets::in_memory();
        s.set("bedrock", SECRET).unwrap();
        assert_eq!(s.read("bedrock").unwrap().unwrap().expose(), SECRET);
    }

    #[test]
    fn deleting_an_absent_key_is_not_an_error() {
        // The caller's intent — "this provider should have no stored key" — is
        // already satisfied, and reporting a failure would make the settings UI
        // show an error for a successful outcome.
        let s = Secrets::in_memory();
        s.delete("openai").unwrap();
    }

    #[test]
    fn get_returns_none_for_an_absent_provider() {
        let s = Secrets::new();
        assert_eq!(s.get("dibs-definitely-not-stored-abc123"), None);
    }

    #[test]
    fn debug_never_prints_a_secret() {
        // A secret reaching a log or a panic message is a security defect, so
        // the type must not be able to print one. Asserted with a key actually
        // in the store, which is what the old version could not do.
        let s = Secrets::in_memory();
        s.set("anthropic", SECRET).unwrap();

        let rendered = format!("{s:?}");
        assert!(
            !rendered.contains("sk-") && !rendered.contains("SUPERSECRET"),
            "Debug output must not contain key material: {rendered}"
        );
    }

    #[test]
    fn a_stored_key_is_unprintable_even_when_it_is_read_back() {
        // The read path is the one that matters: `get` hands out an `ApiKey`, so
        // a `tracing::debug!("{key:?}")` anywhere downstream prints nothing.
        let s = Secrets::in_memory();
        s.set("openai", SECRET).unwrap();
        let key = s.get("openai").unwrap();

        assert_eq!(format!("{key:?}"), "ApiKey(<redacted>)");
        assert_eq!(format!("{key}"), "<redacted>");
        // And the value is still reachable deliberately, or it could not be sent.
        assert_eq!(key.expose(), SECRET);
    }

    #[test]
    fn a_pasted_key_keeps_working_when_it_arrives_with_whitespace() {
        // Copying a key out of a dashboard very often takes a newline with it.
        // Rejecting it would be defensible; silently sending it is not, because
        // `HeaderValue::from_str` refuses control characters and the failure
        // lands on the user's first question instead of on the paste.
        let s = Secrets::in_memory();
        s.set("gemini", "  sk-with-space\n").unwrap();

        assert_eq!(s.get("gemini").unwrap().expose(), "sk-with-space");
    }

    #[test]
    fn a_key_that_could_not_be_sent_is_refused_at_the_point_of_storage() {
        let s = Secrets::in_memory();

        for (bad, why) in [
            ("", "empty"),
            ("   ", "whitespace only"),
            ("sk-with\nnewline-inside", "interior newline"),
            ("sk-with\ttab", "interior tab"),
            ("sk-smart\u{2013}dash", "non-ASCII"),
        ] {
            let err = s
                .set("anthropic", bad)
                .expect_err("a key that could not be sent must be refused");
            assert!(matches!(err, SecretsError::Rejected(_)), "{why}: {err:?}");
            // Nothing was stored, so the UI's "Connected" state stays honest.
            assert!(!s.has("anthropic"), "{why} was stored anyway");
        }

        let too_long = "s".repeat(MAX_KEY_BYTES + 1);
        assert!(matches!(
            s.set("anthropic", &too_long),
            Err(SecretsError::Rejected(_))
        ));
    }

    #[test]
    fn a_rejection_never_quotes_the_key() {
        // These strings reach a UI and a log. A validator that echoed the
        // offending value back would leak the very thing this module exists to
        // protect — and it would do it on the path where the user has just
        // pasted a live credential.
        let s = Secrets::in_memory();
        // Interior, not trailing: a trailing newline is trimmed and accepted,
        // which is the point of the test above this one.
        let bad = format!("{SECRET}\nsk-second-line");

        let err = s.set("anthropic", &bad).unwrap_err();
        let rendered = err.to_string();

        assert!(!rendered.contains("SUPERSECRET"), "{rendered}");
        assert!(!rendered.contains("sk-"), "{rendered}");
        // Still actionable: it says what is wrong with it.
        assert!(rendered.contains("control character"), "{rendered}");
    }

    #[test]
    fn the_in_memory_backend_is_not_the_shipped_one() {
        // A guard against the obvious mistake this affordance invites: wiring
        // `in_memory()` into `lib.rs` and shipping an app that forgets every key
        // on quit. `Debug` is how anyone diagnosing that would notice.
        assert_eq!(format!("{:?}", Secrets::new()), "Secrets(<keychain>)");
        assert_eq!(format!("{:?}", Secrets::in_memory()), "Secrets(<in-memory>)");
    }

    #[test]
    fn whether_a_key_is_stored_is_answered_without_reading_it() {
        let s = Secrets::in_memory();
        s.set("anthropic", SECRET).unwrap();
        let reads = s.reads();
        assert!(s.stored("anthropic").unwrap());
        assert!(!s.stored("openai").unwrap());
        assert_eq!(s.reads(), reads, "no key material read");
        assert!(Secrets::refusing().stored("anthropic").is_err(), "a Keychain that will not say is not a no");
    }

    /// The real query, on a keychain of its own: an item `security` made, whose access list trusts
    /// `/usr/bin/security` and not this test, so reading its *secret* would put up a Keychain prompt
    /// (and this would time out), while reading its attributes does not.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "creates and deletes a temporary keychain with /usr/bin/security; run on a Mac with --ignored"]
    fn the_keychain_says_an_item_is_there_without_its_secret_being_read() {
        use std::process::Command;
        struct Gone(std::path::PathBuf);
        impl Drop for Gone {
            fn drop(&mut self) {
                let _ = Command::new("/usr/bin/security").arg("delete-keychain").arg(&self.0).status();
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dibs-recheck.keychain-db");
        let security = |args: &[&str]| {
            let status = Command::new("/usr/bin/security").args(args).arg(&path).status().unwrap();
            assert!(status.success(), "security {args:?}");
        };
        security(&["create-keychain", "-p", "dibs-test"]);
        let _gone = Gone(path.clone());
        security(&["unlock-keychain", "-p", "dibs-test"]);
        security(&["add-generic-password", "-s", "com.ataiva.dibs.recheck", "-a", "anthropic", "-w", SECRET]);

        let (tx, rx) = std::sync::mpsc::channel();
        let opened = path.clone();
        std::thread::spawn(move || {
            let keychain = security_framework::os::macos::keychain::SecKeychain::open(&opened).unwrap();
            let answers = (
                item_is_in(std::slice::from_ref(&keychain), "com.ataiva.dibs.recheck", "anthropic").map_err(|e| e.to_string()),
                item_is_in(std::slice::from_ref(&keychain), "com.ataiva.dibs.recheck", "openai").map_err(|e| e.to_string()),
            );
            let _ = tx.send(answers);
        });
        let (there, absent) = rx
            .recv_timeout(std::time::Duration::from_secs(15))
            .expect("no answer in 15 s: a Keychain prompt is up, so the secret was asked for");
        assert_eq!(there, Ok(true));
        assert_eq!(absent, Ok(false));
    }
}
