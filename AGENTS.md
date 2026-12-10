# AGENTS.md — the contract

Dibs is a macOS clipboard manager, app launcher, notes tool and BYOK AI client on one
Rust core. Tauri v2 · Rust · React · SQLite.

**This file is the contract, not an introduction.** It exists because a codebase stays
coherent only when its invariants are written down *where they will be read* — at the root,
not in a plan nobody opens twice. If you are an agent or a new contributor, read §1 and §2
before you write anything; everything after that is reference.

---

## 0. Posture

Dibs's stance, stated once here because it decides a hundred downstream arguments and
otherwise gets re-litigated in each one.

**Pre-release, and nothing is owed compatibility.** There are no users on an old version.
Delete rather than deprecate (§1.8); do not add a version flag, a migration shim or a "just in
case" fallback without a task that asks for one. The one exception is on disk: `PRAGMA
user_version` migrations are append-only, because a *database* has already run them even
though no user has an old build.

**Latest macOS, and the modern API always.** Prefer the current framework call over the one
that still compiles. A deprecated API is a defect rather than a warning to live with. Where a
capability only exists in an old API — Carbon's `RegisterEventHotKey` is the live example,
since nothing modern registers a system-wide chord — that is a stated capability gap with the
reason written at the call site, not inertia.

**Nothing is done until it is visible and reversible.** A feature that works but cannot be
seen to work is not finished (§1.1), and one that destroys something without asking is not
shippable (§1.2). This is the posture that most distinguishes Dibs from the nearest
competitor, whose own contract is otherwise sharper than ours: it ships a fixed-delay
system-wide ⌘V with no verification and deletes a database it cannot open.

**Correctness over reach.** Where the two conflict — an unsandboxed extension host that runs
arbitrary third-party JavaScript in-process is the standing example — Dibs declines the
reach and says so in `docs/superpowers/plans/2026-09-17-dibs-parity-checklist.md` §4.

---

## 1. Non-negotiables

Nine rules. Breaking one needs an explicit task saying so, not a judgement call in the
moment. Each is here because breaking it has already cost something.

### 1.1 Never ship a control that silently does nothing

This is the first rule because it is the one Dibs keeps breaking. In one week the app
shipped: a `→` hint on rows where `→` did nothing; a hotkey field that stored a chord and
never re-registered it, so the *old* chord kept working; a refused hotkey that only reached
the log; a "Reveal in Finder" that activated Finder behind an always-on-top panel; a tour
that could not be dismissed; four search modes declared in the schema and read by nothing.

Every one looked finished. Every one was reported by a user who reasonably concluded the app
was broken.

So: **a control that cannot work must not be drawn, and a failure the user can act on must
reach the screen.** Not the log — `tracing::error!` is invisible to the person pressing the
key. `HotkeyConflictBanner.tsx` + `ipc::commands::HotkeyConflict` is the pattern: a Rust
struct carried to a banner that names the problem and offers the fix.

A hint that names a chord the selected row cannot use is worse than no hint.

### 1.2 A destructive verb asks first, and says how to undo it

`Action::destructive()` is declared by the action and turned into a confirmation by the
panel — a *property*, never a list of ids in the front end, because the list is the thing
nobody updates. `app.trash` moves a bundle to the Trash and never `remove_dir_all`s it, and
the toast says how to get it back — Put Back, from the Trash in Finder (not ⌘Z in Finder, whose
Undo does not undo what another app put in the Trash) — because a user who has just destroyed
something needs to know whether they can undo it.

Recoverable-but-annoying still counts as destructive.

### 1.3 Never read clipboard data before checking the type list

Spec §7.1. Read `Clipboard::types()`, drop concealed content, *then* read bytes. An
implementation that reads data in order to decide whether it should have is a security
defect, not a performance one. `tests/privacy.rs` is the proof and must stay green.

### 1.4 Never log a secret, persist one outside the Keychain, or send one to a webview

The webview asks Rust to make provider calls; it never holds a key. No
`#[tauri::command]` returns one — `secrets.rs` and `ai/service.rs` are built so that
returning one does not compile. `ActionContext`'s `Debug` is hand-written and prints byte
lengths rather than content, because `tracing::debug!("{ctx:?}")` is always one line away.

A clip the user marked secret is covered by the same rule: it is absent from
`preview_text`, from the search index and from every verb, including `ai.ask`.

### 1.5 Every native call goes behind a trait with a fake

