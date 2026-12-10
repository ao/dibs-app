//! The manifest half of the specification suite's drift control.
//!
//! The suite lives in a sibling repository (`~/src/dibs-spec`) at the user's request, which means
//! this repo's own contract cannot reach it: `AGENTS.md` §4's last gate — *"any document your change
//! made wrong is fixed in the same commit"* — is unenforceable across a repo boundary, and this
//! project has already had to withdraw written-down claims twice for exactly that reason.
//!
//! So `spec-trace.tsv` is a committed copy of that suite's generated manifest, and this file is what
//! makes disagreement between the two a red test rather than a discovery months later. Its sibling
//! `check-specs.py` enforces the other direction (every manifest row resolves to a spec section,
//! every citation resolves to a real file and an in-range line).
//!
//! What this test can assert **today** is deliberately modest and stated as such: the manifest is
//! well-formed, its vocabularies are closed, its ids are unique and well-ordered, and the one
//! substantive clause that does not need the spec files — a capability whose criteria are written
//! must name what proves them. The clause goes fully live as pass 2 fills the scenario columns; it is
//! written now so the requirement exists before the work does, rather than after.
//!
//! Extend this rather than adding a second file (`AGENTS.md` §1.5's spirit, and the precedent of
//! `ipc_contract.rs`, which reads both sides of a seam as source text and found seven missing
//! commands the first time it ran).

use std::collections::BTreeMap;
use std::path::PathBuf;

const STATUSES: &[&str] = &["shipped", "partial", "missing", "unknown", "refused"];
const TIERS: &[&str] = &["web", "native", "unit", "lint", "os", "none"];
const DEPTHS: &[&str] = &["full", "NEEDS-DEPTH"];
/// `Size` is not restated per spec — the checklist row owns it and the manifest joins it, so this is
/// the check that the join stayed sane. An em dash is legal: six checklist rows carry no size because
/// they are properties of another row's work (authoring-rules §11.20, §11.24).
const SIZES: &[&str] = &["S", "M", "L", "S–M", "S-M", "M–L", "M-L", "—"];

/// One manifest row. Column order is fixed by the suite's own `TRACE.tsv` header.
struct Row {
    dibs_id: String,
    domain: String,
    title: String,
    size: String,
    status: String,
    tier: String,
    depth: String,
    spec_file: String,
    feature_file: String,
    scenario: String,
}

fn repo_root() -> PathBuf {
    // `CARGO_MANIFEST_DIR` is `src-tauri/`; the manifest sits beside it at the repo root.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri has a parent")
        .to_path_buf()
}

fn rows() -> Vec<Row> {
    let path = repo_root().join("spec-trace.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "spec-trace.tsv is the committed copy of the spec suite's manifest and could not be \
             read at {}: {e}. If the suite moved, this test is the thing that should fail.",
            path.display()
        )
    });

    text.lines()
        .filter(|l| !l.starts_with('#') && !l.starts_with("dibs_id") && !l.trim().is_empty())
        .map(|line| {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(
                c.len(),
                10,
                "a manifest row has 10 tab-separated columns; this one has {}: {line}",
                c.len()
            );
            Row {
                dibs_id: c[0].to_string(),
                domain: c[1].to_string(),
                title: c[2].to_string(),
                size: c[3].to_string(),
                status: c[4].to_string(),
                tier: c[5].to_string(),
                depth: c[6].to_string(),
                spec_file: c[7].to_string(),
                feature_file: c[8].to_string(),
                scenario: c[9].to_string(),
            }
        })
        .collect()
}

/// A floor, so a truncated or half-written manifest cannot pass by being empty. The suite is 550
/// capabilities when complete; this is deliberately well below that so ordinary progress does not
/// trip it, and well above zero so an empty file does.
#[test]
fn the_manifest_is_present_and_not_a_stub() {
    let rows = rows();
    assert!(
        rows.len() > 200,
        "only {} manifest rows — a truncated copy passes every other check in this file by \
         having nothing to check",
        rows.len()
    );
}

#[test]
fn every_row_uses_the_closed_vocabularies() {
    for r in rows() {
        assert!(
            STATUSES.contains(&r.status.as_str()),
            "{}: status {:?} is outside the fixed vocabulary {STATUSES:?}",
            r.dibs_id,
            r.status
        );
        assert!(
            DEPTHS.contains(&r.depth.as_str()),
            "{}: depth {:?} is not one of {DEPTHS:?}",
            r.dibs_id,
            r.depth
        );
        // The tier cell holds a comma-separated *set* in a pass-1 row, because a capability whose
        // criteria span two harnesses would otherwise lose half its truth to a single token.
        for tier in r.tier.split(',').filter(|t| !t.is_empty()) {
            assert!(
                TIERS.contains(&tier),
                "{}: tier {tier:?} is outside {TIERS:?} — a new harness needs a ruling first",
                r.dibs_id
            );
        }
        assert!(
            SIZES.contains(&r.size.as_str()),
            "{}: size {:?} is outside {SIZES:?} — the column is joined from the checklist row, so a \
             surprise here means the join broke rather than that someone typed it wrong",
            r.dibs_id,
            r.size
        );
        assert!(
            !r.title.trim().is_empty(),
            "{}: a row with no title cannot be read by anyone deciding what to build",
            r.dibs_id
        );
        assert!(
            r.spec_file.starts_with("30-capabilities/") && r.spec_file.ends_with(".md"),
            "{}: spec_file {:?} is not a path into the capability tree",
            r.dibs_id,
            r.spec_file
        );
    }
}

