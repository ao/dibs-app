//! Signing in to AWS the way the AWS CLI does, for `bedrock.rs`.
//!
//! Three jobs, each kept out of the provider so it can be tested alone:
//!
//! 1. **Does the profile exist, and what is its region** — [`AwsFiles::profile_facts`]. A plain
//!    read of the section names in `~/.aws/config` and `~/.aws/credentials`, synchronous and with
//!    nothing run, because Settings › Ask asks it every time it lists the providers while it is
//!    on screen — and Ask, only once Bedrock is the provider it uses (`service::ListedFor`).
//! 2. **Credentials** — [`AwsFiles::credentials`]. The whole profile chain, by `aws-config`:
//!    static keys, `credential_process`, an `aws sso login` session, `role_arn` with
//!    `source_profile`. Kept for at most [`REUSE_FOR`] and never past a minute before they
//!    expire, because the chain can run a program or make a network call, and "answers start
//!    fast" was the user's own complaint about another provider.
//! 3. **SigV4** — [`sign`], over the `HttpRequestSpec` every provider already builds, so a signed
//!    request leaves through `transport.rs` like any other.
//!
//! **The STS and SSO calls a profile can need go through `transport.rs` too.** `aws-config` asks
//! for an HTTP client, and the default one is hyper with its own TLS, pool, proxy discovery and
//! redirect policy — a second socket in a process whose claim is that it has one (`transport.rs`,
//! `architecture.rs::the_http_client_is_reached_from_exactly_one_file`). [`ThroughTransport`] is
//! that client, built over `HttpTransport`, so the claim holds and the calls are fakeable.
//!
//! **Nothing here is read while Ask AI is off, nor for a Bedrock nobody chose.** Every entry point
//! is reached through `AiService`, which refuses first (`require_enabled`); listing the providers
//! reads the files only for a Bedrock that is chosen or has its settings on screen
//! (`service::ListedFor`); and the credential chain only runs for a provider that is in use — see
//! `bedrock::Bedrock` and `AiService::catalog`.

use super::provider::{ApiKey, ByteStream, HeaderValue, HttpMethod, HttpRequestSpec, HttpTransport};
use aws_config::profile::ProfileFileCredentialsProvider;
use aws_config::provider_config::ProviderConfig;
use aws_config::Region;
use aws_credential_types::provider::ProvideCredentials;
use aws_credential_types::Credentials;
use aws_runtime::env_config::file::{EnvConfigFileKind, EnvConfigFiles};
use aws_smithy_runtime_api::client::http::{
    HttpClient, HttpConnector, HttpConnectorFuture, HttpConnectorSettings, SharedHttpConnector,
};
use aws_smithy_runtime_api::client::identity::Identity;
use aws_smithy_runtime_api::client::orchestrator::{HttpRequest, HttpResponse};
use aws_smithy_runtime_api::client::result::ConnectorError;
use aws_smithy_runtime_api::client::runtime_components::RuntimeComponents;
use aws_smithy_runtime_api::http::StatusCode;
use aws_smithy_types::body::SdkBody;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// The name Bedrock's two endpoints (`bedrock` and `bedrock-runtime`) are both signed for.
const SIGNING_NAME: &str = "bedrock";

/// How long resolved credentials are reused before the chain is asked again.
///
/// Ten minutes: a static key rotated in `~/.aws/credentials` is picked up within that, and an ask
/// a minute after the last one does not pay for a `credential_process` run or an STS round trip
/// again. A rejected request forgets them at once (`forget_credentials`), so a key that stopped
/// working costs one failed question, not ten minutes of them.
const REUSE_FOR: Duration = Duration::from_secs(10 * 60);

/// How long before their own expiry credentials stop being reused, so a request never leaves
/// with credentials that expire on the way.
const EXPIRY_MARGIN: Duration = Duration::from_secs(60);

/// How long the chain may take. Long enough for a `credential_process` that talks to a
/// corporate SSO service, short enough that a hung one ends in a sentence rather than in a
/// spinner nobody can stop but Esc.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(30);

/// The largest STS or SSO response read. Those answers are a few kilobytes of XML or JSON.
const MAX_SIGN_IN_BODY_BYTES: usize = 1024 * 1024;

// ─── Where the profile files are ─────────────────────────────────────────────

/// The two files a profile is read from.
#[derive(Clone)]
pub struct AwsFiles {
    location: Location,
    /// Test-only counts, so "nothing was read" is a number a test can assert — the same move as
    /// `Secrets::reads`.
    #[cfg(test)]
    counts: Arc<Counts>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Location {
    /// Where the AWS CLI looks: `$AWS_CONFIG_FILE` and `$AWS_SHARED_CREDENTIALS_FILE` when they
    /// are set, else `~/.aws/config` and `~/.aws/credentials`. A Mac app started from Finder
    /// inherits neither variable, so this is the home directory in practice.
    Standard,
    /// Two named files.
    At { config: PathBuf, credentials: PathBuf },
}

#[cfg(test)]
#[derive(Default)]
struct Counts {
    scans: std::sync::atomic::AtomicUsize,
    resolutions: std::sync::atomic::AtomicUsize,
}

impl std::fmt::Debug for AwsFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AwsFiles({:?})", self.location)
    }
}

/// What [`AwsFiles::profile_facts`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileFacts {
    /// Whether a section for the profile is in either file.
    pub exists: bool,
    /// The profile's own `region`, if it names one.
    pub region: Option<String>,
}

impl AwsFiles {
    /// The files the AWS CLI reads. The production value.
    pub fn standard() -> Self {
        Self::with_location(Location::Standard)
    }

    /// Two named files — for tests, and for anyone embedding the AI layer.
    pub fn at(config: impl Into<PathBuf>, credentials: impl Into<PathBuf>) -> Self {
        Self::with_location(Location::At {
            config: config.into(),
            credentials: credentials.into(),
        })
    }

    /// No files at all: every profile is absent. What `AiService::with_parts` starts from, so a
    /// test never reads the developer's own `~/.aws` — which would make its outcome depend on the
    /// machine it ran on, and put that person's profile names in a CI log.
    pub fn none() -> Self {
        Self::at(PathBuf::new(), PathBuf::new())
    }

