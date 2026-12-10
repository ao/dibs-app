# Dibs's numbers

Three measured numbers for Dibs holding 100,000 clips, each beside the same measurement with an
empty history: **memory** with its web views, **launch to capturing**, and **keystroke to paint**
(and summon to paint). The table below and the README's are one render of one file,
`docs/numbers/<date>.json`, written by `scripts/measure-app.mjs` from what it recorded; a test
(`scripts/lib/measure-report.test.mjs`) fails if either drifts from it.

<!-- numbers:begin -->
Not yet measured.
<!-- numbers:end -->

## What each number is

- **Memory** is `footprint(1)`'s total over Dibs's process and every `com.apple.WebKit.*`
  process that started with it and went with it — the web content, networking and GPU processes its
  two web views (the panel and Ask, both made at launch, both hidden) run in. Shared pages are
  counted once, as `footprint` deduplicates them; 1 MB is 1,048,576 bytes, as `footprint` and
  Activity Monitor count. It is sampled five times a launch: hidden and idle 10 s after launch; 2 s
  after the panel was shown; after a search; after scrolling 2,000 rows; and 5 s after the panel was
  hidden again. The JSON keeps each process's own figure from the last launch beside the total.
- **Launch to capturing** is from the moment the harness runs `open` to the moment Dibs's
  capture is running — a copy made then is recorded (the `ready` mark, written by
  `src-tauri/src/measure.rs`).
  *Warm* is a relaunch with the file cache as the last launch left it. *Cold* is after `sudo purge`,
  which empties it, and is measured only when the account can `sudo`. A launch at login after a
  restart cannot be stamped from outside and is not claimed.
- **Summon to panel painted** is from the moment the probe posted ⌘⌃V to the first frame the panel
  painted after it was shown. *First* is the first summon after launch, when the panel has never been
  on screen; *again* is the three after it.
- **Keystroke to paint** is from the moment the probe posted a key in the search field to the first
  frame painted after the list for what the field then held was committed. It is split by the
  query's length, because one and two characters take the bounded scan and three or more the
  trigram index (`store/search.rs`, `TRIGRAM_MIN_CHARS`). **It includes the search's 60 ms debounce**
  (`useClips.ts`, `DEBOUNCE_MS`) on purpose: the debounce is part of what a person waits for, and a
  figure without it describes nothing they see. The JSON also keeps, for each length, how many keys
  were posted beside how many paired, and a second figure, on the page's clock: from the key event's
  own timestamp to the paint. What that timestamp marks has not been measured. It is assumed to be
  the moment the probe made the event, which would make the second figure nearly the same interval as
  end to end; if it is the moment the page received the key, the figure is the page's share. The
  table publishes end to end only; one launch's two figures side by side will say which.

**Which build** is what the measured binary says it is: the line Dibs writes to
`~/Library/Logs/Dibs/dibs.log` at every launch — version, build number, commit, and whether
the tree it was built from had uncommitted changes — read for the launch's own pid.

A keystroke is paired with its own query's paint, never a neighbour's: the debounce coalesces keys
typed close together, so a list can land for a query the field has already moved past, and that
paint closes nothing. The two clocks' rounding can make end to end up to 2 ms the shorter; more than
that is two clocks disagreeing, and the run fails rather than publishing it.

Each figure is a median and a 95th percentile (linear interpolation between ranks), over at least ten
launches of its own, and at least thirty keystrokes of each length; the harness will not publish
fewer. Of its own: the cold row is over the cold launches alone, the warm row over the warm, and the
first summon over the launches whose first summon painted. Warm and cold launches are pooled for
every figure but launch to capturing, which is split.

## The histories

- **Empty**: the history a first launch leaves on a new account.
- **100,000 clips**: seeded by `src-tauri/examples/seed_history.rs` through the capture pipeline, into
  that same empty history. Text lengths have the shape of the 999 fixture clips; one clip in 100 is a
  640×480 PNG of noise (about 1.2 MB, incompressible: the pessimistic size); one in 166 is pinned;
  copy times are spread over two years; eight apps take turns as the source. It stays inside the
  shipped defaults — under the 2 GiB `clipboard.maxTotalBytes`, with every clip kept — so nothing is
  evicted when Dibs opens it.

