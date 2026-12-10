# A container harness for the Nest sync design

> ## UPDATED 2026-10-08: THE ENGINE EXISTS, AND MOST OF THIS HARNESS NOW POINTS AT IT
>
> Everything below the horizontal rule was written when `src-tauri/src/sync/` did not exist. It now
> does — ten files, 172 unit tests and 11 integration tests — so the paragraphs that open this
> README with *"Dibs has no sync"* and *"`age` is not a dependency"* are **stale rather than
> wrong**: they were true when they were measured and the probes that produced them now answer
> differently. They are kept because the eight experiments below are still described against the
> model, and rewriting the history would make the model's own findings unreadable.
>
> **What to run now, and what it tests:**
>
> | Script | Tests | Needs | Takes |
> |---|---|---|---|
> | **`./real-engine-on-linux.sh`** | **the real `src-tauri/src/sync/**`** | Docker + network (first build) | ~40 s |
> | `./run.sh` | the `model/`, i.e. the design | Docker only, offline | ~25 s |
> | `./verify-real-crate-on-linux.sh` | the whole `src-tauri` crate | Docker + 11 apt packages | minutes |
>
> ### What moved from the model to the real engine
>
> | Property | Was | Is now |
> |---|---|---|
> | record framing, CRC, truncated tail | `model/src/framing.rs` | `src/sync/record.rs` — and the real `age` crate, which corrected the model: `age` cannot distinguish a mid-chunk truncation from a flipped byte, where the model's `NoFinalChunk`/`BadTag` split was more optimistic than reality |
> | the merge joins | `model/src/merge.rs` | `src/sync/merge.rs`. **Do not read the model's merge as current**: it predates the five-stamp amendment, sums `copy_count` over records rather than per `(device, incarnation)`, takes capture fields whole-record (the privacy regression `DIBS-M62` criterion 5 replaced), and resolves `pin_alias` per clip rather than per letter |
> | the key namespace and the six-digit counter | `model/src/nest.rs` | `src/sync/keys.rs` |
> | `link(2)` versus `rename(2)` | **unmeasured** — there was no `link`, `hard_link`, `O_EXCL` or `create_new` anywhere in `model/src/fsprobe.rs` | `src/sync/backend/local_folder.rs`, and the container lane's *"a cloned Mac cannot destroy the original's sealed segment"* step drives it through two real processes |
> | the device registry | one shared `devices.json` | `src/sync/devices.rs`, one file per device, read as a union over single-author files |
> | the device id | not modelled | `src/sync/devices.rs` — a derived digest, with the Migration-Assistant test |
> | the encryption | *"WHAT IS NOT REAL HERE: the cryptography"* (`model/src/chunk.rs`) | `src/sync/crypto.rs`, real `age` 0.12.1 |
>
> ### What is still modelled, or still not covered at all
>
> * **The eight experiments in `run.sh` still run against `model/`.** They measure the *design* —
>   publication ordering, the lost-write shape of a shared registry file, filesystem behaviour — and
>   several of them are about alternatives that were rejected, so pointing them at the engine would
>   test code that deliberately does not implement them.
> * **`link(2)` inside `com.apple.CloudDocs` remains unmeasured.** `DIBS-M58` criterion 6 depends on
>   it. `std::fs::hard_link` fails `AlreadyExists` on an ordinary APFS volume and on the container's
>   overlay filesystem — both measured — but whether the iCloud daemon honours it is open, and no
>   container can answer it. iCloud Drive is not enabled on the machine this was written on.
> * **The payload codec does not exist.** `record.rs` stops at `payload: Vec<u8>` and `merge.rs`
>   starts at typed values; nothing converts one into the other. The container driver carries a
>   deliberately crude stand-in (`record_for` in `tests/sync_two_device_container.rs`) so the
>   scenario can run, and it is in a test driver precisely so nobody mistakes it for the codec.
> * **Still no publishing of blobs, no compaction, no snapshots, no recovery phrase, no segment
>   signatures.** The last two need crates that are not dependencies.
> * **`DIBS-M57` criterion 7 is still unsatisfiable**, now measured through real `age` rather than
>   through the model: five ordinary clips are ~5.4 KB, inside one 64 KiB chunk, and a 60% cut
>   recovers zero records — the one answer the criterion forbids. Asserted as a test
>   (`a_small_segment_recovers_nothing_from_a_sixty_percent_cut_which_the_criterion_forbids`) so the
>   finding cannot rot.
> * **One property this lane cannot have that the model's lane does:** `real-engine-on-linux.sh`
>   needs **network access** for its first image build. The model has zero dependencies and builds
>   `--offline`; the engine depends on `age`, `sha2`, `hex`, `uuid`, `serde`, `serde_json`,
>   `thiserror` and `tempfile`. It also does not pass `--locked`, because the manifest is generated
>   — so a green run is a statement about the semver ranges `src-tauri/Cargo.toml` declares, not
>   about the exact versions the app's `Cargo.lock` pins.
>
> ### The number that matters
>
> **183 tests pass on Linux: 172 unit, 11 integration — the same counts as on macOS.** With no
> webkit, no GTK, no AppKit, no apt packages and no Mac. That is the portability claim measured
> rather than asserted, and it is why the lane also runs three probes: one that fails if anything
> under `src/sync/` imports `tauri`, `objc2`, `core_graphics`, `core_foundation`, `keyring`, `tokio`
> or `reqwest`; one that fails on a `cfg(target_os)`, `cfg(windows)` or `cfg(unix)`; and one that is
> `DIBS-M66` criterion 6's purity lint, which has nowhere else to live because
> `src-tauri/tests/architecture.rs` is orchestrator-owned. The purity probe walks `src/sync/`
> excluding `src/sync/backend/` and is deliberately stricter than the criterion, which names five
> symbols and catches none of this module's real impure edges — it adds `OsRng`, `rand::`,
> `now_v7`, `std::process` and `keyring`, and carries a positive control proving it can still see
> `std::fs` behind the seam.
>
> ### Two ways this lane has lied, both now closed
>
> Recorded because both were green-verdict defects rather than test failures, which is the class
> this harness exists to catch and the class it was itself producing.
>
> 1. **It printed `ALL GREEN` over a `docker build` that had FAILED.** The guard was
>    `if ! docker image inspect "$IMAGE"` — which asks whether an image *of that name* exists, and
>    after any earlier successful run the answer is yes permanently, because a failed build leaves
>    the old tag untouched. So when `cargo clippy` failed inside the build with exit 101, the script
>    walked past it, ran every scenario against the **previous** image, and declared the run green.
>    It now checks `docker build`'s exit status.
> 2. **It restated a cached layer's result as a fresh measurement.** A cached layer's output is not
>    in the current build's log, so the `test result:` grep found nothing and the green sentence
>    printed anyway. The counts are now always taken by re-running the suite and clippy from the
>    built image — and then **compared against a census of `#[test]` attributes in the context that
>    was just copied**, so a stale tag or a wrong cache key shows up as a count mismatch instead of
>    as a sentence. That comparison is what caught defect 1: the build log said 172 and the runtime
>    run said 169, and two numbers that have to be equal were not.