    fn with_location(location: Location) -> Self {
        Self {
            location,
            #[cfg(test)]
            counts: Arc::default(),
        }
    }

    /// How many times the profile files were scanned.
    #[cfg(test)]
    pub(crate) fn scans(&self) -> usize {
        self.counts.scans.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// How many times the credential chain was run.
    #[cfg(test)]
    pub(crate) fn resolutions(&self) -> usize {
        self.counts.resolutions.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn config_path(&self) -> Option<PathBuf> {
        match &self.location {
            Location::Standard => standard_path("AWS_CONFIG_FILE", "config"),
            Location::At { config, .. } => Some(config.clone()),
        }
    }

    fn credentials_path(&self) -> Option<PathBuf> {
        match &self.location {
            Location::Standard => standard_path("AWS_SHARED_CREDENTIALS_FILE", "credentials"),
            Location::At { credentials, .. } => Some(credentials.clone()),
        }
    }

    /// Whether `profile` is defined, and the region it names. Reads two files and runs nothing.
    ///
    /// The credentials file is read only when the config file does not define the profile, and
    /// only for its `[section]` lines: it holds secret keys, and a status line needs none.
    pub fn profile_facts(&self, profile: &str) -> ProfileFacts {
        #[cfg(test)]
        self.counts.scans.fetch_add(1, std::sync::atomic::Ordering::SeqCst);

        let read = |path: Option<PathBuf>| {
            path.filter(|p| !p.as_os_str().is_empty())
                .and_then(|p| std::fs::read_to_string(p).ok())
                .unwrap_or_default()
        };
        let (in_config, region) = scan_config(&read(self.config_path()), profile);
        let exists = in_config || scan_credentials(&read(self.credentials_path()), profile);
        ProfileFacts { exists, region }
    }

    /// Credentials for `profile`, from the cache while they last, else from the chain.
    ///
    /// `region` is where any STS call the profile needs is made. The `Err` is a sentence that
    /// names the profile and the remedy — see [`explain_credentials`].
    pub async fn credentials(
        &self,
        profile: &str,
        region: &str,
        transport: Arc<dyn HttpTransport>,
    ) -> Result<Credentials, String> {
        if !is_profile_name(profile) {
            return Err(explain_credentials(profile, "not a profile name"));
        }
        let key = (self.location.clone(), profile.to_owned());
        if let Some(credentials) = cached(&key) {
            return Ok(credentials);
        }

        #[cfg(test)]
        self.counts.resolutions.fetch_add(1, std::sync::atomic::Ordering::SeqCst);

        let credentials = self
            .resolve(profile, region, transport)
            .await
            .map_err(|chain| explain_credentials(profile, &chain))?;
        if let Some(until) = reuse_until(Instant::now(), SystemTime::now(), credentials.expiry()) {
            cache().insert(key, Cached { credentials: credentials.clone(), until });
        }
        Ok(credentials)
    }

    /// Stop reusing `profile`'s credentials. Called when AWS refused a request signed with them.
    pub fn forget_credentials(&self, profile: &str) {
        cache().remove(&(self.location.clone(), profile.to_owned()));
    }

    async fn resolve(
        &self,
        profile: &str,
        region: &str,
        transport: Arc<dyn HttpTransport>,
    ) -> Result<Credentials, String> {
        let files = match &self.location {
            // The SDK's own defaults, which honour the same two variables `standard_path` does —
            // so this and `profile_facts` read the same files.
            Location::Standard => EnvConfigFiles::builder()
                .include_default_config_file(true)
                .include_default_credentials_file(true)
                .build(),
            Location::At {
                config,
                credentials,
            } => EnvConfigFiles::builder()
                .with_file(EnvConfigFileKind::Config, config)
                .with_file(EnvConfigFileKind::Credentials, credentials)
                .build(),
        };
        let config = ProviderConfig::without_region()
            .with_region(Some(Region::new(region.to_owned())))
            .with_http_client(ThroughTransport(transport));
        // The profile chain alone, not `DefaultCredentialsChain`. The default chain tries the
        // environment first, so a shell's `AWS_ACCESS_KEY_ID` would quietly beat the profile the
        // user named under `tauri dev`; and it ends at the EC2 instance metadata service, which
        // on a Mac is a connection to 169.254.169.254 that waits for its timeout before failing.
        let provider = ProfileFileCredentialsProvider::builder()
            .configure(&config)
            .profile_files(files)
            .profile_name(profile)
            .build();

        match tokio::time::timeout(RESOLVE_TIMEOUT, provider.provide_credentials()).await {
            Err(_) => Err(format!(
                "no credentials after {} seconds — a credential_process or an SSO sign-in \
                 that is waiting for something",
                RESOLVE_TIMEOUT.as_secs()
            )),
            Ok(Err(err)) => Err(error_chain(&err)),
            Ok(Ok(credentials)) => Ok(credentials),
        }
    }
}

/// The path the AWS CLI reads: `$variable` when set (with a leading `~/` expanded), else
/// `~/.aws/<file>`.
fn standard_path(variable: &str, file: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match std::env::var(variable) {
        Ok(path) if !path.trim().is_empty() => match path.strip_prefix("~/") {
            Some(rest) => home.map(|h| h.join(rest)),
            None => Some(PathBuf::from(path)),
        },
        _ => home.map(|h| h.join(".aws").join(file)),
    }
}

// ─── Reading the files the way the SDK does ──────────────────────────────────
//
// `profile_facts` answers "does this profile exist, and what is its region" without running the
// credential chain, and `aws-config` answers the same question when it signs. They must agree: a
// status line that finds a profile the SDK cannot see, or a request sent to a Region the AWS CLI
// would not use, is the app contradicting itself. So these follow `aws-runtime`'s own reader rule
// for rule — `env_config::parse` (lines, comments, continuations) and `env_config::normalize`
// (which sections are which profile) — and the fuzz target `aws_profile` holds them to it, file
// against file. The hand-rolled `trim` and `split_once('=')` these replace disagreed with it in
// four ways that target found in its first thirty seconds: an inline `# comment` or `;comment`
// became part of the region — so `region = us-east-1 # work` was "not an AWS Region code" and Ask
// would not send until a Region was typed — `Region =` was no region at all, and a `[default]` was read
// where a `[profile default]` beside it makes the SDK ignore it.
//
// Lenient where the SDK is strict: a file it refuses outright (a header with no `]`, a property
// before any section) is read as far as it goes, because then the credential chain fails with the
// SDK's own parse error, which says more than "no such profile" would.

/// Spaces and tabs: the only whitespace the SDK trims or splits these lines on
/// (`env_config::parse::WHITESPACE`).
const INI_WHITESPACE: &[char] = &[' ', '\t'];

/// `line` trimmed of spaces and tabs, with any comment cut off (`env_config::parse::prepare_line`).
/// In a property a `#` or `;` starts a comment only after whitespace — `key = a#b` is the value
/// `a#b` — and in a `[section]` line, anywhere.
fn without_comment(line: &str, comment_needs_whitespace: bool) -> &str {
    let line = line.trim_matches(INI_WHITESPACE);
    let mut after_whitespace = false;
    for (at, c) in line.char_indices() {
        if (c == '#' || c == ';') && (after_whitespace || !comment_needs_whitespace) {
            return line[..at].trim_matches(INI_WHITESPACE);
        }
        after_whitespace = c.is_whitespace();
    }
    line
}

/// A section header's prefix and name — `[profile dev]` is `(Some("profile"), "dev")`, `[dev]`
/// is `(None, "dev")` — split at the first space or tab with each half trimmed, as
/// `env_config::normalize::SectionPair::parse` does. `None` when the line is not a header: only a
/// line that *starts* with `[` is one, because an indented line continues the property above it.
fn section(line: &str) -> Option<(Option<&str>, &str)> {
    if !line.starts_with('[') {
        return None;
    }
    // No closing bracket makes the SDK refuse the file. Here it ends the section before it and
    // names nothing — see the lenience note above.
    let Some(inner) = without_comment(line, false)
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    else {
        return Some((None, ""));
    };
    let inner = inner.trim_matches(INI_WHITESPACE);
    Some(match inner.split_once(INI_WHITESPACE) {
        Some((prefix, name)) => (Some(prefix.trim()), name.trim()),
        None => (None, inner.trim()),
    })
}

/// Whether the config file defines `profile`, and the `region` its section names.
///
/// `[profile name]` is a profile; a bare `[name]` is not one in this file, except `[default]` —
/// and `[default]` is ignored when `[profile default]` is also there, which takes priority
/// (`env_config::normalize::merge_in`). A later `region` overrides an earlier one, as a later
/// property does in the SDK's map. An indented line continues the property above it, so the
/// `region =` of an indented block under `s3 =` is the block's, not the profile's.
///
/// One case has no answer to agree with: two spellings of one header — `[profile a]` and
/// `[profile  a]` — are two keys of the SDK's `HashMap`, merged in its iteration order, so which
/// one's `region` the SDK uses changes from run to run. This takes the later in the file.
pub(crate) fn scan_config(text: &str, profile: &str) -> (bool, Option<String>) {
    #[derive(Clone, Copy, PartialEq)]
    enum In {
        Other,
        /// `[profile <profile>]`.
        Named,
        /// `[default]`, when `profile` is `default`.
        Bare,
    }

    // The SDK ignores a section whose name it cannot parse, so it can never find this profile.
    if !is_profile_name(profile) {
        return (false, None);
    }
    // For each kind of section: `Some` once one has been seen, holding the region it named.
    let (mut named, mut bare): (Option<Option<String>>, Option<Option<String>>) = (None, None);
    let mut inside = In::Other;
    let mut region_continues = false;
    for line in text.lines() {
        if line.trim_matches(INI_WHITESPACE).is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if let Some((prefix, name)) = section(line) {
            inside = match prefix {
                Some("profile") if name == profile => In::Named,
                None if name == "default" && profile == "default" => In::Bare,
                _ => In::Other,
            };
            if inside == In::Named && named.is_none() {
                named = Some(None);
            }
            if inside == In::Bare && bare.is_none() {
                bare = Some(None);
            }
            region_continues = false;
            continue;
        }
        let region = match inside {
            In::Named => named.as_mut(),
            In::Bare => bare.as_mut(),
            In::Other => None,
        };
        let Some(region) = region else { continue };
        if line.starts_with(INI_WHITESPACE) {
            if region_continues {
                if let Some(value) = region.as_mut() {
                    value.push('\n');
                    value.push_str(line.trim_matches(INI_WHITESPACE));
                }
            }
            continue;
        }
        region_continues = false;
        if let Some((key, value)) = without_comment(line, true).split_once('=') {
            if key.trim_matches(INI_WHITESPACE).eq_ignore_ascii_case("region") {
                *region = Some(value.trim_matches(INI_WHITESPACE).to_owned());
                region_continues = true;
            }
        }
    }
    match named.or(bare) {
        Some(region) => (true, region.filter(|r| !r.is_empty())),
        None => (false, None),
    }
}

/// Whether the credentials file has a `[profile]` section. Section lines only: every other
/// line in that file is a secret. Here a profile is a bare `[name]`, and `[profile name]` is not
/// one — the SDK ignores it in this file.
pub(crate) fn scan_credentials(text: &str, profile: &str) -> bool {
    is_profile_name(profile)
        && text
            .lines()
            .filter_map(section)
            .any(|(prefix, name)| prefix.is_none() && name == profile)
}

/// Whether `name` can be an AWS profile name: letters, digits and `_ - / . % @ : +`, the set
/// the SDK itself parses (`aws-runtime`'s `env_config::normalize::validate_identifier`). None of
/// those means anything to a shell, which is why a name that passes may be printed into a
/// "Run … in Terminal" remedy and one that fails never is (`bedrock::profile_name_objection`).
pub fn is_profile_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-/.%@:+".contains(c))
}

/// Whether `region` is shaped like an AWS Region code: `us-east-1`, `eu-central-2`,
/// `us-gov-west-1`.
///
/// It becomes part of a host name — `bedrock-runtime.{region}.amazonaws.com` — so this is a
/// security check before it is a typo check: `evil.test/x` would make that
/// `bedrock-runtime.evil.test/x.amazonaws.com`, and the request, with its API key, would go to a
/// host the user never named.
pub fn is_region_code(region: &str) -> bool {
    (4..=32).contains(&region.len())
        && region
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && region.contains('-')
        && !region.starts_with('-')
        && !region.ends_with('-')
}

// ─── Credentials ─────────────────────────────────────────────────────────────

struct Cached {
    credentials: Credentials,
    until: Instant,
}

type CacheKey = (Location, String);

/// Resolved credentials by profile, for this process. In memory only, and never past
/// [`reuse_until`]; `Credentials` zeroes its secret half on drop.
fn cache() -> std::sync::MutexGuard<'static, HashMap<CacheKey, Cached>> {
    static CACHE: std::sync::OnceLock<Mutex<HashMap<CacheKey, Cached>>> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn cached(key: &CacheKey) -> Option<Credentials> {
    let mut cache = cache();
    match cache.get(key) {
        Some(entry) if entry.until > Instant::now() => Some(entry.credentials.clone()),
        Some(_) => {
            cache.remove(key);
            None
        }
        None => None,
    }
}

/// Until when credentials resolved now may be reused, or `None` when they should not be kept.
fn reuse_until(now: Instant, wall: SystemTime, expiry: Option<SystemTime>) -> Option<Instant> {
    let lifetime = match expiry {
        None => REUSE_FOR,
        Some(expiry) => expiry
            .duration_since(wall)
            .ok()?
            .checked_sub(EXPIRY_MARGIN)
            .filter(|left| !left.is_zero())?
            .min(REUSE_FOR),
    };
    Some(now + lifetime)
}

/// Every message in an error's `source` chain, joined by ": ". The SDK's own
/// `DisplayErrorContext` appends a `Debug` dump of the whole chain, which is not a sentence
/// anyone should be shown.
fn error_chain(err: &(dyn std::error::Error + 'static)) -> String {
    let mut out = err.to_string();
    let mut source = err.source();
    while let Some(next) = source {
        let message = next.to_string();
        if !out.ends_with(&message) {
            out.push_str(": ");
            out.push_str(&message);
        }
        source = next.source();
    }
    out
}

/// Say why `profile` could not sign in, and what fixes it, with the SDK's own words after.
///
/// The remedies are the ones the AWS CLI itself gives for the same states, because a user who
/// reads one here will type it into Terminal: `aws sso login --profile X` for an SSO session
/// that is over, `aws configure --profile X` for a profile that does not exist.
///
/// A name that is not a profile name gets no command and no chain: it would be printed into
/// text the user is told to paste, and the SDK's words may quote it.
pub fn explain_credentials(profile: &str, chain: &str) -> String {
    if !is_profile_name(profile) {
        return "Dibs did not sign in with the AWS profile in Settings › Ask: its name has a \
                character an AWS profile name cannot have."
            .to_owned();
    }
    let lower = chain.to_ascii_lowercase();
    let sso = lower.contains("sso");
    let remedy = if sso
        && (lower.contains("expired")
            || lower.contains("cached sso token")
            || lower.contains("not found or invalid")
            || lower.contains("unauthorized"))
    {
        format!(
            "The AWS SSO session for profile {profile} has ended or was never started. Run \
             `aws sso login --profile {profile}` in Terminal, then ask again."
        )
    } else if lower.contains("cargo feature") || lower.contains("login_session") {
        format!(
            "AWS profile {profile} signs in with `aws login`, which Dibs cannot use yet. Name a \
             profile that uses access keys, SSO or credential_process, or add a Bedrock API key."
        )
    } else if lower.contains("external process") {
        format!("The credential_process of AWS profile {profile} failed.")
    } else if lower.contains("was not defined")
        || lower.contains("no profiles were defined")
        || lower.contains("did not contain credential")
    {
        format!(
            "AWS profile {profile} has no credentials Dibs can use. Run `aws configure \
             --profile {profile}` in Terminal, name another profile, or add a Bedrock API key."
        )
    } else if lower.contains("no credentials after") {
        format!("AWS profile {profile} did not produce credentials in time.")
    } else {
        format!("Dibs could not sign in with AWS profile {profile}.")
    };
    format!("{remedy} ({chain})")
}

// ─── SigV4 ───────────────────────────────────────────────────────────────────

/// Sign `spec` for Bedrock in `region` at `now`, adding `x-amz-date`, `authorization` and, for
/// temporary credentials, `x-amz-security-token` — the last two as secrets, so they print
/// `<redacted>` in any `Debug` and are marked sensitive on the wire (`transport.rs`).
///
/// `now` is a parameter so a test can sign the same request twice and get the same signature.
pub fn sign(
    spec: &mut HttpRequestSpec,
    credentials: &Credentials,
    region: &str,
    now: SystemTime,
) -> Result<(), String> {
    use aws_sigv4::http_request::{sign as sigv4, SignableBody, SignableRequest, SigningSettings};
    use aws_sigv4::sign::v4;

    let identity: Identity = credentials.clone().into();
    let params = v4::SigningParams::builder()
        .identity(&identity)
        .region(region)
        .name(SIGNING_NAME)
        .time(now)
        .settings(SigningSettings::default())
        .build()
        .map_err(|e| format!("could not sign the request: {e}"))?
        .into();

    let added = {
        let headers = spec.headers.iter().map(|(k, v)| (k.as_str(), v.expose()));
        let body = SignableBody::Bytes(spec.body.as_deref().unwrap_or_default());
        let request = SignableRequest::new(spec.method.as_str(), spec.url.as_str(), headers, body)
            .map_err(|e| format!("could not sign the request: {e}"))?;
        let (instructions, _signature) = sigv4(request, &params)
            .map_err(|e| format!("could not sign the request: {e}"))?
            .into_parts();
        instructions.into_parts().0
    };
    for header in added {
        let value = if header.sensitive() || carries_credential(header.name()) {
            HeaderValue::Secret(ApiKey::new(header.value()))
        } else {
            HeaderValue::Plain(header.value().to_owned())
        };
        spec.headers.push((header.name().to_owned(), value));
    }
    Ok(())
}

/// Headers whose value is a credential: the signature, a session token, an SSO access token.
fn carries_credential(name: &str) -> bool {
    ["authorization", "x-amz-security-token", "x-amz-sso_bearer_token"]
        .iter()
        .any(|secret| name.eq_ignore_ascii_case(secret))
}

// ─── The SDK's HTTP client, over `transport.rs` ──────────────────────────────

/// `aws-config`'s HTTP client: every STS and SSO call a profile needs, sent by the one transport
/// Dibs has. See the module header for why it is not the SDK's own.
#[derive(Clone)]
pub(crate) struct ThroughTransport(pub(crate) Arc<dyn HttpTransport>);

impl std::fmt::Debug for ThroughTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ThroughTransport")
    }
}