**Settled.** After seeding, the first launch indexes the history for search by meaning and reads the
text in its 1,000 images, which holds memory up for a while. The settle run launches once and samples
every 10 s until five samples in a row agree within 2 %, and records how long that took and the
peak. The measured launches come after it.

## Taking them again

On a **spare macOS account** — never your own, whose history this would measure and whose panel
these keys would type into — signed in alone if possible, with a checkout of the release commit,
the one the build was made from (the seeder must be that build too: the harness refuses a history
seeded by another, whose schema the app might refuse):

1. **Install** the signed build as `~/Applications/Dibs.app`, in the spare account's own
   Applications folder. Not `/Applications`: every account on the Mac shares it, and the build there
   would replace the copy of Dibs another account uses. Launch it once, finish the first run,
   grant Accessibility, then quit it from the menu bar (Quit Dibs).
2. **Terminal** posts the keys: grant it System Settings › Privacy & Security › Accessibility. The
   first quit the harness sends asks to let Terminal control Dibs; allow it. The input source
   must be U.S. or ABC: `defaults read com.apple.HIToolbox AppleSelectedInputSources`. Quit other
   apps that use web views (Safari, Mail): a WebKit process that outlives Dibs fails the run.
3. **Empty history**, ten launches, and ten more cold if the account can `sudo` (`sudo -v` first):
   ```sh
   node scripts/measure-app.mjs --app ~/Applications/Dibs.app --history empty --runs 10 --out run-empty/
   node scripts/measure-app.mjs --app ~/Applications/Dibs.app --history empty --runs 10 --cold --out run-empty-cold/
   ```
4. **Seed** 100,000 clips (about ten minutes; it refuses a history that is not empty, and any moment
   Dibs runs). Build it in the git checkout of the release commit: a seeder built from a source
   archive cannot name its commit, and refuses before it writes anything.
   ```sh
   cd src-tauri && cargo run --release --example seed_history -j 2 -- \
       --into "$HOME/Library/Application Support/com.ataiva.dibs" --clips 100000 && cd ..
   ```
   To start again from an empty history — after a seed the harness refused as another build's, say —
   quit Dibs and move `~/Library/Application Support/com.ataiva.dibs` to the Trash, then
   launch Dibs, finish the first run and quit it, as in step 1. On the spare account only.
5. **Settle** (up to an hour):
   ```sh
   node scripts/measure-app.mjs --app ~/Applications/Dibs.app --history seeded --settle --out run-settle/
   ```
6. **Seeded history**, ten launches, and cold if possible:
   ```sh
   node scripts/measure-app.mjs --app ~/Applications/Dibs.app --history seeded --runs 10 --out run-100k/
   node scripts/measure-app.mjs --app ~/Applications/Dibs.app --history seeded --runs 10 --cold --out run-100k-cold/
   ```
7. **Look** at the panel once before trusting the numbers: the footer says about 100,000 clips,
   images have thumbnails, and typing "panel" filters.
8. **Render** (and, with `--publish`, write the JSON, this page's table and the README's):
   ```sh
   node scripts/measure-app.mjs --render-from run-empty/ --render-from run-empty-cold/ \
       --render-from run-settle/ --render-from run-100k/ --render-from run-100k-cold/ \
       --publish docs/numbers/<date>.json
   ```
   It names any number past the line where someone should look first — memory settled above 150 MB,
   a keystroke's p95 above 100 ms, capturing more than 2 s after a warm launch, a settle past 30
   minutes — and publishes those only with `--accept-surprises`. A figure over fewer than ten
   launches (the cold row may instead be empty), a length with fewer than thirty paired keystrokes, or
   a missing history, it does not publish at all.

The run folders hold marks (names and times), `ps` listings and `footprint` output — no clip text.
The marks are written only when Dibs is launched with `DIBS_MEASURE` naming a file, which
the harness does with `open --env`; without it, Dibs writes nothing and the page listens to
nothing.
