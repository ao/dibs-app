# Distributing Dibs

How a tester gets Dibs once, and how every fix after that reaches them without a second
install — with no paid Apple Developer ID. Everything here is what the code does; the files that
do it are named so this page can be checked rather than believed.

| Piece | File |
|---|---|
| The in-app updater (when to check, what to show, how to install) | `src-tauri/src/updates/` |
| The update banner and About's update line | `src/surfaces/clipboard/UpdateBanner.tsx`, `updateCopy.ts`, `AboutPanel.tsx` |
| Cutting a release | `scripts/release.sh`, `scripts/lib/` |
| The one-command installer | `scripts/install.sh` |
| The Homebrew cask | `packaging/homebrew/Casks/dibs.rb` |
| Release-only build settings | `src-tauri/tauri.release.conf.json` |

## Why this works without a Developer ID, and where it does not

Dibs is signed with a self-signed certificate, **Dibs Signing**, and is not notarised; notarising
needs a paid Developer ID. Gatekeeper refuses such an app — but only a copy that carries the
`com.apple.quarantine` extended attribute. That attribute is added only by software that opts in:
browsers, Mail, Messages, AirDrop, and Homebrew. `curl` does not add it, and neither does Dibs's
own updater:

- **tauri-plugin-updater 2.12.0, read from its source** (`updates/macos.rs` header): the update is
  downloaded into memory with `reqwest`, which writes no file; it is unpacked with the `tar` crate,
  which restores no extended attributes unless asked; and the running `.app` is swapped for the new
  one with an atomic exchange and a rename. Nothing in that path reads or writes
  `com.apple.quarantine`.