impl HttpClient for ThroughTransport {
    /// One connector for every setting: the transport already bounds connect time and silence
    /// (`transport.rs`), refuses redirects, and pools its connections.
    fn http_connector(
        &self,
        _settings: &HttpConnectorSettings,
        _components: &RuntimeComponents,
    ) -> SharedHttpConnector {
        SharedHttpConnector::new(self.clone())
    }
}

impl HttpConnector for ThroughTransport {
    fn call(&self, request: HttpRequest) -> HttpConnectorFuture {
        let transport = self.0.clone();
        HttpConnectorFuture::new(async move {
            let spec = to_spec(&request).map_err(|e| ConnectorError::other(e.into(), None))?;
            let mut response = transport
                .send_http_request(spec)
                .await
                .map_err(|e| ConnectorError::io(e.into()))?;
            let body = read_all(&mut response.body)
                .await
                .map_err(|e| ConnectorError::io(e.into()))?;
            let status = StatusCode::try_from(response.status)
                .map_err(|e| ConnectorError::other(e.into(), None))?;
            let mut answer = HttpResponse::new(status, SdkBody::from(body));
            // Carried through for the SDK: `x-amzn-errortype` names an SSO refusal and `Date`
            // corrects clock skew (`provider::HttpResponse::headers`). One it cannot hold is
            // left out rather than failing the response it came with.
            for (name, value) in response.headers {
                let _ = answer.headers_mut().try_append(name, value);
            }
            Ok(answer)
        })
    }
}

