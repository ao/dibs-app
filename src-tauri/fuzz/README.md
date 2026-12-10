# Fuzzing Dibs's parsers

A [cargo-fuzz](https://rust-fuzz.github.io/book/cargo-fuzz.html) crate for the code that reads
bytes or text Dibs did not write: AI streams, `~/.aws` files, the updater's `latest.json`,
settings files, clipboard text and images, search queries, the Nest's segments. Every target
asserts properties, not only "no panic" — round trips, idempotence, chunk-boundary independence,
agreement with the parser the app's own traffic goes through — so a wrong answer is a finding too.

It is its own workspace (`[workspace]` in `Cargo.toml`), so the app's stable build, `cargo test`
and `cargo clippy` in `src-tauri/` never see it. It needs nightly and `cargo-fuzz`, which the EC2
builder has; it links `dibs_lib`, and the five parsers that are private to their module are
reached through `src/fuzzing.rs`, compiled only under `cfg(fuzzing)` and `cfg(test)`.

## The targets

| Target | Code | Properties |
|---|---|---|
| `eventstream` | `ai::eventstream`, `ai::bedrock::BedrockParser` | messages, failure and events do not depend on the cuts; a failure is terminal; payloads ≤ 1 MiB (checksums optionally repaired) |
| `eventstream_roundtrip` | `ai::eventstream` | messages encoded from the format's table, with all ten header types, decode to themselves wherever cut |
| `ai_stream` | `SseBuffer`, `AnthropicParser`, `OpenAiParser`, `GeminiParser` | frames and events do not depend on the cuts; CRLF reads as LF |
| `json_scanner` | `provider::JsonObjectScanner` | a JSON array of awkward objects yields each object's exact text |
| `aws_profile` | `ai::aws::scan_config`, `scan_credentials` | agree with aws-config's own parser about existence and `region`, for every file the SDK accepts |
| `codec` | `actions::codec`, `classify::file_paths` | base64 and percent round trips; decode accepts only what an encoder could produce; the two percent-decoders agree |
| `json_fmt` | `actions::json_fmt` | output means the same document; format and minify are idempotent and agree; no token respelled |
| `text_transforms` | `actions::text` | split/join is the identity; sort/dedupe idempotent; reverse twice; title case keeps whitespace; identifiers keep combining marks |
| `urls` | `actions::urls::strip_tracking` | idempotent; subtractive (whole `&` segments only) |
| `color` | `classify` Color, `normalize_color`, `actions::color` | a clip classified a colour converts; swatch = converter; hex/rgb/hsl round trips |
| `classify` | `capture::classify` | no panic; Base64/Json/Color kinds are ones their verbs accept |
| `search` | `store::search::search` over an in-memory store | a clip containing the query is found by every mode; no storage errors |
| `normalize` | `store::normalize` | the index fold is idempotent; `fold ∘ for_index = fold`; bounded output |
| `iso8601` | `clips::iso8601`, `frecency::parse_iso8601` | every written instant reads back; the reader accepts only what the writer writes |
| `settings` | `Settings::load`/`set`, `WindowState::load`, the number readers | loads anything; booleans reported as booleans; readers clamp; geometry on screen |
| `updater` | tauri-plugin-updater's `RemoteRelease`, `semver` | no panic; versions are a total order consistent with equality |
| `url_safety` | `compatible::base_url_objection`/`is_local_base_url`, `redacted_url`, `is_region_code`, `profile_name_objection` | local/private only when `url` (reqwest's parser) connects locally; logs carry no userinfo or query; a Region makes only its own host; a profile name has no shell syntax |
| `redact` | `diagnostics::redact` | no value std quotes survives, in templated and in real panic messages |
| `calc` | `actions::calc::evaluate` | prompt, deterministic, never NaN/inf; long input is never a calculation |
| `answers` | `answers::route` (via `fuzzing::answers_route`, at a fixed moment) | no panic, prompt, deterministic; an answer has text and a subtitle, never NaN/inf; long input is never a question |
| `structure` | `actions::structure::table_for` (text and an HTML flavour), then `convert` and `preview` in every format | no panic, prompt, deterministic; a preview stays within its byte bound and the table's shape |
| `misc_parsers` | `df`/`mount` output, plist XML, `slug`, argv handoff | no panic; entity decoding inverts escaping; slugs are verb ids; a ready file is only ever ours |
| `sync_record` | `sync::record` | replay never over-allocates; encode → replay is the identity; prefixes may arrive; damage never invents records |
| `sync_segment` | `sync::keys::recognise`, `crypto::open_prefix`, `record::replay`, `SegmentHeader::check_placement` — the segment reader end to end | one spelling per key; a cut object opens to a plaintext prefix, replays to a record prefix and is never damage or complete; resume points only advance; a changed byte is never the whole object; another Nest's object is a wrong key and a forgery yields nothing; placement names the mismatch |
| `sync_payload` | `sync::codec::decode` — record payloads | never panics; what it cannot read is carried with its exact kind, flags and bytes; what it reads re-encodes to itself |
| `sync_lattice` | `sync::persist::decode_entry`, `crypto::RecoveryCode::parse` — a stored lattice row, a typed recovery code | never panics; a parsed row re-encodes to itself; a code round-trips through its own spelling |
| `screenshot_tiff` | `capture::rebuild::meaning`, `png_profile` | no panic, prompt, bounded (runs outside any `catch_unwind`) |
| `thumbnail` | `capture::thumbnail::data_url` | prompt and bounded; a thumbnail is a PNG data URL within budget |
| `shortcuts_list` | `shortcuts::list::parse`, `shortcuts::matching::matches` | a function; every identifier kept is a canonical UUID, every name non-blank and control-free, within bounds; the matcher stays within its caps and gives an input only after a whole name |
| `agenda` | `agenda::grammar::parse` at a fixed moment | a function of text and clock; nothing past the byte bound; a reminder's title is real and bounded, its due moment ahead of now and within reach |
| `snippet_template` | `snippets::template::parse`, `snippets::expand::expand` and `snippets::tr35` at a fixed moment | a function of its input; every span inside the body on a character boundary; a body with no placeholder pastes as written; `escape` is undone by `parse`; a blocked body is never filled in and nothing filled in passes the cap; a pattern is drawn exactly when the editor's check passes it |

Seeds for the raw-input targets are in `seeds/<target>/`, written from the fixtures the module's own
tests use (recorded streams, `scripts/lib/fixtures/latest.json`, tiny images). The structured
targets build their input with `arbitrary` and need none, except an input a run found, kept as a
seed in `arbitrary`'s bytes so every later run tries it first (`seeds/color/crash-*`).

## Running them on the EC2 builder

From a worktree (`scripts/ec2/builder.sh` uploads the tree, uncommitted files included):

```sh
# Every target, 15 minutes each, two processes each, all at once:
scripts/ec2/builder.sh run "src-tauri/fuzz/run.sh fuzz 900 2"
# Some of them:
scripts/ec2/builder.sh run "src-tauri/fuzz/run.sh fuzz 600 4 search url_safety"
# The last status line of each — executions, coverage, what was found:
scripts/ec2/builder.sh run "src-tauri/fuzz/run.sh stats"
```

`run.sh` keeps the build, the corpora, the logs and the findings in `~/dibs-fuzz/` on the host
(`DIBS_FUZZ_HOME`), never in the tree, because every upload replaces the tree. A corpus is what
lets the next run start where the last stopped. It fuzzes in libFuzzer's fork mode with crashes,
timeouts and OOMs ignored, so one finding does not end a target's run: each distinct input is kept
as `~/dibs-fuzz/artifacts/<target>/crash-*` (or `timeout-*`, `oom-*`). The build has no sanitizer
and has debug assertions and overflow checks on (`Cargo.toml`'s profile says why there).

Keep one `builder.sh run` under ~45 minutes; the fuzzing time is `-max_total_time`, per target.

## When a target finds something

```sh
# What it was: the panic message and the input.
scripts/ec2/builder.sh run "src-tauri/fuzz/run.sh repro search ~/dibs-fuzz/artifacts/search/crash-…"
# The smallest input that still fails:
scripts/ec2/builder.sh run "src-tauri/fuzz/run.sh tmin search ~/dibs-fuzz/artifacts/search/crash-…"
```

Then decide whether it is a bug in the app or in the harness — a property the code never promised
is the harness's to fix. For a real bug, fix it at the root and add a unit test next to the code
that reproduces the minimised input, named as the behaviour it pins and saying which target found
it (`store::search`'s `a_query_with_a_nul_in_it_searches_rather_than_failing` is the pattern).
Run the target again to see it stay quiet. If the property is cheap enough, add it to the module's
`mod properties` too, so `cargo test` checks it on every gate run.

## Not reachable here

The macOS-only code does not compile on Linux, so it is not fuzzed: `updates::macos` (the
`codesign` requirement parser and the update tarball's unpacking, which runs inside the plugin's
signature check), `platform::macos::*` (the pasteboard reads, `NSBundle`'s binary `Info.plist`
read, the keyboard-layout tables in `keylayout.rs`), and every AppKit call. Their decisions are in
the portable modules above wherever the code was built that way.
