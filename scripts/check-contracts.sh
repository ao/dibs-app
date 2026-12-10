#!/usr/bin/env bash
# Fails if anything generated from Rust is stale: the TypeScript contracts, and
# the browser harness's JSON fixtures.
#
# Rust is the source of truth (src-tauri/src/contracts.rs); `cargo test` runs
# ts-rs, which rewrites packages/api/src/generated/. If that produces a diff,
# someone changed a contract without committing the regenerated bindings — which
# would let the frontend and backend drift silently.
#
# The second half was added 2026-10-05 for the same reason, found the hard way.
# `export_settings_schema_fixture` and `export_action_catalog_fixture`
# (src-tauri/src/ipc/commands.rs) WRITE src/fixtures/settings-schema.json and
# src/fixtures/actions.json and never compare them, so a stale committed fixture
# failed no gate at all — while four vitest files and features/_support/world.ts
# read them as truth. The failure is silent in the worst direction: the browser
# tier goes green against a schema the binary stopped shipping. Same mechanism as
# the contracts above, so the same script.
set -euo pipefail

cd "$(dirname "$0")/.."

echo "==> regenerating contracts"
# `export_bindings` rather than `contracts`: ts-rs names every generated export
# test `export_bindings_<type>`, and those live in whichever module declares the
# type — ipc::events exports payload types too. Filtering on the module name
# silently skipped them, which produced a frontend importing types that were
# never written.
(cd src-tauri && cargo test export_bindings --quiet)

if ! git diff --quiet -- packages/api/src/generated/; then
  echo
  echo "ERROR: generated contracts are stale. Commit the regenerated files:" >&2
  git --no-pager diff --stat -- packages/api/src/generated/ >&2
  exit 1
fi

if [ -n "$(git ls-files --others --exclude-standard packages/api/src/generated/)" ]; then
  echo
  echo "ERROR: new generated contracts are untracked. Add them:" >&2
  git ls-files --others --exclude-standard packages/api/src/generated/ >&2
  exit 1
fi

echo "==> regenerating the harness fixtures"
# Named individually rather than by a shared prefix: `cargo test export_` would
# also match every ts-rs `export_bindings_*` test, and a filter that silently
# matches more than it says is how the contracts filter above went wrong once.
#
# Two invocations and not one: `cargo test a b` is `error: unexpected argument`,
# because cargo takes a single TESTNAME and passes only what follows `--` to
# libtest. Measured, not assumed — and the failure is the dangerous kind, since
# cargo exits non-zero with a usage message that reads nothing like a test
# failure.
(cd src-tauri && cargo test export_settings_schema_fixture --quiet)
(cd src-tauri && cargo test export_action_catalog_fixture --quiet)
(cd src-tauri && cargo test export_privacy_facts_fixture --quiet)

GENERATED_FIXTURES=(src/fixtures/settings-schema.json src/fixtures/actions.json src/fixtures/privacy-facts.json)

# What this catches, measured both ways rather than assumed, because the two
# cases differ and only one of them is a defect:
#
#   * Rust changed, fixture not committed  -> CAUGHT. Control: renaming one
#     label in src-tauri/src/settings/schema.rs makes this exit 1 with
#     `src/fixtures/settings-schema.json | 2 +-`.
#   * fixture hand-edited in the working tree -> NOT caught, and that is
#     correct: regeneration above overwrites the edit first, so the diff against
#     git is clean and the tree is left right. Self-healing, not silent.
#
# So the claim this check earns is "the committed fixture is what today's Rust
# produces" — not "nobody has touched the fixture". Say the narrow thing.

if ! git diff --quiet -- "${GENERATED_FIXTURES[@]}"; then
  echo
  echo "ERROR: generated harness fixtures are stale. Commit the regenerated files:" >&2
  git --no-pager diff --stat -- "${GENERATED_FIXTURES[@]}" >&2
  echo >&2
  echo "They are written by export_settings_schema_fixture and" >&2
  echo "export_action_catalog_fixture in src-tauri/src/ipc/commands.rs, and" >&2
  echo "export_privacy_facts_fixture in src-tauri/src/privacy/mod.rs, and read by" >&2
  echo "src/surfaces/settings/*.test.* and features/_support/world.ts." >&2
  exit 1
fi

echo "contracts and fixtures up to date"