`tests/architecture.rs` enforces that no `objc2`, `core_graphics`, `core_foundation` or
`tauri_nspanel` import appears outside `platform/macos/`, and no `@tauri-apps/api` import
outside `src/ipc/`. The payoff is not portability — it is that the *decisions* are testable
in CI with no permissions and no Mac.

Corollary: a fake must not accept what production refuses. `FakeBundles` duplicates the URL
scheme allowlist deliberately, because a lenient double lets a test assert a verb "works" on
input the real thing rejects.

### 1.6 Migrations are append-only

`PRAGMA user_version`, one new entry per change, and **never** an edit to a shipped one.
Users' databases have already run it; editing it desyncs the version from what the file
actually contains.

Never delete a user's data to recover from an error. Quarantine it, keep going, and say so.

### 1.7 A preference is a schema entry, never a literal in a component

Append to `settings/schema.rs`. A hardcoded default is a second source of truth that drifts
the first time the schema entry changes, and the drift surfaces as a control that does not
match its own tooltip.

If a setting cannot be honoured, remove it from the schema. A setting that lies is worse
than a setting that is absent.

### 1.8 Delete rather than deprecate

Stolen verbatim from the nearest competitor's own contract, because it is why that codebase
reads cleanly at 111k lines. There is no compatibility obligation to a pre-release app.
Dead code with a comment explaining that it is dead is worse than no code: the next reader
has to work out whether it is load-bearing.

The exception is a **deliberate, named gap**: `builtin::DEFERRED` records verbs that are not
shipped, each with the capability it needs and why. That is not deprecation, it is a
documented absence, and it is asserted by
`every_deferred_action_names_a_capability_and_a_reason`.

### 1.9 `git add` only your own paths — never `git add -A`

Several streams share this worktree and the git index is shared. `-A` captures someone
else's half-finished work into your commit, and it has already come within one command of
committing a 30 GB symlinked `target/` directory.

---

## 2. Conventions

### Comments explain *why*, and cite the cause

The house style is not "comment everything". It is: **where a decision was made, record what
would go wrong otherwise** — a reported bug in the user's own words, a spec section, a
competitor's failure, a measured number. `store/clips.rs::set_secret` and
`actions/calc.rs`'s gate list are the reference examples.

A comment restating the code is noise. A comment saying *"`ReplaceClip` destroys data in the
one application whose job is not losing it"* is why the next person does not change it back.

### Tests are behavioural claims, and their names are sentences

`marking_a_secret_pins_it_so_eviction_cannot_take_it`, not `test_set_secret_2`. Each carries
a comment saying what regression it catches. A test whose name describes the implementation
has to be rewritten when the implementation changes, which is exactly when you want it to
hold still.

**When a test fails because the behaviour was deliberately changed, rewrite its premise —
not its expectation.** If the old comment said "always offers a global action" and that turns
out to be wrong, the fix is a new sentence explaining why, not an edited number. Several
tests in this repo carry that history and are more useful for it.