- **And Dibs does not opt in**: its Info.plist has no `LSFileQuarantineEnabled`, and it is not
  sandboxed (a sandboxed app's every written file is quarantined). Turning on the App Sandbox
  would make every update refuse to open, so that is a change to make knowingly.

So an install by `install.sh` opens normally, and so does every update after it. A DMG downloaded
in a browser does not: see the third route below.

Accessibility — which paste-back needs — is granted **per code signature**: macOS stores the
app's *designated requirement*, `identifier "com.ataiva.dibs" and certificate leaf = H"be2d…ce7f"`,
and honours the grant for any build that satisfies it. Every build signed with the same
certificate keeps the grant; an ad-hoc-signed build, or one signed with a different certificate
(even one also called "Dibs Signing"), silently loses paste-back. Several checks below exist only
to keep that from happening.

**Dibs Signing is the certificate from 0.5.1.** A 0.5.0 copy was signed by an earlier certificate and
pins that one's requirement, so its updater refuses 0.5.1 by design, and 0.5.0's Accessibility grant
does not carry over. A 0.5.0 user installs 0.5.1 once, by hand (route 1 below), and grants
Accessibility again; every update after that is in-app. The leaf, validity dates and fingerprints
in this page are the ones `scripts/release.sh` pins (`SIGNER_SHA1`); they change together when the
identity is minted.

## The three install routes

### 1. One command — recommended

```sh
curl -fsSL https://github.com/ao/dibs-homebrew-tap/releases/latest/download/install.sh | bash
```

What it does, in order (the order is the point; `scripts/install.sh` header):

1. Checks this Mac's macOS is at least the bundle's minimum (13.0).
2. Picks the install directory (resolved — symlinks followed, no trailing slash) and **refuses if
   the `Dibs.app` already there is not this app** (bundle id `com.ataiva.dibs`). An unrelated app
   is never moved, renamed or trashed. A 0.5.0 `Dibs.app`, which has the bundle id of its time, is
   replaced too — moved aside and then to the Trash — so one app is left; an app of that name that
   is someone else's is left alone. Only a copy of this app chooses the directory, so an unrelated
   app that shares the name on a case-insensitive volume never sends a standard account to an
   `/Applications` it cannot write, or to a refusal naming a file that was not there.
3. Asks AppKit which copies of the app are running. A failure to ask is a refusal, never "none".
4. Downloads `Dibs.zip`, which holds `Dibs.app`, and the release's `SHA256SUMS` into a
   temporary directory — both from one release: `latest` is resolved to its tag once, so a release
   published mid-install cannot pair one release's zip with another's checksums. The bundle and
   assets share the `Dibs` basename; every path stays quoted because the install directory may
   contain spaces.
5. **Verifies the checksum, then the code signature against the full designated requirement —
   `identifier "com.ataiva.dibs" and certificate leaf = H"be2d…ce7f"` — before touching
   anything.** The certificate is pinned, not its name: a "Dibs Signing" recreated anywhere else is
   refused. `release.sh` renders the pin in from its `SIGNER_SHA1`.
6. Replaces the old copy with renames that are each undone if the next fails: stage the new app
   beside the old, move the old one aside, rename the new one in, and only then move the old one
   to the Trash (Finder's Put Back restores it). A running copy keeps running throughout.
7. Only once the new copy is in place, quits the old one the way the menu bar's Quit does, and
   waits. Never `kill -9`. A copy running from anywhere else is left alone and reported.
8. Opens the new one, and prints the one step no script can do: granting Accessibility.

So a failure at any step leaves a working copy running, and the message says where each copy
is ("Nothing was changed: the old copy is still at …", or "… is installed at …, but the previous
copy (pid …) did not quit within 10 seconds and is still running. Quit it from its menu bar
icon, …"). Never sudo: `/Applications` if this account can write there, else `~/Applications`.

Trade-offs: piping a script into `bash` asks the user to trust the script, and the checksum it
verifies comes from the same release as the script, so it protects against a corrupted or
truncated download, not against someone who controls the release. Its signature check is what
catches a release that was built wrongly. Settings: `DIBS_VERSION=0.5.0`,
`DIBS_INSTALL_DIR=…`, `DIBS_NO_LAUNCH=1`, `DIBS_BASE=…`.

The installer installs 0.5.1 and later, under one pair of names: `Dibs.zip` holding `Dibs.app`. An
older `DIBS_VERSION` is looked for under those names, and refused by the signature check, which
names the certificate it found.

### 2. Homebrew

```sh
brew tap ataiva/dibs https://github.com/ao/dibs-homebrew-tap && brew trust --tap ataiva/dibs && brew install --cask dibs
```

**The token is `dibs`** (from 0.5.0), the product's lower-case name, matching Velo and Seek.
`brew install --cask ataiva/dibs/dibs` names the tap as well, should a cask of that name ever
appear in the catalogue. The repository carries no cask under an earlier token and writes no
rename table.

`ao/dibs-homebrew-tap` is both the tap and the place releases are published. A tap whose
repository is not named `homebrew-…` needs its URL spelled out, as above. Homebrew 5.0
deprecated `brew install --no-quarantine` (it is gone from 7.0.9's help) and requires third-party
taps to be trusted with `brew trust --tap`. Homebrew quarantines every cask download, so the
cask's `postflight_steps` removes the attribute from the installed app — **after** Homebrew has
verified the download's SHA-256 against the value in the cask, never before.

`auto_updates true`: Dibs updates itself, so `brew upgrade` leaves it alone unless given
`--greedy`. From 0.5.1 on that works and the grant survives (same certificate); the step from
0.5.0 crosses to a new certificate, so that one step needs the grant again. `brew uninstall --zap`
removes everything the app keeps, listed in the cask: the history in `com.ataiva.dibs`, the log in
`~/Library/Logs/Dibs`, and the login item
`~/Library/LaunchAgents/com.ataiva.dibs.plist` — a fixed label, `com.ataiva.dibs`, that no other
vendor's agent has and a later rename cannot orphan. AI keys stay in the login keychain under
`com.ataiva.dibs` (the sync key under `com.ataiva.dibs.sync`) until deleted in Keychain Access.

**The cask removes only what is named for Dibs.** Homebrew removes by name, on a volume that is
case-insensitive by default, so a zap that named a folder or login item another app might also
own would trash that app's files too. Everything it removes is under `com.ataiva.dibs` or `Dibs`.
An earlier copy's login item and log folder, from 0.4.1, are not removed: where one is left it
starts nothing, and is for the user to delete. Nor is anything named by the bundle id copies had
before 0.5.1: 0.5.0's caches, preferences and web storage, and a history kept from before 0.5.0,
stay where they were, unread, for the user to delete.

`brew style` passes on the cask. `brew audit` has not been run, because Homebrew refuses a cask
outside a tap and creating one would change this Mac's Homebrew.

### 3. The disk image

`Dibs.dmg` from the release page, and `Dibs.app` on it dragged to Applications. A
browser quarantines it, and Gatekeeper then refuses to open the app ("Apple could not verify…").
The fix is either System Settings → Privacy & Security → **Open Anyway**, once, or
`xattr -dr com.apple.quarantine "/Applications/Dibs.app"` (quoted, because the name has a
space). Kept for people who will not run a script, and the least recommended of the three.

Dibs can only update a copy on the startup disk — `/Applications` or `~/Applications`, in
practice. The update is swapped in by renames through the system's temporary folder — the new
copy is unpacked and verified there, and the old one is moved aside there (`updates::swap_in`,
below) — and a rename cannot cross disks. So a copy on the read-only disk image, on a writable
external drive, or one macOS has translocated (run from a randomised read-only path because it was
quarantined) is told why — "Move Dibs to Applications to update", or the disk-image sentence —
and is drawn no Restart button that would download 15 MB and then fail. So is a copy this account
cannot rename — `/Applications` to a user who is not an administrator, or a copy another account
installed (`updates::can_replace`, `InstallBlocker::NotWritable`). Which disk a copy is on is
read from the volumes themselves (`df -P` for the bundle's and the temporary folder's mount points,
`mount` for read-only), not guessed from the path.

## Updates, from the app's side

- **When.** 30 s after launch (`FIRST_CHECK_DELAY` — the network is often still coming up at
  login), then every 24 h **by wall clock**, so a laptop that sleeps every night still checks
  daily. After a check that could not reach the server, two hours — and a captive portal's
  sign-in page where JSON should be, a 5xx or a 429 count as not reaching it; after any other
  answer, a 404 included, a day. Settings → General → *Check for updates automatically*
  (`updates.checkAutomatically`, default on) turns the automatic checks off, and About's
  **Check for updates** works either way.
- **What is sent.** One `GET` of `latest.json` from the endpoint in `tauri.conf.json`, with the
  plugin's `User-Agent` (`tauri-plugin-updater/2.12.0`) and `Accept: application/json`. The
  endpoint has no `{{current_version}}`, `{{target}}` or `{{arch}}` in it — a test
  (`the_update_endpoint_carries_nothing_about_this_mac`) keeps it that way — so the request says
  nothing about this Mac or this copy. GitHub sees an IP address, as it would for any download,
  and redirects to its asset host. Only when that answer is not a 2xx, the same URL is asked once
  more, with the same two headers, for its status code alone (`updates::endpoint_status`, through
  the one HTTP adapter, never a `curl` that would read `~/.curlrc`) — the plugin drops the code,
  and a 503 must not wait as long as a 404. Every network call Dibs makes, this one included,
  is listed in [`docs/privacy.md`](privacy.md).
- **What is shown.** A failed check is one quiet line in About ("Last checked today at 09:05:
  couldn't reach the update server") and nothing else — no banner, no toast, no retry loop. Until
  the hosting repository exists every check ends in a 404, which About reports as *the update
  server answered, but had no release to offer*. An update on offer is a non-modal banner,
  **"Dibs X is available. Restart to update · Later"**.
- **What "Restart to update" does.** Downloads the tarball and checks its minisign signature
  against the public key compiled into the app (tauri-plugin-updater's `download`); unpacks it
  once, under the temporary folder, and checks that very copy with
  `codesign --verify --deep --strict` **and** against the running copy's own designated
  requirement, refusing it if installing would cost the Accessibility grant; reads that copy's own
  `CFBundleShortVersionString` and refuses it unless it is exactly the version offered and newer
  than the running one (`updates::check_unpacked_version` — the signature says who published the
  tarball, not which release it is); then swaps it in
  (`updates::swap_in`): the new copy and the running one are exchanged in one atomic step
  (`renamex_np(RENAME_SWAP)`), so there is never a moment with no app at the app's path, and
  the old copy is then moved into its own directory under the data folder's
  `previous-version.noindex/` (`~/Library/Application Support/com.ataiva.dibs/`,
  `data_dir::current`) (or
  `$TMPDIR/dibs-previous-version.noindex/` when the history is on another volume); if that move
  fails the exchange is made again, back. Then it **hands over** through
  `instance::hand_over` — the only way Dibs restarts itself — with `Purpose::Update`: capture
  stops (a capture in progress finishes), the baseline is passed on so a copy made in the gap is
  still captured, and a waiter starts the new version through LaunchServices only once this
  process has exited, so two copies of Dibs never race for the hotkeys. If the new version never reports
  capturing, the waiter starts the moved-aside copy again and the hub says which build did not
  start — for an update, that *the update* did not start, that this is the previous version
  running from a temporary copy, and that the fix is to reinstall *that* version — named, with
  install.sh's `DIBS_VERSION` setting — or to wait for a release that fixes the update, because
  reinstalling the latest release would install the same update again. That copy is never offered an
  update itself (`InstallBlocker::PreviousVersionCopy`): one would install into the copy, not into
  Applications. A failure at any step is on the banner, with whether anything was changed.
- **Why the old copy is moved aside rather than deleted, and where.** It is the handover's
  fallback: an update has just replaced the bundle that would otherwise be brought back. Beside
  the history in Application Support when that is the bundle's volume (it is, for /Applications
  and ~/Applications on the startup disk), so the move is a rename and the copy is out of reach
  of dirhelper, which prunes the temporary folder of anything untouched for three days — the
  bundle keeps its build-date mtimes, so a fallback running for days from `$TMPDIR` could lose
  files. (Touching the tree instead would make the old executable look newer than the new one to
  `instance::decide`, which would then hand a user who opens it over to the *old* version.)
  Otherwise under `$TMPDIR`, which every bundle Dibs will update shares a volume with — one that
  does not is `OtherVolume` or `ReadOnlyVolume` and is never offered Restart. Either way it is out
  of Applications, and in a `.noindex` directory, so Spotlight — which does list `.app` bundles
  under Application Support — does not offer it. (The Dock shows it only while it runs, as it
  would any app.) Two minutes after a later launch
  (longer than the waiter could still need it: the predecessor's exit, the successor's report and
  the grace after it), the copies earlier updates left are **deleted** — not trashed: each is a
  copy Dibs made itself, and the Trash would otherwise collect an old,
  launchable copy per update. Never the copy the running process was started from, and never in
  a session that installed an update or is handing over.
- **The swap is an exchange and a rename, each undone if the next fails**, which replaced the
  plugin's own install: tauri-plugin-updater 2.12.0's macOS `install_inner` renames the running
  `.app` into a temporary directory and deletes that directory on return, success or failure, so a
  failure between its renames left neither copy in Applications, and it left no copy for the
  handover. The app's own swap was two renames until 2026-10-26, with nothing at the app's path
  between them; a volume that cannot exchange still gets those two renames. One thing was lost
  with the plugin's install: when the bundle is not writable by this account (an administrator
  installed it), the plugin asked for an administrator password; Dibs instead says so at launch
  and draws no Restart button (`InstallBlocker::NotWritable`). `install.sh` and the cask both
  install as the user. The clipboard history lives in Application Support and is not touched by
  any of this.
- **While a check is running**, Restart to update is drawn disabled and the banner says it is
  checking for anything newer first: Rust refuses an install during a check.
- **Later** hides the banner for that version until the next launch, including a failed-install
  banner — it ends the failure, so About may offer the retry. The one exception is a relaunch
  failure: the new version is already on disk, so About says "Dibs X is installed. Quit
  Dibs and open it again to finish." and offers no second download.

### Development builds never update themselves

A build made from source is a **development build**: compiled in the debug profile
(`BuildProfile::CURRENT`, i.e. `#[cfg(debug_assertions)]`), or running from a Cargo
`target/…/bundle/` directory. The copy this project's own developer runs every day is one —
`scripts/dev-bundle.sh` (`./run.sh signed`) is `tauri build --debug`, signed by Dibs Signing, so it
carries exactly the designated requirement a release does and every other check would let it
replace itself with a release.

So a development build:

- **never checks on its own** — the scheduler is not started, and `Updates::schedules_checks`
  refuses an automatic check besides — so it makes no request and raises no banner by itself;
- **answers a manual "Check for updates"**, so a developer can see what has been released, and
  then says "This is a development build, so it never replaces itself" with no Restart button;
- tells About "Development builds don't check for updates on their own." instead of promising the
  schedule.

A *release-profile* bundle opened from `src-tauri/target/…/bundle/macos/` (what `release.sh`
leaves behind) is a development build by the second rule, so trying the release in place cannot
rewrite the build directory either. A folder a user happens to call `target` is not Cargo's
layout and is not affected.

## Cutting a release

On the Mac that holds both keys (next section), with a clean tree:

1. Bump `[package] version` in `src-tauri/Cargo.toml` — the version's one home: the bundle, About
   and the updater all read it — and `"version"` in `package.json` to match (`release.sh` refuses
   if they differ, or if `tauri.conf.json` grows a `version`, which would win). Commit.
2. `scripts/release.sh` — or `DIBS_RELEASE_NOTES=notes.md scripts/release.sh`. It refuses to
   start while a copy of Dibs runs, because its smoke launch would make that copy hand over to the
   new build. It finds one by bundle id and by executable name, so a copy of 0.5.0, which has another
   bundle id, is seen too. It builds one
   universal (Apple silicon + Intel) app with `CARGO_BUILD_JOBS=2`, signs it with Dibs Signing, and
   checks four copies — the built app, and the ones inside the updater tarball, the zip and the
   disk image — for both architectures, the version, `com.ataiva.dibs`, a valid signature that is
   not ad-hoc, and the certificate every installed copy trusts. It verifies the tarball's
   signature against the app's public key. It writes `release/v<version>/`: `Dibs.dmg`,
   `Dibs.zip`, `Dibs.app.tar.gz` + `.sig` (Tauri's `Dibs_<version>_universal.dmg`,
   `Dibs.app` and its tarball, copied to stable asset names; the zip and tarball hold `Dibs.app`
   by its own name; the executable inside is `Contents/MacOS/Dibs`, `tauri.conf.json`'s
   `mainBinaryName`), `latest.json`
   (darwin-aarch64 and darwin-x86_64 both pointing at the universal tarball), `install.sh`, `SHA256SUMS` over all of them, the rendered cask `dibs.rb`, `SIZES.txt`
   and the build log. It prints the sizes.
3. It **prints, and never runs**, the publish commands: a draft `gh release create` with every
   asset, then `gh release edit --draft=false --latest` (a release is visible to every installed
   copy the moment it is published, so the assets go up first), the cask commit for the tap, and a
   tag for this repository.

The base URL is one variable: `plugins.updater.endpoints[0]` in `tauri.conf.json`
(`https://github.com/ao/dibs-homebrew-tap/releases/latest/download/latest.json`), because that
copy is compiled into every installed app. `release.sh` renders the installer's default and the
cask's URLs from it. To move the hosting, change it there and publish one release from the old
place, so the copies in the field learn the new address.

**Publishing** needs the public repository `ao/dibs-homebrew-tap` (design §5.1), with `Casks/dibs.rb` in it. Nothing
in this repository creates or renames it.

Release-only settings live in `src-tauri/tauri.release.conf.json`, merged over `tauri.conf.json`
with `--config`, not in `tauri.conf.json` itself: with `createUpdaterArtifacts` on, every
`tauri build` — including `scripts/dev-bundle.sh`'s, which is `./run.sh signed` — would fail at the
end for want of the updater's private key. The overlay also turns **hardened runtime off**, to
match the build that has been tested (`codesign -dvv` reports `flags=0x0(none)` on it). Turning it
on is worth doing and is a behaviour change: the System Events verbs run `osascript`, which under
hardened runtime needs the `com.apple.security.automation.apple-events` entitlement. Do it in a
change that can be tested in the signed app.

## The certificate is valid until 7 December 2036

The Dibs Signing certificate (SHA-1 `BE2DFD508EA2A77E14D90CFB75B23F9D42ABCE7F`, as `release.sh` pins it;
SHA-256 `F2:2B:10:20:2D:91:53:B2:68:E8:0C:7A:0E:70:8F:A6:90:B8:2A:5E:75:64:E7:3D:A0:F0:5B:BF:E1:62:CE:18`;
subject `CN=Dibs Signing`, self-signed) is valid from 2026-12-10 04:34:13 GMT to **2036-12-07 04:34:13 GMT**
— ten years, minted by `scripts/mint-signing-identity.sh` for 0.5.1, which changed the bundle id and the
certificate together because a new bundle id already costs every user's grant (above). Every release from
0.5.1 on is signed by it. Builds made from source for development are signed by an identity of the
developer's own (CONTRIBUTING.md).

What happens at expiry:

- `codesign` will not sign with an expired certificate, so `release.sh` refuses to release.
- A *replacement* certificate — even one also called "Dibs Signing" — has a new leaf hash, so a
  release signed with it is a different designated requirement. **Every installed copy's updater
  refuses it** (`WrongSigner`: it pins the running copy's own requirement), and every user's
  Accessibility grant would not carry over to it anyway. Copies in the field would be locked out
  of updates for good, and every user would have to reinstall with `install.sh` and re-grant.

`release.sh` prints the expiry on every run, warns loudly once 90 days or fewer are left, and
refuses once it has passed (`release-manifest.mjs certificateExpiry`).

The way out before then is **a decision for the project's owner, not something any script does**:
**change signers with consent**, in a release the current certificate still signs — an updater
that accepts exactly one named new requirement, after the user agrees, and says that paste-back
will need granting again. That code does not exist yet, and it has to ship before 2036-12-07.

## Where the keys live — back up both

**Losing either one is not recoverable by any code change.**

| Secret | Where | What it does | If it is lost |
|---|---|---|---|
| **Code-signing identity** "Dibs Signing", certificate SHA-1 `BE2DFD508EA2A77E14D90CFB75B23F9D42ABCE7F`, **expires 2036-12-07** (above) | login keychain (`security find-identity -v -p codesigning`) | Signs every build; its certificate is the designated requirement every user's Accessibility grant is stored under | A new certificate means a new requirement: **every user loses paste-back**, and the in-app updater refuses the release because it is signed by a different identity, so **every user has to reinstall with `install.sh` and grant Accessibility again**. `release.sh` refuses to release with any other certificate. |
| **Updater signing key** | `~/.tauri/dibs-updater.key` (minisign secret key, encrypted) and `~/.tauri/dibs-updater.key.pub` | Signs each `Dibs.app.tar.gz`; the public half is compiled into every copy (`plugins.updater.pubkey`, key id `F017E87B326B7C90`) | **No installed copy can ever accept another update.** Every user has to reinstall by hand. |
| **The updater key's password** | login keychain, generic password: service `dibs-updater-key`, account `dibs-updater` | Decrypts the key during `release.sh` | The same as losing the key. |

Neither secret is in this repository; only the public key is.

**Backing them up** — to somewhere offline and encrypted, never into a repository:

- *The identity*: `scripts/mint-signing-identity.sh` writes `~/dibs-signing-identity-backup.p12`
  (mode 600) with a passphrase you choose; if it did not, Keychain Access → My Certificates →
  "Dibs Signing" → File → Export Items → `.p12`, with a password. To restore: `security import
  dibs-signing-identity-backup.p12 -k ~/Library/Keychains/login.keychain-db -T /usr/bin/codesign`,
  then check it is listed by
  `security find-identity -v -p codesigning`. If it is listed only without `-v`, open the
  certificate in Keychain Access and set Trust → Code Signing → Always Trust.
- *The updater key*: copy both files in `~/.tauri/`. Print the password with
  `security find-generic-password -s dibs-updater-key -a dibs-updater -w` and keep it in a
  password manager. To restore it: `security add-generic-password -a dibs-updater -s
  dibs-updater-key -w` with nothing after `-w`, which prompts for the password rather than
  leaving it in the shell's history.

## What a paid Developer ID ($99 a year) would still buy

- **Notarisation**, so no copy is ever refused: a DMG downloaded in a browser opens; the cask
  needs no quarantine step; no tester ever sees "Open Anyway".
- **A Team ID**, so the designated requirement is anchored on Apple's CA and the team rather than
  on one certificate's hash. A renewed or replaced Developer ID certificate keeps every user's
  Accessibility grant, where losing the self-signed certificate costs all of them.

What it would not change: the updater key (minisign is separate from code signing), the install
routes, and the one Accessibility grant per Mac. And the switch itself costs one re-grant: the new
signature is a new requirement, and the updater refuses a release whose signer differs, so the
first Developer ID release would need a reinstall with `install.sh` or a deliberate, one-off
change to `verify_same_signer`.

## The names that are frozen

An installed copy, a synced Mac or the user's own files find each of these by its spelling, so
none can be renamed without costing a grant, a key, a history or a sync. `src-tauri/tests/identity.rs`
pins most of them.

- **Bundle id `com.ataiva.dibs`**, and what derives from it: the single-instance socket
  `/tmp/com_ataiva_dibs_si.sock`, the `Caches`, `HTTPStorages`, `WebKit`, `Preferences` and
  `Saved Application State` entries the cask zaps, and Tauri's config folder. A new id would lose
  the Accessibility grant, the Keychain access and the web storage.
- **Signing identity Dibs Signing** (leaf `BE2DFD50…CE7F`). Every installed copy accepts only an
  update that meets its designated requirement, and the TCC grant names the certificate.
- **Keychain services `com.ataiva.dibs` and `com.ataiva.dibs.sync`.** The saved AI keys and the
  sync key are found by service; a new one finds none.
- **The handover protocol**: `--dibs-handoff=`, `--dibs-ready=`, `--dibs-handover-failed=`,
  `--dibs-answer=`, `dibs-handover-<pid>-<n>.ready` and `.opening`,
  `dibs-answer-<pid>-<n>.answer`, and the answering marker `dibs-<id>.answers`. A running copy
  starts its successor with these and waits for these files; with another name it decides the
  successor never started and brings itself back.
- **`$TMPDIR/dibs-previous-version.noindex`.** A copy parks itself there during an update when
  the history is on another volume, and the next launch has to recognise that copy and clean it up.
- **Sync** (**Dibs Sync**): the iCloud folder, the suffix of every file in it (`.dibs`:
  `registry.dibs`, `retired.dibs`, `blobs/*.dibs`), the envelope's magic (`DIBNEST2`), the
  key-derivation labels (`dibs/key-id/v1`, `dibs/nest/object/v1`, `dibs/nest/blob-name/v1`,
  `dibs/at-rest/v1`, `dibs/at-rest/row/v1` and the rest of `src-tauri/src/sync/crypto.rs`'s table)
  and the two tags rows are sealed under. A changed label could not decrypt a single existing
  object, or the rows encrypted at rest in the user's own database.
- **The capture hash domains**, three byte strings in the capture code, frozen as bytes. Stored
  content hashes would stop matching: copying something already in the history would add a
  duplicate, and the rebuild pass would re-identify every image.
- **The Obsidian vault folder** the notes are copied to (`Dibs`). A new name would copy every note
  again into a second folder.
- **Citation links `dibs://clip/<id>`, `dibs://note/<id>` and `dibs://file/<path>`**
  (`src-tauri/src/links.rs`, `src/surfaces/ask/links.ts`). They are stored in every saved
  conversation and synced, and the sweep that erases a secret clip's citations finds them by this
  spelling. A second spelling would have to be matched by every privacy sweep for good.
- **The vault frontmatter key `dibs: private`**: users' notes carry it, and dropping it would send
  each of them to an AI provider. The key 0.4.1 documented is still honoured beside it, through
  `src-tauri/src/bridge_0_5_0.rs`; 0.5.2 has to move that reader somewhere that stays before it
  deletes the bridge, or notes marked private with the old key would be sent to a provider.
- **The web view's `localStorage` key `dibs.sync.macsSeen`.** A new key would announce every Mac
  already seen as newly joined.
- **The updater key files** `~/.tauri/dibs-updater.key` and `.pub`, and the Keychain item
  `dibs-updater-key`. They are the owner's, on the owner's Mac; no user sees their names.
- **The shipped migrations' SQL**, which is never edited, because a database has already run it
  (AGENTS.md §1.6).

### Moving from 0.5.0 to 0.5.1

0.5.1 is the release that gave Dibs one name, so a copy of 0.5.0 differs from it in its bundle id,
its signing certificate, its Keychain services, the history's file name, its sync names and its
citation links. The one-time moves live in a single module, `src-tauri/src/bridge_0_5_0.rs`, and
0.5.2 deletes it:

- **Installing.** 0.5.0's updater refuses 0.5.1 by design (the certificate differs), so 0.5.0 users
  install once with `install.sh` or the disk image and grant Accessibility again. `install.sh` takes
  a 0.5.0 `Dibs.app` for this app by the bundle id it had then (`BRIDGE_0_5_0_BUNDLE_ID`, its one
  line naming it): it installs where one is, replaces it, quits one running there, and says its
  Accessibility switch does not carry over. A download is never accepted under that id.
- **At the first launch**, before anything opens the history: a 0.5.0 still running is waited out
  (a notice says how to quit it; one still running after the patience stops the launch, with
  nothing changed); the history and everything SQLite names after it are renamed in place to
  `dibs.db`; each Keychain key is read (macOS asks once, because the item's access list names the
  earlier certificate), written under the new service, read back, and only then deleted from the
  old. A key macOS would not give up, or one beside a different key under the new name, stays
  under its old service, and Dibs says so and asks again at its next launch.
- **Migration 13** rewrites every stored citation link once, in Ask's messages and thread titles,
  in notes, snippets and saved prompts. A clip's own text is never rewritten, because a clip is
  identified by a hash of its content, so an old link inside one stays text. For that one case the
  provider gate, which refuses a request carrying a hidden clip's text, still reads 0.5.0's clip
  links until the bridge is deleted, and 0.5.2 has to replace that reader first.
- **Sync** had never been set up on the only 0.5.0 install (no sync folder, no sync key, checked
  2026-12-08), so nothing sealed under 0.5.0's names existed to re-key.

## Known gaps

- **The first update has not happened.** No release exists, so the path from "Restart to update"
  to a relaunched new version has been tested in parts (the state machine, the signer check, the
  relaunch waiter, the release gate) and never end to end.
- **The feed's version is not signed.** The plugin can bind a signature to a version
  (`requireSignedVersion`), but tauri-cli 2.11.4's signer writes only a timestamp and a file name
  into the trusted comment, so requiring it would reject every release. So the app asks the
  bundle instead: after unpacking, a tarball whose app is not the offered version, or is not newer
  than the running copy, is refused (`InstallFailure::WrongVersion`) — an older, validly signed
  tarball served under a newer version number can no longer be installed. What is left is that
  the feed itself is unauthenticated: someone who controls the release repository can still
  offer a version that will then be refused, or withhold one. The repository's access control is
  the defence there.
- **The updater key's password is in the build's environment** for the length of `tauri build`
  (`TAURI_SIGNING_PRIVATE_KEY_PASSWORD` is how the Tauri CLI takes it), so every build script that
  runs during a release can read it.
- **Hardened runtime is off** (above).
- **There is no path yet by which installed copies could accept a different signer** (above) —
  not before the certificate expires on 2036-12-07, and not for a move to a Developer ID.
