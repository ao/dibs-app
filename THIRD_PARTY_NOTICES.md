# Third-party notices

Dibs is licensed GPL-3.0-or-later ([LICENSE](LICENSE)). It is built from other people's work
under their own licences, and ships some of it. This page says what, and how each licence is
honoured.

## Data Dibs ships

**GeoNames** (geonames.org): the city names, time zones and coordinates the answer row uses, in
`src-tauri/src/answers/data/`. It is under the Creative Commons Attribution 4.0 licence (CC BY 4.0)
and is modified: trimmed to cities of 50,000 people or more, capitals and regional seats, with
coordinates rounded. The attribution, the licence, the changes and the disclaimer are in
[`src-tauri/src/answers/data/NOTICE`](src-tauri/src/answers/data/NOTICE), and About says the same,
because the app bundle carries no file a person would find.

## Apple's frameworks

Dibs calls macOS's own frameworks (AppKit, Foundation, EventKit, FoundationModels,
NaturalLanguage, Translation, Vision and others) on the Mac it runs on. They are part of macOS, are
not distributed with Dibs and are not under its licence; GPLv3 §1 leaves such System Libraries
out of the Corresponding Source.

## Test fixtures copied from macOS

`src-tauri/tests/fixtures/system-settings/` holds trimmed copies of a few keys from macOS's own
System Settings resource files, so that the tests can check how Dibs finds a settings pane
without a Mac. `trim.py` beside them keeps only the keys the code reads and one to four search
anchors per pane. They are Apple's, they are test data only, and no part of them is in the app.

## Every dependency's licence

Counted from `src-tauri/Cargo.lock` (through `cargo metadata`, for both Apple silicon and Intel,
since every release is one universal app that carries both) and `package-lock.json`, and
regenerated at each release. A dependency whose licence is not plainly compatible with the GPL-3.0
is listed with the decision a person made about it.

<!-- generated:licences -->
Shipped with the app: 486 Rust crates and 8 npm packages. Used only to build or test it: 245.

| Licence | Shipped | Build or test only |
|---|---:|---:|
| MIT OR Apache-2.0 | 203 | 16 |
| MIT | 88 | 182 |
| Apache-2.0 OR MIT | 62 | 16 |
| MIT/Apache-2.0 | 24 | 2 |
| Apache-2.0 | 21 | 8 |
| Zlib OR Apache-2.0 OR MIT | 20 | 0 |
| Unicode-3.0 | 18 | 0 |
| Unlicense OR MIT | 8 | 0 |
| MPL-2.0 | 7 | 12 |
| BSD-3-Clause | 5 | 2 |
| MIT OR Apache-2.0 OR Zlib | 4 | 0 |
| Zlib | 3 | 0 |
| ISC | 2 | 4 |
| (MIT OR Apache-2.0) AND Unicode-3.0 | 2 | 0 |
| Apache-2.0 OR ISC OR MIT | 2 | 0 |
| Apache-2.0/MIT | 2 | 0 |
| BSD-2-Clause OR Apache-2.0 OR MIT | 2 | 0 |
| BSD-3-Clause OR Apache-2.0 | 2 | 0 |
| MIT OR Zlib OR Apache-2.0 | 2 | 0 |
| Unlicense/MIT | 2 | 0 |
| (MPL-2.0 OR Apache-2.0) | 1 | 0 |
| (none) | 1 | 0 |
| 0BSD OR MIT OR Apache-2.0 | 1 | 0 |
| Apache-2.0 / MIT | 1 | 0 |
| Apache-2.0 AND ISC | 1 | 0 |
| Apache-2.0 AND MIT | 1 | 0 |
| Apache-2.0 OR BSL-1.0 | 1 | 0 |
| Apache-2.0 OR GPL-2.0-only | 1 | 0 |
| Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | 1 | 0 |
| BSD-3-Clause AND MIT | 1 | 0 |
| BSD-3-Clause/MIT | 1 | 0 |
| CC0-1.0 | 1 | 0 |
| CC0-1.0 OR MIT-0 OR Apache-2.0 | 1 | 0 |
| ISC AND (Apache-2.0 OR ISC) | 1 | 0 |
| ISC AND (Apache-2.0 OR ISC) AND Apache-2.0 AND MIT AND BSD-3-Clause AND (Apache-2.0 OR ISC OR MIT) AND (Apache-2.0 OR ISC OR MIT-0) | 1 | 0 |
| BSD-2-Clause | 0 | 2 |
| MIT-0 | 0 | 1 |

Shipped dependencies whose licence a person decided:

| Dependency | Licence | Decision | Why | Decided by |
|---|---|---|---|---|
| tauri-nspanel 2.1.0 | (none) | accept | Its Cargo.toml has no licence field; the source at the pinned rev c9ec213 carries LICENSE_MIT and LICENSE_APACHE-2.0, so it is MIT OR Apache-2.0, both compatible with GPL-3.0-or-later. | orchestrator ruling 2026-11-04 (S-OSS read the licence files); the owner reviews before publishing |

Decided, but not in the macOS build today:

- webpki-root-certs: CDLA-Permissive-2.0, accept. A permissive licence for data (Mozilla's root certificates) that asks only that the licence text travel with the data. Recorded although the macOS build does not reach it today: only rustls-platform-verifier's non-Apple targets do.
<!-- /generated:licences -->
