//! `~/.aws/config` and `~/.aws/credentials`, read two ways: by Dibs's own section scan
//! (`ai::aws::scan_config` / `scan_credentials`, through `dibs_lib::fuzzing`), which decides
//! whether Settings › Ask says a profile exists and which Region a Bedrock request goes to; and by
//! aws-config's profile parser, which is what actually signs the request.
//!
//! Property: for any file the SDK accepts, the two agree about whether the profile exists and what
//! its `region` is. A disagreement is a status line that says one thing while the request does
//! another — "profile found" for a profile the SDK cannot see, or a request sent to a Region the
//! AWS CLI would not use for that profile.
//!
//! The files are built from a small grammar of the shapes real config files have — and of the
//! edge cases the SDK's own `profile-parser-tests.json` enumerates — because arbitrary bytes almost
//! never spell `[profile x]`.
#![no_main]

use arbitrary::Unstructured;
use aws_runtime::env_config::file::{EnvConfigFileKind, EnvConfigFiles};
use aws_types::os_shim_internal::{Env, Fs};
use libfuzzer_sys::fuzz_target;
use dibs_lib::fuzzing::{aws_scan_config, aws_scan_credentials};

const NAMES: &[&str] = &["default", "dev", "dev-1", "a", "b.c", "x@y"];
const REGIONS: &[&str] = &["us-east-1", "eu-west-2", "ap-south-1", ""];

fn line(u: &mut Unstructured<'_>) -> arbitrary::Result<String> {
    let name = *u.choose(NAMES)?;
    let region = *u.choose(REGIONS)?;
    let pad = *u.choose(&["", " ", "  ", "\t"])?;
    Ok(match u.int_in_range(0..=19)? {
        0 => format!("[profile {name}]"),
        1 => format!("[{name}]"),
        2 => format!("[{pad}profile {name}{pad}]"),
        3 => format!("[profile{pad}{name}]"),
        4 => format!("[profile {name}] # a comment"),
        5 => format!("[sso-session {name}]"),
        6 => format!("region = {region}"),
        7 => format!("region={region}"),
        8 => format!("{pad}region = {region}"),
        9 => format!("Region = {region}"),
        10 => format!("region = {region} # a comment"),
        11 => format!("region = {region} ;comment"),
        12 => "s3 =".to_owned(),
        13 => format!("aws_access_key_id = AKIA{name}"),
        14 => "# a comment".to_owned(),
        15 => "; a comment".to_owned(),
        16 => String::new(),
        17 => format!("{pad}sub = {name}"),
        18 => format!("[PROFILE {name}]"),
        _ => u.arbitrary::<String>()?.replace('\n', " "),
    })
}

fn file(u: &mut Unstructured<'_>) -> arbitrary::Result<String> {
    let mut lines = Vec::new();
    for _ in 0..u.int_in_range(0..=10)? {
        lines.push(line(u)?);
    }
    let ending = *u.choose(&["\n", "\r\n"])?;
    Ok(lines.join(ending))
}

/// What the SDK makes of one file of `kind` for `profile`: whether it exists and its region, or
/// `None` when it refuses the file — where the two readers are allowed to differ, because the
/// request then fails with the SDK's own parse error rather than going anywhere.
///
/// Also `None` when the SDK's own answer is not stable: it merges two spellings of one section
/// (`[profile a]` and `[profile  a]`) in `HashMap` order, so which one's `region` wins changes
/// from run to run, and no reader could agree with that. Sixteen reads, because with two
/// spellings each order comes up half the time and three agreeing reads let one in eight through.
fn sdk(kind: EnvConfigFileKind, text: &str, profile: &str) -> Option<(bool, Option<String>)> {
    if spelled_twice(text, profile) {
        return None;
    }
    let first = sdk_once(kind, text, profile)?;
    (0..15).all(|_| sdk_once(kind, text, profile).as_ref() == Some(&first)).then_some(first)
}

/// Whether `profile`'s header appears in two spellings — the files the SDK reads in hash order.
/// Sixteen agreeing reads still let one in 2^15 through, and millions of executions find it.
fn spelled_twice(text: &str, profile: &str) -> bool {
    let mut spellings = std::collections::HashSet::new();
    for line in text.lines().filter(|l| l.starts_with('[')) {
        let inner = line[1..].split([']', '#', ';']).next().unwrap_or_default();
        let words: Vec<&str> = inner.split_whitespace().collect();
        if words == ["profile", profile] || (profile == "default" && words == ["default"]) {
            spellings.insert((words.len(), inner));
        }
    }
    let prefixed = spellings.iter().filter(|(n, _)| *n == 2).count();
    let bare = spellings.len() - prefixed;
    prefixed > 1 || bare > 1
}

fn sdk_once(kind: EnvConfigFileKind, text: &str, profile: &str) -> Option<(bool, Option<String>)> {
    let files = EnvConfigFiles::builder().with_contents(kind, text.to_owned()).build();
    let set = dibs_fuzz::ready(aws_config::profile::load(
        &Fs::from_slice(&[]),
        &Env::from_slice(&[]),
        &files,
        Some(profile.to_owned().into()),
    ))
    .ok()?;
    let found = set.get_profile(profile);
    // An empty `region =` is no region to both readers' callers (`bedrock::region` falls back).
    let region = found.and_then(|p| p.get("region")).filter(|r| !r.trim().is_empty());
    Some((found.is_some(), region.map(str::to_owned)))
}

fuzz_target!(|data: &[u8]| {
    let mut u = Unstructured::new(data);
    let Ok(text) = file(&mut u) else { return };
    let Ok(profile) = u.choose(NAMES) else { return };

    if let Some((exists, region)) = sdk(EnvConfigFileKind::Config, &text, profile) {
        let (dibs_exists, dibs_region) = aws_scan_config(&text, profile);
        assert_eq!(
            (dibs_exists, dibs_region.as_deref()),
            (exists, region.as_deref()),
            "the config file read differently for profile {profile:?}:\n{text}"
        );
    }
    if let Some((exists, _)) = sdk(EnvConfigFileKind::Credentials, &text, profile) {
        assert_eq!(
            aws_scan_credentials(&text, profile),
            exists,
            "the credentials file read differently for profile {profile:?}:\n{text}"
        );
    }
});
