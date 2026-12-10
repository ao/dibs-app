# Where Dibs stands

> **A dated page, not a description of 0.5.0.** Its summary describes the app as it stood on
> 2026-09-22 and was not kept up to date since. *Bugs found by actually running things* added
> entries after that, each with its own date, the last on 2026-11-04. For what 0.5.0 does, read the
> [README](README.md) and [docs/privacy.md](docs/privacy.md).

*Last updated 2026-09-22. Numbers re-measured against the tree on that date; the
previous revision was dated 2026-09-15 and had drifted by seven commits.*

**Where the work is right now.** `main` is at `f9a8c2d`, clean and in sync with
`origin/main`. The live branch is `worktree-settings-hotkey-fix` at `7ef38dc` —
`main` plus one commit, which added the root `AGENTS.md` / `CLAUDE.md` contract and
`src-tauri/tests/settings_coverage.rs`, a metatest asserting that every schema key
is read somewhere. It found three dead preferences on its first run.

Three streams are uncommitted in the working tree and about to land:

- **Corrupt-database quarantine** — `src-tauri/src/store/recovery.rs`,
  `src/surfaces/clipboard/DatabaseRecoveryBanner.tsx`, and a `database_recovery`
  command (`ipc/commands.rs:269`, registered at `lib.rs:122`).
- **FTS5 clipboard search** — `src-tauri/src/store/search.rs`, migrations 5 and 6,
  all four `clipboard.searchMode` modes (`exact`, `fuzzy`, `regex`, `mixed`), wired
  into `list_clips`.
- **The design-token pass** — `src/ui/tokens.css` and all four stylesheets.

> **History, kept for the lesson.** The 2026-09-14 autonomous session did not end,
> it was killed: macOS restarted the login session at 08:21 when an unrelated MDM
> agent leaked ~49 GiB on a 36 GiB machine and starved WindowServer past its
> watchdog. Nothing was lost — the work was uncommitted but intact, and was
> committed in five stream-aligned commits (`e7a772a`..`cfece32`) with the two
> breaks it left fixed on top.

## 0.5.1

