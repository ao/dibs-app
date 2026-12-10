# Tier 1 — the Gherkin suite over `npm run dev:web`

```sh
npm run test:web                          # the whole suite
npm run test:web -- --grep 'DIBS-066'      # one capability
npm run test:web -- --headed              # watch it happen
```

It needs no network, no permissions, no signing identity and no Mac-specific setup — that is
what makes it the one tier every parallel session can run
(`dibs-spec/00-meta/2026-09-22-spec-suite-design.md` decision 3). It starts its own vite on
**port 1425** so it never fights the 1420 server another stream is probably running.

The contract it implements is `dibs-spec/40-validation/`: `strategy.md` §7 (fourteen
requirements), `screenshot-policy.md` (what a capture may claim), `fixture-contract.md` (what
`Given` can mean). Read those before adding a scenario; this file is only how to drive it.

## What the output means

**The numbers below are an ILLUSTRATION OF THE FORMAT and are not this suite's counts.** They were
real once, they sum to 14, and the suite has outgrown them more than once since — so they are labelled
rather than updated, because a count written here is a second place for a number to drift
(`00-meta/authoring-rules.md` §11.71) and the only count that is ever right is the one the run prints.
For the shape of the corpus without starting a browser:

```
$ grep -c '^\s*Scenario:' features/*/*.feature   # per file
$ ls features/*/*.feature | wc -l                # files, one per capability (§7.2)
```

```
   10  passed — runnable today, green              ← ILLUSTRATIVE, not a count
    0  FAILED
    2  @fails-today — red on purpose; the capability is `partial` and this is the fix's spec
    0  @pending-fixture — needs a fixture that does not exist
    2  @pending-harness — needs a named src/ipc/mock.ts change
```

Five buckets, because a suite that reports one number stops being read (`strategy.md` §7.7).
Every skip prints the declaration that would unblock it. `@fails-today` is **asserted to
fail**: a scenario tagged that way which passes fails the run, because it means the fix landed
and the spec still calls the capability `partial` (§7.8).

Under the buckets the run prints every capture's `not-proof-of`, so a green screenshot is never
read as more than it is.

**⚠ `0 FAILED` IS NOT CURRENTLY TRUSTWORTHY ON ITS OWN. CHECK THE EXIT CODE.** The reporter prints five
zeroes for a run that collected nothing and still exits 1 — an undefined step, a bad filename or a
blocked step without a pending tag throws in `validate()` before any scenario runs, and the buckets then
describe an empty run rather than a passing one. It is a known open defect (`dibs-spec/CONTINUE.md`'s
*"Specified and unowned, app"* queue, and `dibs-spec/50-tickets/TKT-076-*.md`). Until it is fixed,
`npm run test:web; echo $?` is the only honest reading, and a `0 FAILED` beside a non-zero exit means
the collection failed.

## Adding a scenario

1. `features/<domain>/MAG-###-<slug>.feature`, one file per capability (§7.2). The filename
   shape is enforced.
2. The scenario name ends with `[MAG-### #n]` (§7.3). Enforced — the manifest carries one row
   per scenario, so an unnamed scenario is a row nobody can generate.
3. Use the existing step phrasings. The vocabulary is **finite and shared** (§7.13): an
   unrecognised phrasing fails the whole run at collection time with the file and line, before
   a browser opens. Adding a phrasing is a harness change in `_support/steps.ts`, deliberately.
4. If a step cannot run yet, register it with `blocked(pattern, reason)` rather than writing a
   passing stub. Then the scenario must carry `@pending-fixture` or `@pending-harness` **and** a
   `# NEEDS:` comment naming the change — all three are enforced, so a blocked claim cannot be
   mistaken for a covered one.

## Adding a capture

Declare it as a `### capture:` comment block beside the scenario that takes it, then
`Then the capture "<name>" matches its baseline`. Sixteen fields, all required:

```
route viewport theme dpr media supports state caret clock crop pinned computed
must-not-pin proves "human sees" not-proof-of          (plus optional: contains)
```

Fifteen are `00-meta/capability-template.md`'s. **`clock` is the sixteenth and this harness
added it**: a clipboard row's timestamp is relative for its first seven days
(`src/surfaces/clipboard/format.ts:147-150`), so with the real clock a row reads `9d ago` today
and `10d ago` tomorrow and every baseline containing a row rots inside a week. The page's clock
is pinned; the harness asserts the gap to the fixture clock is wide enough that no row can
render a relative time.

Nothing in a capture block is advisory. The harness refuses, with the rule cited:

- a value in both `pinned` and `must-not-pin` — §4, the capture would pass by construction;
- a `must-not-pin` variable that is no longer arriving from the route's own `textSizeStyle` —
  so deleting the derivation fails the capture instead of silently moving it to the token-file
  fallback;
- `not-proof-of: none` — §8, every capture states one thing its image cannot establish;
- a viewport under the shipped window's `minWidth` 420 without `narrow-layout-under-test: yes`;
- a declared `theme`, `dpr`, `media`, `supports` or `clock` that the page does not actually
  match — the axes are checked, not trusted;
- `caret: cropped out` when the focused field overlaps the crop (§9), `caret: under test` at
  all (§9 answer 3 has no mechanism yet);
- a `contains:` selector that has moved outside the crop — a crop is an assertion about
  position too, so the failure says that rather than going blank.

## Regenerating a baseline

There is no `--update-all`, on purpose (`screenshot-policy.md` §10.2): a command that refreshes
every image is how a suite stops being evidence. Name each capture:

```sh
DIBS_BASELINE=DIBS-066--one-hit-row npm run test:web -- --update-snapshots
```

Anything not named is refused. Put the before and after images in the change description, say
which criterion changed, and fix the spec in the same commit (`AGENTS.md` §4).

## Where things are

| Path | Holds |
|---|---|
| `features/<domain>/*.feature` | the scenarios |
| `features/<domain>/__baselines__/` | the committed PNGs, axes in the filename |
| `features/_support/gherkin.ts` | the parser, for exactly the subset this repo writes |
| `features/_support/steps.ts` | the step vocabulary, and the blocked phrasings with reasons |
| `features/_support/world.ts` | the page, the wire recorder, the fixed clock, the readers |
| `features/_support/captures.ts` | the sixteen fields and every refusal above |
| `features/_support/runner.ts` | feature files → Playwright tests, and the four collection-time refusals |
| `features/_support/warm.ts` | one throwaway page load so no scenario pays vite's cold start |
| `tmp-tier1/` | traces, failure screenshots, `results.json`. Gitignored via `/tmp-*` |

## Two things to know before debugging a failure

**The wire recorder is the app's own.** `mockCalls()` (`src/ipc/mock.ts:95-97`) is a module
export, not a global, so `world.ts` imports the exact URL the app's own `import('./mock')`
fetched — read off the network request, because `page.clock.setFixedTime` replaces the page's
`performance` object and its `getEntriesByType('resource')` answers with an empty array.
Importing the bare path would hand back a second module instance that records nothing and
answers "no calls" to every question, so the bridge asserts the log is non-empty before any
scenario reads it.

**A flake is a missing axis, not a retry.** `retries: 0`. If an image moves and the cause is
not in `screenshot-policy.md` §10.3's table, the fix is a new axis in that document — not a
looser threshold.