/// The SDK's request as the transport's. `host` and `content-length` are left to the client,
/// which derives the same values from the URL and the body — and a second `Content-Length` is a
/// malformed request.
fn to_spec(request: &HttpRequest) -> Result<HttpRequestSpec, String> {
    let method = match request.method() {
        "GET" => HttpMethod::Get,
        "POST" => HttpMethod::Post,
        other => return Err(format!("an AWS sign-in call used {other}, which Dibs does not send")),
    };
    let headers = request
        .headers()
        .iter()
        .filter(|(name, _)| {
            !name.eq_ignore_ascii_case("host") && !name.eq_ignore_ascii_case("content-length")
        })
        .map(|(name, value)| {
            let value = if carries_credential(name) {
                HeaderValue::Secret(ApiKey::new(value))
            } else {
                HeaderValue::Plain(value.to_owned())
            };
            (name.to_owned(), value)
        })
        .collect();
    let body = request
        .body()
        .bytes()
        .filter(|bytes| !bytes.is_empty())
        .map(<[u8]>::to_vec);
    Ok(HttpRequestSpec {
        method,
        url: request.uri().to_owned(),
        headers,
        body,
    })
}

/// A whole response body, or why it could not be read. Unlike `provider::collect_body`, a
/// broken read is an error: a truncated credentials document must not be parsed as a short one.
async fn read_all(body: &mut ByteStream) -> Result<Vec<u8>, String> {
    use futures_util::StreamExt;
    let mut out = Vec::new();
    while let Some(chunk) = body.next().await {
        out.extend_from_slice(&chunk?);
        if out.len() > MAX_SIGN_IN_BODY_BYTES {
            return Err(format!(
                "an AWS sign-in response was larger than {MAX_SIGN_IN_BODY_BYTES} bytes"
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::fake::{FakeHttpResponse, FakeTransport};

    /// Not shaped like a real AWS key — see `secrets::tests::SECRET` for why that matters.
    const ACCESS_KEY: &str = "DIBSFIXTUREACCESS";
    const SECRET_KEY: &str = "DIBS-FIXTURE-not-a-real-secret-0123456789";
    const SESSION_TOKEN: &str = "DIBS-FIXTURE-session-token";

    /// A config and a credentials file in a fresh directory, so every test has its own cache key.
    fn files(config: &str, credentials: &str) -> (tempfile::TempDir, AwsFiles) {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config");
        let credentials_path = dir.path().join("credentials");
        std::fs::write(&config_path, config).unwrap();
        std::fs::write(&credentials_path, credentials).unwrap();
        (dir, AwsFiles::at(config_path, credentials_path))
    }

    fn static_credentials(session_token: Option<&str>) -> Credentials {
        Credentials::new(
            ACCESS_KEY,
            SECRET_KEY,
            session_token.map(str::to_owned),
            None,
            "test",
        )
    }

    // ── Profile facts ────────────────────────────────────────────────────

    #[test]
    fn a_profile_is_found_in_either_file_and_its_region_read_from_the_config() {
        // `aws configure --profile primary1` writes the keys to `credentials` and the region to
        // `config`; an SSO profile lives in `config` alone; a hand-made one may be keys only.
        let (_dir, aws) = files(
            "# comment\n[default]\nregion = eu-west-1\n\n[profile primary1]\nregion=us-west-2\noutput = json\n[profile sso-only]\nsso_session = corp\n",
            "[primary1]\naws_access_key_id = X\n[keys-only]\naws_access_key_id = Y\n",
        );

        assert_eq!(
            aws.profile_facts("primary1"),
            ProfileFacts { exists: true, region: Some("us-west-2".into()) }
        );
        assert_eq!(
            aws.profile_facts("default"),
            ProfileFacts { exists: true, region: Some("eu-west-1".into()) }
        );
        assert_eq!(aws.profile_facts("sso-only"), ProfileFacts { exists: true, region: None });
        assert_eq!(aws.profile_facts("keys-only"), ProfileFacts { exists: true, region: None });
        assert_eq!(aws.profile_facts("absent"), ProfileFacts { exists: false, region: None });
    }

    #[test]
    fn a_profile_whose_name_merely_starts_like_another_is_not_it() {
        // `[profile primary1-dev]` is not `primary1`, and `[primary1]` in the *config* file is not
        // a profile at all — the AWS CLI reads only `[profile …]` and `[default]` there.
        let (_dir, aws) = files("[profile primary1-dev]\nregion = us-east-2\n[primary1]\nregion = x\n", "");
        assert!(!aws.profile_facts("primary1").exists);
        assert!(aws.profile_facts("primary1-dev").exists);
        // And `[profile default]` is the default profile too.
        let (_dir, aws) = files("[profile default]\nregion = ap-south-1\n", "");
        assert_eq!(aws.profile_facts("default").region.as_deref(), Some("ap-south-1"));
    }

    #[test]
    fn an_inline_comment_is_not_part_of_the_region() {
        // Found by the `aws_profile` fuzz target, against aws-config's own parser. The region was
        // read as `eu-west-2 # work`, which is not a Region code, so Bedrock refused a profile the
        // AWS CLI uses without complaint. A `#` or `;` after whitespace starts a comment there;
        // one inside a word does not.
        for (line, region) in [
            ("region = eu-west-2 # work", Some("eu-west-2")),
            ("region = eu-west-2 ;comment", Some("eu-west-2")),
            ("region =  ;comment", None),
            ("region = eu-west-2#not-a-comment", Some("eu-west-2#not-a-comment")),
        ] {
            let text = format!("[profile dev]\n{line}\n");
            assert_eq!(scan_config(&text, "dev"), (true, region.map(str::to_owned)), "{line}");
        }
        assert_eq!(scan_config("[profile dev] # the work account\nregion = us-east-2", "dev"), (true, Some("us-east-2".into())));
    }

    #[test]
    fn the_region_key_is_read_whatever_its_case() {
        // Found by the `aws_profile` fuzz target: the SDK lowercases every key, so `Region` is
        // the region and Dibs fell back to us-east-1 behind it.
        assert_eq!(scan_config("[profile dev]\nRegion = eu-west-2\n", "dev"), (true, Some("eu-west-2".into())));
    }

    #[test]
    fn profile_default_takes_priority_over_a_bare_default_section() {
        // Found by the `aws_profile` fuzz target. With both in the file the SDK ignores
        // `[default]` entirely, so its region is not the default profile's — wherever it sits.
        assert_eq!(scan_config("[default]\nregion = us-east-1\n[profile default]\n", "default"), (true, None));
        assert_eq!(
            scan_config("[profile default]\nregion = eu-west-1\n[default]\nregion = us-east-1\n", "default"),
            (true, Some("eu-west-1".into()))
        );
        assert_eq!(scan_config("[default]\nregion = us-east-1\n", "default"), (true, Some("us-east-1".into())));
    }

    #[test]
    fn an_indented_line_belongs_to_the_property_above_it() {
        // The SDK reads an indented line as a continuation, so this `region` is the `s3` block's
        // and the profile has none; and an indented `[profile b]` is not a section at all.
        let text = "[profile a]\ns3 =\n  region = eu-west-1\n[profile c]\nregion = us-west-2\n  [profile b]\n";
        assert_eq!(scan_config(text, "a"), (true, None));
        assert_eq!(scan_config(text, "b"), (false, None));
        // And a later region overrides an earlier one, as a later property does in the SDK's map.
        assert_eq!(scan_config("[profile a]\nregion = us-east-1\nregion = eu-west-1\n", "a"), (true, Some("eu-west-1".into())));
    }

    #[test]
    fn in_the_credentials_file_a_profile_is_a_bare_section() {
        // The SDK ignores `[profile dev]` in the credentials file, and a comment after a header
        // is still a header.
        assert!(!scan_credentials("[profile dev]\naws_access_key_id = x\n", "dev"));
        assert!(scan_credentials("[dev] # personal\naws_access_key_id = x\n", "dev"));
        assert!(scan_credentials("[ dev ]\n", "dev"));
        assert!(!scan_credentials("  [dev]\n", "dev"), "an indented header is not one");
    }

    #[test]
    fn with_no_files_every_profile_is_absent_and_nothing_fails() {
        // A Mac with no AWS CLI on it. The status line says so; nothing panics.
        assert!(!AwsFiles::none().profile_facts("default").exists);
        let dir = tempfile::tempdir().unwrap();
        let aws = AwsFiles::at(dir.path().join("nope"), dir.path().join("nope-either"));
        assert_eq!(aws.profile_facts("default"), ProfileFacts { exists: false, region: None });
    }

    #[test]
    fn only_a_region_code_can_become_part_of_a_host_name() {
        for good in ["us-east-1", "eu-central-2", "us-gov-west-1", "ap-southeast-4"] {
            assert!(is_region_code(good), "{good}");
        }
        // The one that matters is the second: it would move the request to another host.
        for bad in ["", "us", "evil.test/x", "us-east-1.evil.test", "US-EAST-1", "us east 1", "-us-1", "us-1-"] {
            assert!(!is_region_code(bad), "{bad}");
        }
    }

    // ── Signing ──────────────────────────────────────────────────────────

    fn unsigned() -> HttpRequestSpec {
        HttpRequestSpec {
            method: HttpMethod::Post,
            url: "https://bedrock-runtime.us-east-1.amazonaws.com/model/us.anthropic.claude-sonnet-5/converse-stream".into(),
            headers: vec![("content-type".into(), HeaderValue::Plain("application/json".into()))],
            body: Some(br#"{"messages":[]}"#.to_vec()),
        }
    }

    fn at_noon() -> SystemTime {
        // 2026-10-22T12:00:00Z
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_792_670_400)
    }

    #[test]
    fn a_signed_request_carries_a_sigv4_authorization_for_bedrock_in_its_region() {
        let mut spec = unsigned();
        sign(&mut spec, &static_credentials(None), "us-east-1", at_noon()).unwrap();

        let authorization = spec.header("authorization").expect("signed").expose().to_owned();
        assert!(
            authorization.starts_with(&format!(
                "AWS4-HMAC-SHA256 Credential={ACCESS_KEY}/20261022/us-east-1/bedrock/aws4_request"
            )),
            "{authorization}"
        );
        assert!(authorization.contains("SignedHeaders=content-type;host;x-amz-date"), "{authorization}");
        assert_eq!(spec.header("x-amz-date").unwrap().expose(), "20261022T120000Z");
        assert!(spec.header("x-amz-security-token").is_none(), "long-term keys have no token");
        // The secret key itself is never a header, only the signature it made.
        assert!(!format!("{:?}", spec.headers).contains(SECRET_KEY));
    }

    #[test]
    fn temporary_credentials_add_their_session_token_and_both_are_secrets() {
        // SSO, assume-role and most credential_process tools hand out temporary credentials,
        // and AWS refuses their signature without the token beside it.
        let mut spec = unsigned();
        sign(&mut spec, &static_credentials(Some(SESSION_TOKEN)), "us-east-1", at_noon()).unwrap();

        let token = spec.header("x-amz-security-token").expect("the token rides along");
        assert_eq!(token.expose(), SESSION_TOKEN);
        assert!(token.is_secret());
        assert!(spec.header("authorization").unwrap().is_secret());
        let rendered = format!("{spec:?}");
        assert!(!rendered.contains(SESSION_TOKEN) && !rendered.contains("AWS4-HMAC"), "{rendered}");
    }

    #[test]
    fn the_same_request_signed_at_the_same_moment_signs_the_same_and_the_body_is_covered() {
        // Determinism is what makes the signature testable at all; the second half is the
        // property that matters — a body changed after signing is a signature AWS refuses.
        let sign_body = |body: &[u8]| {
            let mut spec = HttpRequestSpec { body: Some(body.to_vec()), ..unsigned() };
            sign(&mut spec, &static_credentials(None), "us-east-1", at_noon()).unwrap();
            spec.header("authorization").unwrap().expose().to_owned()
        };
        assert_eq!(sign_body(b"{}"), sign_body(b"{}"));
        assert_ne!(sign_body(b"{}"), sign_body(b"{ }"));
    }

    // ── Credentials ──────────────────────────────────────────────────────

    #[tokio::test]
    async fn static_keys_in_the_credentials_file_resolve_without_any_request() {
        let (_dir, aws) = files(
            "[profile primary1]\nregion = us-east-1\n",
            &format!("[primary1]\naws_access_key_id = {ACCESS_KEY}\naws_secret_access_key = {SECRET_KEY}\n"),
        );
        let transport = Arc::new(FakeTransport::new());

        let credentials = aws.credentials("primary1", "us-east-1", transport.clone()).await.unwrap();

        assert_eq!(credentials.access_key_id(), ACCESS_KEY);
        assert_eq!(credentials.secret_access_key(), SECRET_KEY);
        assert!(transport.sent().is_empty(), "static keys need no network");
    }

    #[tokio::test]
    async fn resolved_credentials_are_reused_rather_than_resolved_on_every_ask() {
        // The chain can run a program or call STS; paying that per question is the latency
        // this cache exists to remove. And a rejection forgets them, so the next ask re-reads.
        let (_dir, aws) = files(
            "",
            &format!("[default]\naws_access_key_id = {ACCESS_KEY}\naws_secret_access_key = {SECRET_KEY}\n"),
        );
        let transport: Arc<dyn HttpTransport> = Arc::new(FakeTransport::new());

        aws.credentials("default", "us-east-1", transport.clone()).await.unwrap();
        aws.credentials("default", "us-east-1", transport.clone()).await.unwrap();
        assert_eq!(aws.resolutions(), 1);

        aws.forget_credentials("default");
        aws.credentials("default", "us-east-1", transport).await.unwrap();
        assert_eq!(aws.resolutions(), 2);
    }

    #[test]
    fn credentials_are_never_reused_into_their_last_minute() {
        let now = Instant::now();
        let wall = SystemTime::now();
        // Long-lived keys: the ceiling.
        assert_eq!(reuse_until(now, wall, None), Some(now + REUSE_FOR));
        // An SSO session with an hour left: still the ceiling.
        assert_eq!(reuse_until(now, wall, Some(wall + Duration::from_secs(3600))), Some(now + REUSE_FOR));
        // Five minutes left: four.
        assert_eq!(
            reuse_until(now, wall, Some(wall + Duration::from_secs(300))),
            Some(now + Duration::from_secs(240))
        );
        // Inside the margin, or already past: not kept at all.
        assert_eq!(reuse_until(now, wall, Some(wall + Duration::from_secs(30))), None);
        assert_eq!(reuse_until(now, wall, Some(wall - Duration::from_secs(30))), None);
    }

    #[tokio::test]
    async fn an_assume_role_profile_calls_sts_through_dibs_own_transport() {
        // The adapter's whole claim: a profile that needs a network call to produce credentials
        // makes it through `transport.rs`, signed with the source profile's keys, and reads the
        // answer back. The fake transport is what proves no second HTTP client was used — there
        // is no other way for this response to have reached the SDK.
        let (_dir, aws) = files(
            "[profile role]\nrole_arn = arn:aws:iam::123456789012:role/bedrock\nsource_profile = base\nregion = us-east-1\n",
            &format!("[base]\naws_access_key_id = {ACCESS_KEY}\naws_secret_access_key = {SECRET_KEY}\n"),
        );
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::ok([r#"<AssumeRoleResponse xmlns="https://sts.amazonaws.com/doc/2011-06-15/">
  <AssumeRoleResult>
    <Credentials>
      <AccessKeyId>DIBSFIXTUREROLEKEY</AccessKeyId>
      <SecretAccessKey>DIBS-FIXTURE-role-secret</SecretAccessKey>
      <SessionToken>DIBS-FIXTURE-role-token</SessionToken>
      <Expiration>2099-01-01T00:00:00Z</Expiration>
    </Credentials>
    <AssumedRoleUser>
      <AssumedRoleId>AROAFIXTURE:dibs</AssumedRoleId>
      <Arn>arn:aws:sts::123456789012:assumed-role/bedrock/dibs</Arn>
    </AssumedRoleUser>
  </AssumeRoleResult>
</AssumeRoleResponse>"#]));

        let credentials = aws.credentials("role", "us-east-1", transport.clone()).await.unwrap();

        assert_eq!(credentials.access_key_id(), "DIBSFIXTUREROLEKEY");
        assert_eq!(credentials.session_token(), Some("DIBS-FIXTURE-role-token"));
        let sent = transport.only_request();
        assert!(sent.url.contains("sts"), "{}", sent.url);
        assert_eq!(sent.method, HttpMethod::Post);
        let authorization = sent.header("authorization").expect("STS is called signed");
        assert!(authorization.is_secret());
        assert!(authorization.expose().contains(ACCESS_KEY), "signed with the source profile");
        assert!(sent.body_str().contains("AssumeRole"), "{}", sent.body_str());
    }

    #[tokio::test]
    async fn a_profile_that_does_not_exist_is_named_with_the_command_that_makes_it() {
        let (_dir, aws) = files("[profile other]\nregion = us-east-1\n", "");
        let err = aws
            .credentials("primary1", "us-east-1", Arc::new(FakeTransport::new()))
            .await
            .unwrap_err();
        assert!(err.contains("aws configure --profile primary1"), "{err}");
    }

    #[test]
    fn an_ended_sso_session_is_answered_with_aws_sso_login_for_that_profile() {
        // The two shapes the SDK reports it in: the token cache's own words, and the SSO
        // portal's 401 once the token it held is refused.
        for chain in [
            "an error occurred while loading credentials: the SSO token has expired and cannot be refreshed",
            "an error occurred while loading credentials: failed to load the cached SSO token",
            "an error occurred while loading credentials: service error: UnauthorizedException: Session token not found or invalid (sso)",
        ] {
            let message = explain_credentials("work", chain);
            assert!(message.contains("`aws sso login --profile work`"), "{message}");
            assert!(message.ends_with(&format!("({chain})")), "the SDK's own words survive: {message}");
        }
        // And nothing else is mistaken for one.
        let other = explain_credentials("work", "Error retrieving credentials: external process exited with code 1");
        assert!(!other.contains("sso login"), "{other}");
        assert!(other.contains("credential_process"), "{other}");
    }

    #[test]
    fn a_remedy_never_names_a_profile_aws_could_not_have() {
        // Review finding 3, at the last place a command is written: whatever reaches here, a
        // name with shell syntax in it is not pasted into "Run … in Terminal".
        let message = explain_credentials("x; rm -rf ~", "the SSO token has expired and cannot be refreshed");
        assert!(!message.contains("rm -rf") && !message.contains("aws sso login"), "{message}");
        assert!(is_profile_name("team/dev@corp:a+b%c_d.e-f"));
        for bad in ["", "x y", "x;y", "$(id)", "a`b`", "a|b", "a'b", "a\"b", "a\nb"] {
            assert!(!is_profile_name(bad), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn the_sdk_hears_the_headers_aws_answered_with() {
        // Review finding 5. The SSO portal names its refusal in `x-amzn-errortype` — the
        // difference between "an ended session, run `aws sso login`" and an unnamed error —
        // and the SDK corrects a skewed clock by `Date`. Both were dropped on the way in.
        let transport = Arc::new(FakeTransport::new());
        transport.push(
            FakeHttpResponse::error(401, r#"{"message":"Session token not found or invalid"}"#)
                .with_header("x-amzn-errortype", "UnauthorizedException")
                .with_header("date", "Thu, 22 Oct 2026 12:00:00 GMT"),
        );
        let mut request = HttpRequest::new(SdkBody::empty());
        request.set_uri("https://portal.sso.us-east-1.amazonaws.com/federation/credentials").unwrap();
        request.set_method("GET").unwrap();

        let response = ThroughTransport(transport).call(request).await.unwrap();

        assert_eq!(response.status().as_u16(), 401);
        assert_eq!(response.headers().get("x-amzn-errortype"), Some("UnauthorizedException"));
        assert_eq!(response.headers().get("date"), Some("Thu, 22 Oct 2026 12:00:00 GMT"));
    }

    // ── The SDK's client, over ours ──────────────────────────────────────

    #[test]
    fn the_sdk_request_keeps_its_headers_and_marks_its_credentials_secret() {
        let mut request = HttpRequest::new(SdkBody::from("Action=AssumeRole"));
        request.set_uri("https://sts.us-east-1.amazonaws.com/").unwrap();
        request.set_method("POST").unwrap();
        request.headers_mut().insert("authorization", "AWS4-HMAC-SHA256 sig");
        request.headers_mut().insert("x-amz-security-token", "token");
        request.headers_mut().insert("content-type", "application/x-www-form-urlencoded");
        request.headers_mut().insert("content-length", "17");
        request.headers_mut().insert("host", "sts.us-east-1.amazonaws.com");

        let spec = to_spec(&request).unwrap();

        assert_eq!(spec.method, HttpMethod::Post);
        assert_eq!(spec.url, "https://sts.us-east-1.amazonaws.com/");
        assert_eq!(spec.body_str(), "Action=AssumeRole");
        assert!(spec.header("authorization").unwrap().is_secret());
        assert!(spec.header("x-amz-security-token").unwrap().is_secret());
        assert!(!spec.header("content-type").unwrap().is_secret());
        // Left to the HTTP client, which derives the same values: two of either is malformed.
        assert!(spec.header("content-length").is_none() && spec.header("host").is_none());
    }

    /// Properties over generated files, run by every `cargo test`. The `aws_profile` fuzz target
    /// in `src-tauri/fuzz/` holds the scan to aws-config's own parser, file against file.
    mod properties {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn a_region_reads_the_same_however_the_line_is_dressed(
                region in "[a-z]{2}-[a-z]{4,9}-[1-9]",
                key in "(region|Region|REGION)",
                around in "[ \t]{0,2}",
                comment in proptest::option::of("[ \t]{1,2}[#;][ -~]{0,10}"),
            ) {
                // The SDK trims spaces and tabs, lowercases the key and cuts a comment that
                // follows whitespace; so does the scan, or Bedrock is sent somewhere else.
                let text = format!("[profile dev]\n{key}{around}={around}{region}{}\n", comment.unwrap_or_default());
                prop_assert_eq!(scan_config(&text, "dev"), (true, Some(region)), "{:?}", text);
            }
        }
    }
}