- Stage 1 gated green except Task 3, which waits on the owner's certificate: at 65e35ab8, container dibs-gate, 2026-12-09.
- Stage 2 gated green (Task 3 still waits on the owner's certificate) at 7a30e164, container dibs-gate, 2026-12-09.
- Stage 3 gated at 502ef2d9, container dibs-gate, 2026-12-10: clippy, cargo test, tsc, vitest, contracts and licences ok; the name check, now over the whole tree, lists only `*.md` files (Stage 4's), `spec-trace.tsv` and `spec-domains.tsv` (Task 23 copies them again) and the 51 identity lines Task 3 owns, which still waits on the owner's certificate. The record of all six suites compared with `baselines/v0.5.0` and the allowlist: no regressions.

## The headline

**The gate was called passed too early, and it was wrong.** It has since been
fixed and re-verified by hand.

What the automated probe actually proved was only half the claim. It asserted
the panel was visible *and* that the frontmost application had not changed —
both of which are true of a panel that ignores the keyboard completely. And
that is exactly what shipped: `panel.rs` called `show()`
(`orderFrontRegardless`) and never made the panel the key window, so the panel
appeared and swallowed every keystroke. You could see your clipboard history
and not arrow through it.

The comment justifying it had the platform backwards — it avoided
`show_and_make_key` believing it "activates the application", when not
activating the app while still taking the keyboard is the entire purpose of the
`NonactivatingPanel` style mask the same file sets. Neither call touches
`NSApp activate`.

Two lessons, both worth more than the fix:

1. **A probe that checks "the window appeared and focus did not move" cannot
   distinguish success from a dead window.** The missing assertion — *typing
   reaches the panel* — is the one that needed a human, which the "what needs
   you" list below did ask for and nobody had done at the time. It has since been
   done, and `panel.rs:315` now calls `show_and_make_key()`.
2. **Global hotkeys were dead for the same reason: nothing tested the seam.**
   `surface_for` compared accelerator strings, and the two sides spell a chord
   differently (`CmdOrCtrl+Shift+M` stored versus `shift+super+KeyM` from the
   plugin). Registration succeeded, the keypress arrived, the lookup missed, and
   the failure was logged at *debug*. Its tests passed because they only ever
   compared stored strings with themselves.

The original claim, for reference — the automation below is still worth running,
it just proves less than it appeared to:

```bash
npm run verify:gate
# frontmost before: TextEdit
# frontmost after:  TextEdit
# app reports:      GATE_PROBE panel_visible=true
# PASS — the panel is visible and does not steal focus.
```

Both halves are required. A panel that never appeared would preserve focus
trivially and prove nothing.

## What you can do right now

```bash
npm install
npm run dev:web        # the clipboard surface, 999 fixture clips, in a browser
npm run check          # tsc + vitest + cargo test — three of the five gates
npm run verify:gate    # prove the panel still behaves. Needs your desktop
```

The other two gates — `cargo clippy --all-targets -- -D warnings` and
`npm run check:contracts` — and why `-j 2` / `--maxWorkers=2` are mandatory here,
are in [`AGENTS.md`](AGENTS.md) §4.

The maintainer's private proof captures include real output from that harness, not a mockup. Public source snapshots omit those historical images because they show the previous product name.

## Done and verified

| | |
|---|---|
| **Runtime gate** | Non-activating panel, paste-back plumbing, accessory policy (no Dock icon) |
| **Contracts** | Frozen in Rust, generated into TypeScript by `ts-rs` — the streams cannot drift |
| **Platform layer** | 8 traits (`platform/mod.rs`), macOS impls, in-memory fakes. Native code confined to `platform/macos/` by `tests/architecture.rs` |
| **Storage** | SQLite, append-only `user_version` migrations (`store/migrations.rs`'s `LATEST_VERSION` is the number — one written here goes stale with every stream that appends one), WAL (`store/mod.rs:174`), cascading deletes. FTS5 is now the search path, not an unused table. A user's delete or clear is held for `clipboard.keepDeletedForDays` (default 7) and ⌘Z puts it back — what the history would have kept had the delete never happened, and the toast names the rest and what made room — the live clips the restore displaces, erased by id and nothing else, so no ⌘Z erases a clip the history without the delete keeps (a 200-round test holds it) and a Clear undone at the byte budget comes back whole; past the window the hourly purge erases row and blobs (`store/trash.rs`, DIBS-M55). Hidden clips and eviction erase at once. Erasing *now* is the Clear sheet's "Erase everything now" (it asks twice) or Settings › Storage › Deleted items, which also shows what the window holds on disk. The byte budget is a sum: each clip carries its cost (`store/cost.rs` — files exactly, its database pages by an estimate calibrated by `examples/cost_calibration.rs`), the census keeps the live and held sums, and evicting, holding or restoring a clip moves exactly its cost — so a held clip costs the budget nothing, a Clear never evicts a live clip to pay for the window, and a copy the plan admits at its exact boundary fits once the rest is gone. A Clear killed between its chunks is finished at the next launch under its own stamp — only clips that were in its list, by rowid and by first-copy time — and the panel says so once, so one ⌘Z still puts it all back; a Clear that fails in a running app leaves nothing for the next launch to finish. A Clear and its ⌘Z hold and put back 2,000 rows a transaction, so the panel and capture go on during them, and run off the main thread. "Clear history when Dibs quits" cut short by macOS at logout is finished at the next launch, before capture starts — erasing only clips first copied by the quit — and the panel says so once; a quit the app refuses leaves nothing for the next launch to erase. Every erasure that says "gone" overwrites the text (`secure_delete`; the index's terms go row by row through FTS5 `secure-delete`, or, past a threshold of 64 rows that grows with the history (`clips::bulk_erase_threshold`), through one `optimize`, which keeps erasing 20k clips under a second) and empties the WAL. A screenshot comes as a PNG and an uncompressed TIFF of one picture, about 17 MiB of TIFF each: where AppKit rebuilds that TIFF from the PNG exactly — same pixels, colour profile and resolution, decoded and compared (`capture/rebuild.rs`; the rebuild is tagged with the PNG's own profile, and macOS's Exif "Screenshot" comment is the one thing it does not carry, which the clip says) — only the PNG is stored, and paste, off the main thread, rebuilds the TIFF into the slot the copy had it in and leaves it out, saying so on screen, if a macOS update ever makes it draw another picture; screenshots stored before are offered in Settings › Storage › Screenshots stored twice, which asks first (`store/reclaim.rs`) |
| **Settings** | Schema-driven (`settings/schema.rs` is the count — a number written here went stale twice), across 8 sections, validated, atomic writes |
| **Secrets** | Keychain-backed, `Debug` cannot leak key material |
| **IPC** | Typed event bus with names pinned by a test |
| **Shell** | Menu bar tray, window geometry stored as screen *fractions* not pixels |
| **Design system** | `List` / `Detail` / `Toast`, tokens, light + dark |
| **Dev harness** | Every surface renders in a plain browser against 999 fixtures, so frontend work needs no Rust, no permissions and no signing identity |

Measured on `worktree-settings-hotkey-fix` (`7ef38dc`) plus the three uncommitted
streams, 2026-09-22:

```
npx tsc --noEmit    0 errors
cargo test          lib 1,126 passed, 0 failed, 11 ignored
                    architecture 5 · ipc_contract 4 · privacy 16 · settings_coverage 3
npx vitest run      988 passed / 988, 49 files
```

The 11 ignored are `#[ignore]`d on purpose and each names its reason: four touch
the real system clipboard, one the login keychain, one the desktop's frontmost
app, one puts the displays to sleep, one changes the system volume, one opens a
Finder window, one moves the frontmost application's window, and one depends on
what is installed on this Mac. They need a real session, not a fix.

## The five streams, all landed

*This is the P1/P2 stream set of the 2026-09-14 session, not the current one — see
the top of this file for the three streams in flight now.*

- **Capture + privacy gate** — poller started from `setup`, privacy suite 16/16
- **Clipboard UI** — virtualization confirmed against all 999 fixtures. The old
  "21 rows in the DOM" figure is withdrawn: `fixtures.test.tsx:120-126` asserts a
  *range* (more than 5, fewer than 80), because an exact count is a test about the
  viewport height rather than about virtualization. `VirtualList.tsx:122-123`
  mounts the visible slice plus a 4-row overscan
- **Ask UI** — `ask.css` written, so the surface renders; footer no longer clipped
- **AI providers** — four providers behind one `HttpTransport` seam
- **Settings UI** — schema-driven, 8 sections, hotkey recorder working

## What the interrupted session left broken, and what it cost

Two breaks, both fixed. Worth recording because of *how* they hid:

1. **Settings** — `HotkeyRecorder` required `onMessage`; `SettingControl` never
   passed it. Not a missing message but a crash: the recorder calls
   `messageRef.current(...)` from `onClick`, so an undefined handler threw on
   the first click of any hotkey row. 1 typecheck error, 5 failing tests.
2. **AI transport** — `expect_err` bounds `T: Debug` and `HttpResponse` had
   none, so the lib test target would not compile and *none* of the 414 Rust
   tests ran. `cargo build` passes clean, because the call is behind
   `#[cfg(test)]`.

The lesson from the second one is worth keeping: **`cargo build` succeeding
tells you nothing about whether `cargo test` compiles.** Only `npm run check`
covers both.

## What needs you

Two things, neither of which an API can answer. The previous revision listed three;
two of those are now closed and one is new:

1. **Create the signing identity** (~2 min, GUI only) — **still open, and checked:
   `security find-identity -v -p codesigning` reports 0 valid identities on this
   machine.** Keychain Access → Certificate Assistant → Create a Certificate → name
   `Dibs Dev`, type *Self Signed Root*, *Code Signing*. `scripts/dev-bundle.sh:19`
   looks for exactly that name (override with `DIBS_SIGN_IDENTITY`). Until it
   exists, `npm run dev:signed` refuses to run, the Accessibility grant goes stale on
   every rebuild, and paste-back appears broken when it is not.
2. **Run the ignored Rust tests on purpose, on your desktop.** Eleven are
   `#[ignore]`d because they touch the real clipboard, the login keychain, the
   frontmost app, the displays, the volume, a Finder window or the installed
   application set. `npm run verify:gate` is in the same category — `verify-gate.sh`
   cannot run headless. None of this is a fix; it is a session.

**Closed since the last revision:**

- ~~Finish the gate by hand.~~ Done — see the headline. `panel.rs:315` now calls
  `show_and_make_key()`, and the keyboard half was confirmed by hand rather than by
  the probe, which cannot tell a working panel from a dead one.
- ~~Decide whether to run the native app against your real pasteboard.~~ Decided, by
  doing it: `~/Library/Application Support/com.ataiva.dibs/` holds a 684 KB
  `dibs.db`, a `blobs/` tree, `settings.json` and `window-state.json`. The privacy
  gate has therefore been exercised against a real pasteboard, not only against
  fakes — `tests/privacy.rs` is still 16/16.
- ~~Wire the settings surface into `src/main.tsx`.~~ Done. That file now routes four
  entries, two of which (`ask`, `actions`) are dev routes rather than windows,
  because both ship inside the hub and a fourth window would need a new `SurfaceId`,
  which spec §5 freezes.

## Seeing it without native code

```bash
npm run dev:web
# http://localhost:1420/?surface=clipboard          the hub (the default)
#                       ?surface=clipboard&mode=ask the hub, opened in Ask
#                       ?surface=settings
#                       ?surface=ask                Ask standalone — a dev route
#                       ?surface=actions            the ⌘K panel standalone — a dev route
```

No signing identity, no Accessibility grant, no access to your real clipboard —
the harness serves fixtures. The maintainer's private light and dark proof captures are output from that harness. Public source snapshots omit those historical images because they show the previous product name.

## Decisions I made without asking

Flagged so you can overrule any of them.

- **`⌘⇧M` for the clipboard hub — but that is a file on disk, not the repo.**
  `Shift+M` still appears nowhere in the source. The shipped defaults are
  `CmdOrCtrl+Shift+C` (`settings/schema.rs:99`) and `Alt+Space` (`schema.rs:108`).
  What changed since the last revision is the config dir: `~/Library/Application
  Support/com.ataiva.dibs/settings.json` now exists (written 2026-09-17) and
  overrides `hotkey.surface.clipboard` to `CmdOrCtrl+Shift+M`, because Maccy owns
  ⌘⇧C. Delete or edit that file to get the shipped default back. *The previous
  revision asserted there was no such file and that the schema defaults were what
  bound; that was true when written and is not now.* Registration is
  first-come-first-served: a refused bind is logged at error (`lib.rs:254`), launch
  continues, and the failure becomes a `HotkeyConflict` the banner shows
  (`lib.rs:415-425`).
- **Screen-capture exclusion is on by default.** A clipboard history is exactly
  the window you do not want in a screen share.
- **Window geometry lives in its own `window-state.json`**, not `settings.json` —
  it is runtime state, not a preference, so a corrupt geometry cannot take your
  real settings with it.
- **`marked` + `DOMPurify` added** for Ask. Rendering model output as HTML inside
  a webview that can call `invoke()` is a real XSS-to-native path, so sanitising
  is mandatory, not stylistic.
- **Ask AI ships off** (`ai.enabled`, default `false`). While it is off the Ask
  chord (`Alt+Space` above is the stored default, not a registration), the tray
  item, the `ai.*` verbs, the tour step and the Ask settings are absent, and
  nothing you copy is sent anywhere: `ai::build` constructs no provider, so no AI
  provider is contacted, and `AiService::require_enabled` refuses before any
  stored key is read. An
  install whose `settings.json` predates the key reads as off — including one
  that already chose a provider and model; switch it on under Settings → Ask.
- **The webviews run under a Content Security Policy** (`tauri.conf.json`;
  `src-tauri/tests/csp.rs` explains each directive and holds them). It applies
  to the signed build only: desktop `tauri dev` loads Vite directly and gets no
  policy, so verify a policy change in `./run.sh signed`, never `tauri dev`.
- **`reqwest`, `tauri-plugin-autostart`** added.
- **Dependency versions read from source, not memory:** `tauri-nspanel` pinned at
  rev `c9ec213` (the `v2.1` line; `v2` is superseded), and `objc2` 0.6.1 /
  `objc2-app-kit` 0.3.1 to match nspanel's own — mismatched majors produce two
  incompatible `NSWindow` types.

## Bugs found by actually running things

Worth recording because none would have been caught by review:

1. `global-shortcut` registered twice fails with a misleading
   `No such file or directory`.
2. Binding hotkeys before registering that plugin panics with
   `state() called before manage()`.
3. Managing `AppState` after showing a panel races the webview's first
   `get_settings`.
4. A static mock import shipped ~1 MB of test fixtures into the production
   bundle. Now gated on `import.meta.env.DEV`; bundle 225 kB.
5. `check-contracts.sh` filtered on the wrong test name and silently skipped six
   generated event payload types, so the frontend hand-wrote duplicates.
6. My own architecture lint flagged a comment that *documented the rule the lint
   enforces*.
7. Real-pasteboard tests need `--test-threads=1` — there is one system
   pasteboard, so parallel runs silently drop tests.
8. `ts-rs` resolves `export_to` relative to its own `bindings/` dir, so the first
   generation landed in `src-tauri/packages/…`.
9. Querying the frontmost app via AppleScript/System Events does not fail without
   an Automation grant — it **hangs ~120 s** then returns `-1712`. `lsappinfo`
   needs no permission and was the answer.
10. `cargo build` green does not mean `cargo test` compiles. A `#[cfg(test)]`
    call needing a trait bound the type lacked broke the lib test target, so
    all 414 tests reported nothing rather than failing.
11. A required callback prop that a caller forgets is a **crash**, not a missing
    feature, when the callee stores it in a ref and invokes it from an event
    handler — `messageRef.current is not a function` on click, with the row
    never entering the state that would have shown the problem.
12. *(2026-10-14)* The byte budget's eviction walk grouped and sorted the whole
    history to remove one clip — 1.4 s per capture at 1,000,000 clips — and no
    measurement had ever run it: the depth harness ran with both budgets off, and
    under a 999-item cap the walk never saw more than 999 rows. It only became the
    steady state once the cap defaulted to unlimited.
13. *(2026-10-14)* With the byte budget counting the database's real pages, FTS5's
    default delete — a tombstone, reclaimed at the next merge — was paid for in
    clips: at a fixed budget the history halved over 40,000 captures before a merge
    gave the space back. `secure-delete` (migration 8) fixed it; only a 40,000-capture
    run showed it, because every shorter test ended before the creep did.
14. *(2026-10-15)* Paste wrote a clip's flavours in alphabetical order of UTI, not the
    order the copy brought them: `clips::paste_sources` had no `ORDER BY`, so the primary
    key's index answered. A screenshot copied TIFF first pasted PNG first. It hid because
    the one test of a multi-flavour clip sorted the UTIs before comparing them
    (`every_enabled_flavor_present_is_stored`), so no test ever looked at the order.
15. *(2026-10-30)* The panel could not be moved: "it stays where it has opened and it can be
    resized only". Its footers and hint line were marked `data-tauri-drag-region`, bare, which
    Tauri's drag script reads as *a press on this element itself* — and every pixel of them is
    a child span or `<kbd>`. The tab strip, whose gaps did work, had been hidden since 0.2.0. It
    hid because the one test looked for the attribute, not at what Tauri does with it;
    `dragRegions.test.tsx` now runs Tauri's own walk over every screen.
16. *(2026-11-04)* Ask conversations were never saved. `store::conversations` had a reader for
    every surface — ⌘Y's `HistoryPanel`, resume, All's chat rows — and no production writer:
    `append_message` was called only from tests, while the design promised a resumable archive
    (spec §8.2) and the 0.5.0 spec (§6 item 3) records the privacy page saying they were kept. It hid because the read side was always exercised against `devBackend.ts`, whose
    `ask_send` records every question in memory, so ⌘Y was full in `npm run dev:web` and empty
    in the app; and `tests/settings_coverage.rs` passed `ai.keepConversationHistory` on comment
    mentions alone (its "generous rule"). `ai::kept` now writes each finished turn, and Settings ›
    Ask's switch says what it keeps.
17. *(2026-11-04, 0.5.0)* Settings › Permissions said "Checking…" for ever about a check that kept
    failing (TKT-075): `paste_readiness` rejected on every poll, its message reached nothing, and
    the row said "Still asking" to someone who would wait for ever. It hid behind a passing test
    that pinned the first read only (`PermissionsPane.test.tsx`, `T-03.8` #5) — right about the
    first poll, silent about the tenth. After three failures in a row a row now says Not checked,
    quietly; the first read is unchanged.
18. *(2026-11-04, 0.5.0)* The row icons and titles ignored the text-size dial (TKT-080): the slot
    was 20.8px and a title 15px at every setting, because a custom property's `var()` is resolved
    where it is declared — on `:root`, at the 13px fallback — and the dial set `--dibs-text` lower
    down. It hid in a CSS rule no test can see (jsdom applies no stylesheet), behind three comments
    and a Rust assertion that agreed with each other and with nothing on screen.
    `textSizeStyle` emits the three tokens now, and a test reads `tokens.css` for any it misses.
19. *(2026-11-04, 0.5.0)* The "By meaning" group kept a clip after it was deleted, hidden or
    cleared — a hidden one kept its text on screen until the query changed. The panel's other
    clip sources all hear `clip:*` events; this one was added later and did not, and its tests
    only ever asked what a fresh reply showed.
20. *(2026-11-04, 0.5.0)* A re-copy never corrected the app a clip came from: copied in Safari,
    copied again in Notes, the row said Safari. `bump_copy`'s doc quotes spec §7.1 step 5 ("bump
    `copyCount` and `lastCopiedAt`"), which is silent on the source, and the code followed it to
    the letter. A re-copy names its app now — except that a clip from an app kept out of sync
    keeps it when copied again in one that is neither kept out of sync nor a password manager, and
    a password manager's keeps it unless the new app is a password manager too, because sync
    refuses by the stored source and Ask by the password manager (`capture/provenance.rs`,
    `sync::local::source_kept_here`).

## Next

**P3 shipped, and "no plan document yet" was the stalest line in this file.** The
`⌘K` panel, stacks and the action registry are all in the tree:

- `src/surfaces/actions/` — `ActionsPanel.tsx`, `useStack.ts`, `stackView.ts`,
  ranking and frecency, each with its own tests
- `src-tauri/src/actions/` — the registry, assembled in `lib.rs:307-332` from **25**
  clip transforms (`builtin::TRANSFORMS`), **4** app verbs, **2** openers and **28**
  system and window verbs, plus the launcher's discovered applications alongside it
  as an `ActionSource` (`apps.rs`). `builtin::DEFERRED` (`builtin.rs:458`) records
  the verbs deliberately *not* shipped, each naming the capability it needs
- `src-tauri/src/stacks.rs` — the stack rules, driven by `hotkey.stack.mark` (⇥),
  `hotkey.stack.pasteNext` and `hotkey.stack.join`

And the plan document exists:
`docs/superpowers/plans/2026-09-17-dibs-parity-checklist.md` §3, *Ordered work
packages* — **P1 through P20**, each independently buildable, with a contention
protocol (§3.0) for the four files nearly every package touches. Two of the three
uncommitted streams are packages from it: FTS5 search is **P1**, the design-token
pass is **P8**.

Spec §9 remains the specification of what a verb *is*. The checklist is the
worksheet for what to build next, and `AGENTS.md`'s "Read it before you ⁠—" table
points at it for exactly that.