---

**This is not a test of Dibs's sync. Dibs has no sync.** All 21 specs in the spec repo's
`30-capabilities/sync/` carry `Status | missing`, and `src-tauri/src/sync/` does not exist — the
probe is `ls -d src-tauri/src/sync` → *No such file or directory*, with `ls -d src-tauri/src/store`
as its positive control. `age` is not a dependency: `grep -n '^age' src-tauri/Cargo.toml` returns
nothing, while `^sha2` hits `:32`.

What this directory contains is an **executable model** of the design in those specs, plus the
containers that run two and three "devices" against it over one shared volume. It exists to answer
one question — *can the two-device merge story be tested without a GUI?* — and the answer it
produces is **yes, for almost all of it**, with a precisely bounded remainder listed under
[What this harness cannot prove](#what-this-harness-cannot-prove).

Because there is nothing to test yet, what is being proved is the **test approach**. A green run
means these cases are reachable, cheap and automatable in CI. It does not mean sync works.

---

## Run it

```bash
./experiments/sync-container/run.sh              # all eight experiments
./experiments/sync-container/run.sh converge     # just the diverge-and-converge one
./experiments/sync-container/run.sh registry     # just the lost-write measurement
```

Requires Docker only. No rustup, no Xcode, no macOS. The image build takes about 4 s — the model has
**zero dependencies**, so there is no crates.io fetch and no apt install — and the eight experiments
then take **25 s wall**, measured over three consecutive runs on this machine. That number is the
argument: this belongs in CI on every push, not in a nightly.

A five-line declarative version of experiment 1 is in `docker-compose.yml`:

```bash
docker compose -f experiments/sync-container/docker-compose.yml up --build --abort-on-container-exit
```

Compose cannot express a process that is paused, killed, or finishes writing later, so the phases
that need those are driven by `run.sh` with `docker run`, `docker kill` and rename ordering.

**The repository is mounted read-only (`-v $REPO:/repo:ro`) in every container**, and the harness
proves it rather than claiming it: `dibs-sync-model provenance` tries to write into the mount and
prints the `EROFS` it gets back, beside a byte count, line count and CRC-32 of the plan and design
documents it was measured against.

### The separate, slower job

```bash
./experiments/sync-container/verify-real-crate-on-linux.sh
```

That one builds the **real** `src-tauri` crate on Linux and runs its whole Rust gate, to establish
that the container lane could host the real `src-tauri/src/sync/*` tests when they exist. It needs
eleven apt packages and several minutes. It is deliberately not part of `run.sh`.

**Measured on 2026-10-08 at app repo `6a51157`:** `cargo check --locked --lib -j 2` finished in
**2 m 26 s** with 3 warnings and 0 errors, and `cargo test --locked -j 2 --no-fail-fast` returned
**1172 + 8 + 7 + 28 + 10 + 4 + 5 + 1 = 1235 passed, 0 failed, 3 ignored** across the lib, all six
integration binaries and the doc-test. So the answer on crate extraction is: **do not extract one.**
The whole gate already runs on Linux, so a separate `dibs-sync` crate would buy no testability,
and it would rewrite the `PROPOSED:src-tauri/src/sync/*` test paths in all 21 specs plus their TRACE
rows. Keep `src-tauri/src/sync/` exactly where the specs put it.

One asymmetry to plan around, and it is why `run.sh` does not pretend to be that lane: `cargo test`
goes green on Linux with the two stream-owned attributes above, but `cargo clippy --all-targets -- -D warnings`
additionally needs three cfg-conditional edits in `src-tauri/src/lib.rs` (`:26` and `:27` unused
imports, `:134` an unused `window_state` whose only consumer is inside the `cfg(target_os = "macos")`
block at `:137-138`). That file is orchestrator-owned, so those three are **flagged here and not
made**. Ship the test lane first. Three things in it
were measured the hard way and are documented in its header: a `:ro` mount **cannot** be built in
(`tauri-build` writes its permission manifest into the source tree, so the build fails with
*Read-only file system (os error 30)* — the repo-safe method is `:ro` plus `tar | tar` into a
container-local directory); the **whole** repo is needed, not just `src-tauri`, because
`src-tauri/tests/ipc_contract.rs:37` reads `src/ipc/mock.ts`; and it must run as a **non-root** user,
because `store::recovery::tests::a_read_only_directory_produces_an_error_rather_than_a_silent_empty_store`
chmods a directory to `0o500` and root bypasses that.

---

## What is here

| Path | What it is |
|---|---|
| `model/src/framing.rs` | `DIBS-M57`'s record framing: 8-byte file header, 10-byte record header, CRC-32 over the length **and** the payload, a reader that stops at the first record that does not verify and never resynchronises |
| `model/src/chunk.rs` | a stand-in for `age`'s STREAM chunking — the 64 KiB chunk size and the all-or-nothing-per-chunk property, and nothing else. **No cipher.** |
| `model/src/record.rs` | record bodies, and the record **identity** `(device_id, segment, ordinal)` that `DIBS-M62` criterion 3's idempotence depends on by name and that `DIBS-M56` does not define |
| `model/src/merge.rs` | the merge rules as a pure function over a record set, plus `DIBS-M64`'s horizon with an injected `now` |
| `model/src/nest.rs` | keys, the writable-prefix guard, write-then-rename publish, blob write-once, the filename-shape allowlist, and the reader |
| `model/src/scenario.rs` | the three device scripts and the observer that asserts |
| `model/src/fsprobe.rs` | the filesystem probes: rename atomicity, mid-append reads, SIGKILL, case sensitivity, reordered visibility, and the registry race |
| `Dockerfile` | `rust:1.90-slim-bookworm`, no apt packages; **the image build runs the model's unit tier**, so no experiment can run against a model that already fails |
| `run.sh` | the harness |
| `verify-real-crate-on-linux.sh` | the slow job described above |

`rust:1.90` is a deliberate pin: `src-tauri/Cargo.toml` declares `rust-version = "1.82"` and this
host's Homebrew toolchain is 1.96.0, so the container is **closer** to the declared MSRV than the
host is.

---

## The eight experiments, and what each one measured

Measured on 2026-10-08, Docker server 29.4.0, `linux/arm64` (OrbStack), against app repo `6a51157`.

**0. The unit tier, inside the image build.** 48 assertions, 0 failures. They encode the acceptance
criteria below one-for-one, by name, so a criterion that stops holding fails a test rather than a
discussion.

**1. Diverge and converge.** Device A and device B write **concurrently**, each into its own
`devices/<id>/` prefix, neither having seen the other. A third container, which wrote nothing,
reads the whole Nest and asserts — which is the plan's own requirement
(`docs/superpowers/plans/2026-09-16-dibs-m4-sync.md:688-689`) and the M0 lesson at `:53-57`.
28 assertions pass in phase 1 and 35 in phase 2, including all four of the gate assertions the plan
carried at the time (`:25-30`). **Citations into that plan were re-resolved twice on 2026-10-08**, the
second time because the first re-resolution was itself overtaken within the day: the plan was amended
against this harness's own experiment 7, and then amended again to repair four defects a verification
pass found in that amendment. It is now **759 lines**, not the 692 the first re-resolution recorded, and
the task-list citation moved with it — `:621-622` is now a paragraph about `NSFileVersion`, which is the
on-topic-but-wrong failure mode this directory's own README keeps warning about. Its gate has a
**fifth** assertion (`:31-32`, registry completeness) which is experiment 7's finding written back as
a gate requirement. Nothing measured here changed; only the line numbers and the gate's length. The
cases:

| The brief's case | What happened |
|---|---|
| the same clip renamed on both | the higher Lamport stamp won (`laptop name` at 7 beat `desktop name` at 5) **and the losing name was reported**, not silently dropped |
| pinned on one, deleted on the other | delete later → clip absent, tombstone retained. Pin later (stamp 9 against a tombstone at 7) → **no spec rule exists**; the model drops the edit and says so in those words |
| identical bytes copied on both | one row, `copy_count` 5 = 3 + 2, `clips.id` `aaa-both` (the lexicographically smaller), `first_copied_at` the min and `last_copied_at` the max, both flavour sets present |
| a half-written file read by the other device | device A left 60% of a record on disk. The observer read **14 whole records** and reported *a record at byte 2644 declares 341 and 200 are here* as **not arrived yet**, not as damage. In phase 2 the rest arrived and the same segment read 15 records, clean |
| a device that rejoins stale | device C joined in phase 2 with stamps from a month earlier. Its re-offered insert for a hash A had deleted at stamp 7 **stayed deleted**; its own clip arrived; a second pull returned **0** records and changed nothing |

Also measured in the same run: `DIBS-M66`'s three laws over records that really came off a shared
filesystem (commutative, associative via a partial pull and via an interleaved read, idempotent over
a re-presented file) **with criterion 5's positive control** — one `copy_count` changed by one must
come back unequal, or the other four mean nothing; two clips converging onto the chord `t` and the
collision being reported (`DIBS-M65` OQ4); a secret clip's record carrying **0** bytes of flavours and
a preview equal to the clip's name (`DIBS-496` criterion 6); a record of kind 42 being **carried and
reported** rather than dropped (`DIBS-M57` criterion 6); a blob offered twice with the same bytes
being skipped and with **different** bytes being refused (`DIBS-M56` criterion 3), from two separate
processes.

**2. Is `rename(2)` atomic on the shared volume?** Yes, as another process sees it. A watcher in a
second container polled the directory 4.6 million times over ten seconds while a 4 MiB object was
published: **21 sightings of the final name, all at exactly 4,194,304 bytes, 0 short sightings** —
and the paired positive control, *the watcher saw the temporary file grow to 4,194,304 bytes while
watching*, without which a clean result would prove only that the watcher was asleep.

**3. What a reader sees mid-append.** Three successive observations from the reading container:
`(44 bytes, 1 whole record, clean)` → `(62 bytes, 1 whole record, short by 18)` →
`(80 bytes, 2 whole records, clean)`. Nothing was ever reported as damage. This is `DIBS-496`
criterion 9 through a real filesystem.

**4. `SIGKILL` mid-publish.** The writer was killed 2 s into a publish. Afterwards: the target name
**absent**, exactly **1** temporary file remaining at 13,828,096 bytes (non-zero, which is what
proves the bytes really went there), and a reader returning the **same 8 records** it returned before
the killed publish began. `DIBS-M58` criteria 4 and 5 in one run.

**5. Case sensitivity — and this is the one filesystem property a container gets *wrong*.**
In the container: two names differing only in case are **two objects** (`AA.age` and `aa.age`, and
`AA.age` still holds `upper`). On this macOS host, same probe, outside any container: **one object**,
and `AA.age` holds `lower` — the first write's bytes are **gone, with no error**. A Nest lives on the
user's APFS volume, which is case-insensitive by default, and CI runs on a case-sensitive one. So a
lowercase-only rule for device ids and blob names has to be a **lint over the source**, because no
container run will ever fail on it.

**6. Reordered visibility between files.** The plan names reordered visibility as normal daemon
behaviour (`:41-45`), and this is the one such behaviour a container reproduces exactly, because
"segment 3 appears before segment 1" is just a rename order. Published 3, then 1, then 2. A resume
point held **per segment** read all 6 records. A resume point held as a **high-water segment number**
read **2 of 6 and will never read the rest.** `DIBS-M67`'s four criteria are all about record
positions *inside* one log and none of them says which shape the resume point has.

**7. The one object two devices write.** `DIBS-M56` criterion 5 marks `meta/` as the one writable
prefix on which a second writer is possible, and `DIBS-M69:50-51` calls `meta/devices.json.age` *"the
one shared-write path in the whole design"*. Two devices, 8 registrations each, 16 expected, one
volume per shape:

| Shape | Result over three runs (the race makes it vary; the direction does not) |
|---|---|
| naive read-modify-write | **15, 14, 14 survived of 16** — 1 to 2 registrations overwritten by the other device, every run |
| compare-and-publish (`DIBS-M69`'s PROPOSED mitigation, bounded at 3 attempts) | **14, 15, 15 survived** — it narrows the window and does not close it, *and its 3-attempt bound turns a race into a silent give-up*: `gave_up=1` in all three runs, which is a device that simply never registered |
| one file per device (`meta/devices/<id>.age`) | **16 of 16, all three runs.** Nothing to compare, nothing to lose |

So: **compare-and-publish was not better than the naive version here.** It traded one failure mode
for another — fewer clobbered writes, plus a device that gave up and is absent from the registry with
nothing reported anywhere, and `DIBS-M72`'s eight status variants have no variant for *"a device
registration was discarded"*. The shape that cannot lose is the one that has no shared object:
replace `meta/devices.json.age` with `meta/devices/<uuid>.age`, one file per device, merged on read
as a union, and express revocation as a signed tombstone record in the revoking device's own log
rather than as a rewrite of a shared file. That makes `DIBS-M56`'s "exactly one writer" true without
an asterisk, and it is the single highest-value change this harness found.

**Adopted 2026-10-08.** This is no longer a recommendation. `docs/superpowers/specs/2026-09-14-dibs-design.md`
§16.1 now carries `meta/devices/<uuid>.age` in its layout, a writer census, and revocation as a signed
record in the revoking device's own log; §16.3 moves the rotated content key to
`devices/<revoker>/keys-NNNNNN.age` wrapped to the survivor set. The M4 plan carries the same under
"The device registry is one file per device". The **model in this directory still implements the old
shape on purpose** — `nest.rs` and `fsprobe.rs` are what produced the measurement above, and
rewriting them would delete the evidence. So `nest.rs:8`'s *"the one mutable object in the Nest"* and
`fsprobe.rs:276-298` describe what was measured, not what the design now says. Do not copy the shape
out of here.

**8. What `age`'s 64 KiB chunk does to `DIBS-M57` criterion 7.** The criterion asks for *"an encrypted
segment holding 5 records, truncated at 60% of its byte length"* to return *"at least 1 record"*.
Measured: 5 records are 1,058 plaintext bytes, which is **one chunk**, so a 60% cut recovers **0
plaintext bytes and 0 records** — the one answer the criterion forbids. The same probe over 900
records (279,008 bytes, five chunks) recovers 131,072 bytes and **422 records**. The criterion is
satisfiable only above the chunk size, so it has to name a segment larger than 64 KiB, and
`DIBS-M59`'s segment-roll rule has to roll at a multiple of it, or the truncated-tail property is
decorative for ordinary clipboard traffic.

---

## The spec criteria this model encodes

Each is a test function named after the criterion it encodes. `cargo test` inside the image, or
`cd model && cargo test`.

| Criterion | Test |
|---|---|
| `DIBS-M56` 1, 2, 3, 4, 5, 7 | `nest::tests::m56_c1_…`, `…c2_…`, `…c3_…`, `…c4_…`, `…c5_…`, `…c7_…` |
| `DIBS-M57` 1, 2, 3, 4, 5, 6 | `framing::tests::m57_c1_…` … `m57_c6_…` |
| `DIBS-M57` 7 | `chunk::tests::criterion_7_is_unsatisfiable_for_five_small_records_in_one_chunk` and `…holds_once_the_segment_spans_more_than_one_chunk` |
| `DIBS-M58` 1 | `nest::tests::m58_c1_the_temporary_name_is_per_device_and_in_the_targets_own_directory` |
| `DIBS-M58` 3, 4, 5 | experiments 2 and 4 (`os` tier, two and three containers) |
| `DIBS-M62` 1, 2, 3, 4, 5 | `merge::tests::m62_c1_…` … `m62_c5_…` |
| `DIBS-M63` 1, 2, 3, 4 | `merge::tests::m63_c1_…` … `m63_c4_…` |
| `DIBS-M64` 1, 2, 3, 4 | `merge::tests::m64_the_horizon_is_an_age_bound_and_zero_means_unlimited`, `m64_c2_a_pruned_tombstone_lets_the_clip_back` |
| `DIBS-M65` 1, 2, 3, 4 | `merge::tests::m65_c1_…` … `m65_c4_…` |
| `DIBS-M66` 1, 2, 3, 4, 5 | `merge::tests::m66_c1_c2_c3_…`, `m66_c5_…`, and experiment 1 over real files |
| `DIBS-M67` 1 | experiment 1 phase 2 (`M67.1` assertions) |
| `DIBS-496` 1, 2, 6, 8, 9 | `framing::tests::mag496_c1_…`, `…c2_…`; experiment 1 |

Not encoded, and deliberately: `DIBS-M57` criterion 8, `DIBS-M56` criterion 6 and `DIBS-M66` criterion 6
are `lint` criteria over the **app's** sources, which do not exist yet — a lint over this model would
assert something about the model. `DIBS-M62` criterion 6 (latch retargeting) is a `store` test against
a real SQLite connection and belongs in `src-tauri`, not here. `DIBS-M68`/`M70`/`M74`/`M497` need a
Keychain, two Macs, a desktop session and a phone.

---

## Where the model decided something the specs do not

Four places. Each is marked in the source and each is a decision somebody has to make before
`merge.rs` is written.

1. **A seal trailer** (`framing.rs`). An 8-byte `MGSEALED` marker appended when a device rolls a
   segment. It exists because of a proof, not a preference: `framing::tests::two_criteria_demand_different_answers_for_identical_bytes`
   constructs **byte-identical** segments for which `DIBS-M57` criterion 3 requires *damage, 0 records*
   and `DIBS-M57` criterion 7 / `DIBS-496` criterion 1 require *a truncated tail*. A record whose
   length field was corrupted upward and a record that has not finished arriving are the same bytes,
   so no reader over the segment alone can satisfy both criteria. A completeness signal is one way
   out; a separate checksum over the header alone is another. The specs choose neither. Without one,
   the model's reader reports `AmbiguousShortfall`, which is the only honest answer available to it.
2. **An insert at or below a tombstone's stamp contributes nothing**, not even its `copy_count`. That
   is what makes `DIBS-M63` criterion 2's *"its `copy_count` is the insert's own count and not the sum
   of anything"* true.
3. **A field edit against a tombstoned hash is discarded**, rather than applied to a row that does
   not exist and rather than resurrecting the clip. `DIBS-M63`'s four merge criteria are all about
   inserts; a pin at stamp 9 against a tombstone at stamp 7 has no rule in any of the 21 specs.
4. **Every discarded edit is reported** (`History::reports`). Nothing in the 21 specs reports a lost
   field anywhere, and `DIBS-M72`'s eight status variants are all about transport and devices. The
   model's report lines are the cheapest version of the ninth variant: *"this value came from
   dev-b-… and replaced the name you typed on dev-a-…"*.

Two smaller ones, also reported at runtime rather than hidden: a tie in `DIBS-M62` criterion 5's
*earlier `first_copied_at`* rule is broken by record identity (otherwise the rule is not a function
when two devices carry the same timestamp), and a flavour conflict — the same UTI holding different
bytes under one content hash — keeps the smaller byte string and reports it, because no spec covers
it.

---

## What this harness cannot prove

Printed at the end of every run, on purpose, so a green log cannot be quoted without it.

1. **It is not a test of Dibs.** There is no sync code. Every result above is a result about a
   model written from the specs.
2. **It says nothing about iCloud Drive.** A shared Docker volume is a local filesystem with two
   processes on it: a faithful model of a `LocalFolder` **transport** and no model at all of a sync
   **daemon**. Out of reach here, all of it: a partially *downloaded* file; a zero-byte stub; a
   `.icloud` placeholder; an `NSFileVersion` conflict version, which Apple's own documentation says
   is created when two computers save at once and which a `read_dir`-based reader **cannot see at
   all**; an evicted ("Optimise Mac Storage") object that reads short; a daemon-manufactured
   `log-000042 2.age`. The model's reader is written to survive every one of those and **not one of
   them was provoked**. The single exception is reordered visibility between files (experiment 6),
   which is reproducible because it is just a rename order — though whether iCloud actually reorders,
   and how often, is still unmeasured.
   **iCloud Drive is not enabled on this machine at all**: `~/Library/Mobile Documents` does not
   exist (the parent, not just `com~apple~CloudDocs`), while `/usr/bin/brctl` is present and `bird`
   is running — so the OS support exists and the account does not. The five `os`-tier sync rows that
   want a real iCloud folder have no substrate here today, and the iCloud gate needs a step nobody
   has written down: *sign in to iCloud Drive on two Macs.*
3. **It says nothing about the cryptography.** Nothing in the Nest this harness builds is encrypted;
   the `.age` suffix is kept only because the filename *shape* is under test. `chunk.rs` models one
   property of the encryption layer — the 64 KiB chunk boundary — because that property decides
   whether an acceptance criterion is satisfiable. It models no cipher, no AEAD tag, no X25519, no
   HKDF and no key rotation. In particular, the Rust `age` crate's open defect in which one transient
   I/O error mid-chunk poisons a `StreamReader` is **not** modelled, and the three disciplines it
   implies (read the segment fully into memory, never `Seek` a `StreamReader`, drop the reader on any
   error) are not exercised.
4. **It says nothing about the blob name.** `DIBS-M61` resolves the design's own contradiction three
   statements to one in favour of an **HMAC** of the content hash under the sync key, not a raw
   SHA-256. This model has no key, so `nest::blob_key` takes an opaque name and **refuses to compute
   one**, specifically so that nobody can copy a raw-hash filename out of this directory.
5. **It says nothing about the Keychain, a real global hotkey, a phone, code signing, TCC, or the
   recovery-phrase screen** a human has to read and confirm.
6. **Case sensitivity is backwards in here** — see experiment 5. The container is case-sensitive and
   a user's Mac is not.
7. **No container clock was moved, and none should be.** A container's clock is **not namespaced**:
   setting it with `--cap-add SYS_TIME` moves the whole Linux VM's clock, and on a native-Linux CI
   runner it would move the host's and poison every concurrent job. Nothing here needs it — Lamport
   stamps order without a clock by design, and the one thing that genuinely needs time,
   `DIBS-M64`'s horizon, takes an **injected** `now`, which is why experiment 1 can assert it in
   milliseconds.
8. **The model's merge is not the product's merge.** Where the specs leave a rule undefined the model
   picks one and prints that it did. Those lines are gaps in the specification, not results.

---

## The honest split, for whoever writes the CI lane

* **Containers cover the engineering.** The record framing, the chunk-boundary cases, union by hash,
  tombstone precedence, Lamport ties and their tie-break, replay-order convergence as a property with
  its own positive control, the filename-shape allowlist including `log-000042 2.age`, the
  write-then-rename publish, `rename(2)` atomicity as a peer sees it, a mid-append read, a `SIGKILL`
  mid-publish, reordered visibility, and the registry's lost-write behaviour. All of it runs in
  seconds, on Linux, with no GUI and no Mac.
* **One real kernel covers the `os` tier.** Two containers on one shared volume are two processes on
  one kernel, which is what those criteria actually ask for.
* **Two Macs and a human cover the remainder**, and it is small: the real Keychain, a real global
  hotkey, a phone, the recovery-phrase screen, revocation end to end, and the iCloud daemon's own
  behaviour. Four separate specs independently report that no rung of the tier ladder describes "two
  real machines" — `native` means a signed app in a desktop session, not a second computer — and that
  ruling is still owed.