Two failure modes to avoid: a test that cannot fail (assert a *relationship*, not that a
constant equals itself), and a test that encodes a gap as a requirement ("an image has no
actions" was one).

### Put the decisions in a pure module

`platform/geometry.rs`, `actions/calc.rs`, `store/latch.rs`, `surfaces/clipboard/rows.ts`,
`textMetrics.ts` are all the same shape: the *judgement* is a pure function with its own
tests, and the effectful shell is thin over it. Ordering, clamping, ranking and Escape
semantics are where irreproducible bugs accumulate.

### One number, one home

Where CSS and JavaScript both need a value, one produces the other — `textMetrics.ts` emits
custom properties, so the windowing arithmetic and the stylesheet cannot disagree. Where a
list is a list, make it a `static` table so adding an entry is one row.

### Match `event.code`, never `event.key`, for ⌥ chords

On the US macOS layout ⌥E ⌥I ⌥U ⌥N and ⌥\` are **dead keys**. WebKit hands the press to the
input method *before* the page sees it, so when the `keydown` arrives the accent is already
marked text in the focused field and the event carries `isComposing` (and `keyCode` 229).
Cancelling that keydown does not take the accent back — WebKit's own comment is *"preventing
default handling of keydown and keypress events has no effect on IM input"*. So a dead key can
be honoured as a chord (`isImeKeystroke` lets ⌥ through) but never cleanly, which is why
`hotkey.rename` is ⌥R and not ⌥N: the original shortcut left a `˜` in the search field and,
behind a blanket `isComposing` guard, did nothing else.

Related: jsdom reports a non-Apple platform, so `CmdOrCtrl` resolves to **Control** in tests.
Compare against `parseAccelerator`/`formatAccelerator` output rather than a literal, or the
test becomes a test about the runner.

### A keydown handler that acts on a bare key asks `isImeKeystroke` first

↵ ⎋ ⇥ and the arrows are how a Japanese, Chinese or Korean user works a candidate window, so
any handler that acts on one — on `document` or on a text field — begins
`if (isImeKeystroke(event)) return;` (`src/ui/ime.ts`, the rule's one home, re-exported from
`accelerator.ts`). ⌘ and ⌥ chords stay the app's mid-composition; a ⌃ chord does too unless the
input method took it (`keyCode` 229 — Kotoeri converts with ⌃J ⌃K ⌃L ⌃;). **Not
`event.isComposing`**, for two measured reasons: a blanket `isComposing` guard eats ⌥ dead-key
chords (the `˜`-instead-of-rename bug), and WebKit delivers the ↵ that accepts a candidate and
the ⎋ that dismisses one *after* `compositionend`, with `isComposing` false and `keyCode` 229 as
the only sign. Every handler in `src/` was audited for this once (roadmap step 14); the next one
should not need an audit to get it right.

### `ActionResult::Close` means the window, not the overlay

A verb that returns it has sent the user somewhere else — Finder, or an app it launched. An
implementation that only unmounted the ⌘K overlay left Dibs floating on top of the
destination, which read as the verb doing nothing.

### Research is evidence about the thing researched

`docs/research/` holds a full read of the nearest competitor. **A bug found there is evidence
about them, not about us.** Two entries in `docs/superpowers/plans/2026-09-17-dibs-polish.md`
had to be withdrawn because they were written from the competitor's defects without opening
our own files. Check the code before asserting a defect in it.

---

## 3. Where things are

| Path | Holds |
|---|---|
| `src-tauri/src/contracts.rs` | The frozen wire types (spec §5). `ts-rs` generates TypeScript from them. |
| `src-tauri/src/capture/` | The pasteboard poller, classification, the privacy gate. |
| `src-tauri/src/store/` | SQLite. `clips`, `notes`, `conversations`, `latch`, `migrations`. |
| `src-tauri/src/actions/` | The verb registry. `builtin` (clip transforms), `appverbs`, `openers`, `system`, `apps`, `calc`, `ranking`, `frecency`, `structure/` (tables read from text, HTML or an image, written as Markdown/CSV/TSV/JSON), `obsidian`. |
| `src-tauri/src/answers/` | The answer row's router: calc first, then arithmetic in words, currency, time zones, dates and weather, each a grammar with NEVER/ALWAYS corpora; a bundled GeoNames city table; `live` owns the only fetches (behind `answers.live`); `ask` is the same grammars as Ask's `calculate`/`convert`/`time_in`. |
| `src-tauri/src/ai/` | Ask: providers (Apple's on-device model among them, `apple/`), the system prompt, `tools/` (the registry, the loop's tools, retrievers), `answered` (the finished answers `paste_text` may paste), `kept` (each finished turn, kept in `store::conversations` for ⌘Y while history is on), `on_device` (Ask on by default where Apple's model answers), `presets` (the one-key verbs), `selection` (the Selection row's gated read, and a saved command's `{selection}` behind the same refusals). |
| `src-tauri/src/translate/` | ⌘⇧T on the Mac: Apple's Translation behind a seam, and when it is used instead of a model. |
| `src-tauri/src/recall/` | Take me back (`meta.sourceUrl`), find by meaning (`semantic.db`, `hybrid`), text in images (Vision OCR); `image_text` is an image's "Copy text from image" and its note or sticky (the hub's half `src/surfaces/clipboard/imageText.ts`); `ask` is Ask's `semantic_search`. |
| `src-tauri/src/vault/` | The Obsidian vault: found, indexed (`vault-index.db` in Caches), watched, written to safely; `ask` holds explicit vault attachments and `append_to_obsidian` (Ask never searches the vault by itself). |
| `src-tauri/src/platform/` | Every native call, behind a trait, with a `fake`. macOS impls in `platform/macos/`. |
| `src-tauri/swift/` | The Swift bridge: Apple frameworks with no Objective-C face (FoundationModels, Translation). `build.rs` compiles it for a macOS target only, per arch, weak-linked; Rust reaches it only through `platform/macos/native/` (`tests/architecture.rs`). |
| `src-tauri/src/shell/` | `!` commands: the process-group runner (`run.rs`, generic), the login environment, the classifier, `commands.db` (a sidecar — never `dibs.db`). |
| `src-tauri/src/stickies/` | Stickies: a note in a window of its own (`sticky-<note id>`, `?surface=sticky`), its layout in the `stickies.json` sidecar — never the note's text — reopened where it was left at launch; the AppKit half is `platform/macos/stickies.rs`, the page `src/surfaces/stickies/`. A clip's "Make a note" and "Make a sticky" are `from_clip.rs` (the hub's half `src/surfaces/stickies/fromClip.ts`). |
| `src-tauri/src/privacy/` | Every network call Dibs makes (`network.rs`, held to the source by `tests/network_calls.rs`), and the facts Settings › Privacy and `docs/privacy.md` state (`mod.rs`, `page.rs`). |
| `src-tauri/src/ipc/commands.rs` | The whole IPC surface. `lib.rs` registers it. |
| `src-tauri/src/settings/schema.rs` | Every preference, as data. |
| `src/surfaces/clipboard/` | The main window: the one mixed list, its rows, its keymap. |
| `src/surfaces/actions/` | The ⌘K verb panel. |
| `src/surfaces/ask/` | The AI surface. |
| `src/surfaces/settings/` | Settings, rendered from the schema. Plus Tour and Permissions. |
| `packages/api/src/generated/` | **Generated.** Never hand-edit; run `npm run check:contracts`. |

### Serialised paths

These are shared. Append; do not reorder, and do not restructure without saying so:
`contracts.rs` · `lib.rs` · `settings/schema.rs` · `store/migrations.rs` ·
`platform/mod.rs` · `packages/api/src/index.ts` · `src/surfaces/clipboard/rows.ts` ·
`src/surfaces/clipboard/ClipboardSurface.tsx` · `tauri.conf.json` · `Cargo.toml` ·
`package.json`.

`ClipboardSurface.tsx` and `rows.ts` are the two that concurrent streams collide on most.

### Read it before you ⁠—

Indexed by what you are about to do rather than by document name, because a list of documents
is a list nobody opens.

| Before you | Read |
|---|---|
| change what a wire type looks like | `contracts.rs`'s own docs — §5 is frozen, and `ts-rs` regenerates TypeScript from it |
| add a preference | `settings/schema.rs`, then §1.7 above and `tests/settings_coverage.rs` |
| touch capture or the privacy gate | spec §7.1, `tests/privacy.rs` |
| add a verb | `actions/builtin.rs` (transforms), `appverbs.rs` (a verb with a platform handle), `openers.rs` (one that hands a clip to the OS) |
| make a native call | `platform/mod.rs`, `platform/fake.rs`, then §1.5 |
| make a network call, or add an address to the code | `privacy/network.rs`: add the row, then rewrite `docs/privacy.md`'s blocks (`write_privacy_page`) — `tests/network_calls.rs` fails on a call or a host no row names |
| change how the list is ordered or grouped | `src/surfaces/clipboard/rows.ts` — it is pure, and its tests are the specification |
| change ranking or learning | `actions/ranking.rs`, `store/latch.rs` — and read why `LatchedTarget` carries no score |
| bind a keyboard chord | `src/surfaces/clipboard/accelerator.ts`, then the dead-key rule in §2 |
| give a kind of row in All a key of its own | `src/surfaces/clipboard/keymap/rowChords.ts` — one table; its test refuses a key twice on one row kind, and the `?` Help sheet lists it |
| style anything | `src/ui/tokens.css`, `textMetrics.ts` |
| claim a change is done | §4, all five gates |
| decide what to build next | `docs/superpowers/plans/2026-09-17-dibs-parity-checklist.md` |

### Documents, and what each is for

The public source leaves out `docs/superpowers/` and `docs/research/`; the documents below that live
there are the maintainer's.

| Document | For |
|---|---|
| `README.md` | The outside view: what Dibs is, the modes, the default chords, how to run it. The first thing a stranger reads, so a stale claim here is the most expensive kind. |
| `docs/privacy.md` | What Dibs refuses, what it cannot tell is a password, what never leaves the Mac, and every network call. Its lists are generated from the code and a test refuses a stale one; the README and the site point at it. |
| `STATUS.md` | Where the project stood on 2026-09-22 (a dated page, not 0.5.0), and — more valuable — the bugs found by *using* the app, each dated and recorded with how it hid. |
| `docs/numbers.md` | The measured numbers — memory with the web views, launch to capturing, keystroke to paint, at 100,000 clips and empty — and how to take them again. Its table and the README's are rendered from `docs/numbers/<date>.json` by `scripts/measure-app.mjs`; a number typed into either fails `measure-report.test.mjs`. |
| `docs/superpowers/HANDOFF.md` | What a fresh context needs and cannot re-derive: competitive reality, the hub's design numbers, this machine's quirks. §1 and §7 are facts as of 2026-09-22, not current ones; §2–§6 are a dated session log. Correct any of it by annotation rather than by rewriting. |
| `docs/superpowers/specs/2026-09-14-dibs-design.md` | The design. §5 frozen contracts, §7.1 privacy ordering, §15 what real users complain about. |
| `docs/research/2026-09-17-tinycast-codebase.md` | The nearest competitor, read from source, every claim `path:line`-cited. §4 is its design system with real numbers; §16 is copy/avoid. |
| `docs/research/2026-09-17-tinycast-market.md` | Counted demand evidence: what users ask for and what that maintainer refuses in writing. |
| `docs/superpowers/plans/2026-09-17-dibs-parity-checklist.md` | 500 capabilities, one row each, with status and size. The worksheet. |
| `docs/superpowers/plans/2026-09-17-dibs-parity-and-wedge.md` | Positioning, the ranking ladder, sync, notarisation. |
| `docs/superpowers/plans/2026-09-17-dibs-polish.md` | The open defects and the design-token pass. |
| `docs/superpowers/plans/2026-09-16-dibs-one-grammar.md` | Why Clips, Apps, Ask and Notes are one list with one gesture rather than four features. Read it before adding a mode. |
| `docs/superpowers/plans/2026-09-16-dibs-m4-sync.md` | Sync ("the Nest"), `LocalFolder` only. Planned, nothing built. Its load-bearing decision: every log record carries its own length and checksum, because iCloud can present a partially-uploaded file. |
| `docs/superpowers/plans/2026-09-14-dibs-p0-spike-and-harness.md` | **Historical.** The P0 spike and dev-harness plan, task-by-task with checkboxes. Landed. |
| `docs/superpowers/AGENTS.md` | **Historical.** The P0–P3 parallel-stream ownership tables. Superseded by this file for anything current. |

---

## 4. The gates

All five green before handing back. From the repo root:

```sh
cargo test -j 2 --manifest-path src-tauri/Cargo.toml
cargo clippy --all-targets -j 2 --manifest-path src-tauri/Cargo.toml -- -D warnings
npx tsc --noEmit
npx vitest run --maxWorkers=2
npm run check:contracts
```

**`-j 2` and `--maxWorkers=2` are mandatory, not stylistic.** This machine is
memory-starved and a wider build thrashes it. That constraint also caps useful
parallelism at about two concurrent Rust agents — beyond that they queue on the build lock
and go slower, not faster.

`cargo test` is also what regenerates `packages/api/src/generated/**` via `ts-rs`, which is
why `check:contracts` runs last: it diffs the generated files against git.

And one that no command checks:

**Any document your change made wrong is fixed in the same commit.** Stolen from the nearest
competitor's contract, and it is the rule that keeps a file like this one true. A plan that
still lists a defect you fixed will send the next person to fix it again — which has already
happened here, twice, in `docs/superpowers/plans/2026-09-17-dibs-polish.md`.

---

## 5. Environment facts

- Rust 1.99 · Node 24.18 · npm 11.16 · macOS 26.7.1 (Tahoe) — `sw_vers -productVersion`, not the marketing version.
- `tauri-nspanel` is pinned to rev `c9ec213` (v2.1 line). `objc2` 0.6.1 and
  `objc2-app-kit` 0.3.1 **must** match nspanel's own versions or you get two incompatible
  `NSWindow` types and a handoff that stops type-checking.
- Real-pasteboard tests need `--test-threads=1`: there is one system pasteboard, so parallel
  runs silently drop tests.
- Paste-back cannot be verified under `tauri dev` — Accessibility is granted per *code
  signature*. Use `npm run dev:signed`; `scripts/dev-bundle.sh` explains why.
- **Quit Maccy before running Dibs.** It owns ⌘⇧C, and hotkey registration is
  first-come-first-served.
- A test that opens a Finder window, moves a real window or sleeps a display is `#[ignore]`d
  with a reason and run on purpose. `reveal_activates_finder` is the pattern.