#[test]
fn a_capability_id_appears_once_and_matches_its_own_spec_path() {
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for r in rows() {
        if let Some(first) = seen.get(&r.dibs_id) {
            panic!(
                "{} appears twice — ids are permanent and unique (authoring-rules §4); also in {first}",
                r.dibs_id
            );
        }
        // The id in the row and the id in the filename are two places one fact is written; this is
        // the cheap check that they never drift.
        let file = r.spec_file.rsplit('/').next().unwrap_or_default();
        assert!(
            file.starts_with(&r.dibs_id),
            "{}: spec_file {:?} names a different capability",
            r.dibs_id,
            r.spec_file
        );
        assert!(
            r.spec_file.contains(&format!("/{}/", r.domain)),
            "{}: domain {:?} disagrees with its own path {:?} — the domain *is* the directory",
            r.dibs_id,
            r.domain,
            r.spec_file
        );
        seen.insert(r.dibs_id.clone(), r.spec_file.clone());
    }
}

/// Which domains have been declared ready to build. Until a domain is, a spec written at full depth
/// legitimately names its scenarios in prose rather than in the manifest (authoring-rules §11.26) —
/// so gating on this is what stops the clause below contradicting that rule, which the first version
/// of this test did.
fn ready_to_build_domains() -> Vec<String> {
    let path = repo_root().join("spec-domains.tsv");
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            (c.len() == 5 && c[2] == "ready-to-build").then(|| c[0].to_string())
        })
        .collect()
}

/// The clause that carries the weight, and the reason this file exists rather than a README.
///
/// A capability whose criteria are written has to name what proves them — but only once its domain is
/// declared ready to build. Before that, §11.26 has a full-depth spec name its scenarios in prose
/// with proposed paths, and the manifest columns stay empty. An earlier version of this test ignored
/// that and failed dozens of legitimate specs; an earlier version of the *rule* demanded a scenario
/// from every `shipped` row and made every shipped skeleton a violation. Both are the same mistake:
/// enforcing a pass-2 requirement during pass 1.
#[test]
fn a_capability_with_written_criteria_names_what_proves_it() {
    let ready = ready_to_build_domains();
    let mut offenders = Vec::new();
    for r in rows() {
        if r.depth != "full" || r.status == "refused" || r.tier == "none" {
            // A refusal has no criteria to prove (authoring-rules §11.17, §11.33).
            continue;
        }
        if !ready.contains(&r.domain) {
            continue;
        }
        if r.feature_file.trim().is_empty() || r.scenario.trim().is_empty() {
            offenders.push(format!("{} ({}, {})", r.dibs_id, r.status, r.tier));
        }
    }
    assert!(
        offenders.is_empty(),
        "{} capabilities in a ready-to-build domain are written at full depth and name nothing that proves them:\n  {}\n\
         Each needs a feature file and a scenario, or a test path and a test function name for a \
         unit/os/lint tier row.",
        offenders.len(),
        offenders.join("\n  ")
    );
}

/// Where a row *does* name a test, the test has to exist. This is the check that catches the drift
/// the suite was built to catch: a spec claiming coverage that was renamed or deleted.
#[test]
fn every_named_test_function_exists_in_this_repository() {
    let root = repo_root();
    let mut missing = Vec::new();
    for r in rows() {
        let (path, scenario) = (r.feature_file.trim(), r.scenario.trim());
        if path.is_empty() || scenario.is_empty() {
            continue;
        }
        // A path or a function marked `PROPOSED:` is where the proof *will* live (§11.40). Skipping
        // it is what keeps "we intend to prove this" from reading as "this is proved" — the check
        // found two such rows on its first run, both naming a file that does not exist.
        if path.starts_with("PROPOSED:") || scenario.starts_with("PROPOSED:") {
            continue;
        }
        // Only source-level tiers name a function in this repo; a `.feature` file is stream D's and
        // is checked by the runner, not here.
        if !(path.ends_with(".rs") || path.ends_with(".ts") || path.ends_with(".tsx")) {
            continue;
        }
        let full = root.join(path);
        match std::fs::read_to_string(&full) {
            Err(_) => missing.push(format!("{}: {path} does not exist", r.dibs_id)),
            Ok(src) => {
                if !src.contains(scenario) {
                    missing.push(format!("{}: {path} has no {scenario}", r.dibs_id));
                }
            }
        }
    }
    assert!(
        missing.is_empty(),
        "{} manifest rows name a test that is not there:\n  {}",
        missing.len(),
        missing.join("\n  ")
    );
}
