/**
 * Feature files in, Playwright tests out — plus the four refusals that make the
 * suite readable.
 *
 * `40-validation/strategy.md` §7.7 is explicit that the three pending tags must
 * be **reported separately from a pass**, because "a suite that reports 240
 * passing while 90 are skipped is a suite nobody reads twice". So:
 *
 *   * an **undefined step** fails the file at collection time (§7.13). Nothing
 *     runs until every phrasing in every scenario resolves, including in
 *     scenarios that are going to be skipped — a file whose steps do not exist
 *     is a file that cannot run, and discovering that per-scenario at 3am is how
 *     a vocabulary quietly forks;
 *   * a **blocked step** (a phrasing the harness knows and cannot run) is legal
 *     only inside a scenario tagged `@pending-harness` or `@pending-fixture`,
 *     and the tag must be accompanied by a `NEEDS:` comment naming the change;
 *   * **`@fails-today` is asserted to fail** (§7.8). A scenario tagged that way
 *     which passes fails the run, because it means the fix landed and the spec
 *     still says `partial` — the drift the manifest exists to catch;
 *   * a scenario with **no criterion reference** is refused (§7.3): the manifest
 *     carries one row per scenario, so an unnamed scenario is a row that cannot
 *     be generated.
 */
import { readdirSync, statSync } from 'node:fs';
import path from 'node:path';
import { expect, test } from '@playwright/test';
import { parseFeature, type Feature, type Scenario } from './gherkin';
import { findStep, runStep } from './steps';
import { World } from './world';

// `DIBS-###` or `DIBS-M##`. The `M` series is the dibs-only one — capabilities no measured
// rival has — and until 2026-09-30 both of these read `\d{3}`, so **no dibs-only
// capability could own a feature file or name a scenario.** That is not a style rule it was
// failing; it made a whole id series unable to reach Tier 1 at all, and it blocked `T-05.4`
// and `T-05.2`, whose subject is `DIBS-M54`. Found by the stream that wanted a scenario for
// it and had to cite a neighbouring capability instead.
//
// Written as an alternation rather than `M?\d{2,3}` on purpose: the two shapes have
// different widths (`DIBS-001`, `DIBS-M01`) and a loose pattern would accept `DIBS-M123` and
// `DIBS-12`, neither of which this suite issues. `00-meta/ID-REGISTER.tsv` is the authority
// for the `M` series.
const ID = String.raw`DIBS-(?:M\d{2}|\d{3})`;
const CRITERION = new RegExp(String.raw`\[${ID} #\d+\]`);
const FILE_NAME = new RegExp(String.raw`^${ID}-[a-z0-9-]+\.feature$`);
const PENDING = ['@pending-harness', '@pending-fixture'] as const;

function featureFiles(root: string): string[] {
  const found: string[] = [];
  for (const entry of readdirSync(root)) {
    if (entry.startsWith('_') || entry.startsWith('__')) continue;
    const full = path.join(root, entry);
    if (statSync(full).isDirectory()) found.push(...featureFiles(full));
    else if (entry.endsWith('.feature')) found.push(full);
  }
  return found.sort();
}

function pendingTag(scenario: Scenario): string | null {
  return PENDING.find((tag) => scenario.tags.includes(tag)) ?? null;
}

/** Everything that must hold before a single browser is launched. */
function validate(feature: Feature): void {
  const base = path.basename(feature.path);
  if (!FILE_NAME.test(base)) {
    throw new Error(
      `${feature.path}: a feature file is features/<domain>/DIBS-###-<slug>.feature, one per capability ` +
        '(strategy.md §7.2)',
    );
  }
  if (feature.scenarios.length === 0) throw new Error(`${feature.path}: no scenarios`);

  for (const scenario of feature.scenarios) {
    const where = `${feature.path}:${scenario.line}`;
    if (!CRITERION.test(scenario.name)) {
      throw new Error(`${where}: "${scenario.name}" carries no [DIBS-### #n] criterion reference (strategy.md §7.3)`);
    }
    const pending = pendingTag(scenario);
    for (const step of scenario.steps) {
      const found = findStep(step.text);
      if (found === null) {
        throw new Error(
          `${feature.path}:${step.line}: undefined step — ${step.written} ${step.text}\n` +
            '  The step vocabulary is finite and shared (strategy.md §7.13). Add it to ' +
            'features/_support/steps.ts, which is a harness change, or reword the scenario.',
        );
      }
      if (found.definition.run === null && pending === null) {
        throw new Error(
          `${feature.path}:${step.line}: this step is blocked and the scenario carries no pending tag.\n` +
            `  ${found.definition.blocked}\n` +
            '  Tag the scenario @pending-fixture or @pending-harness and name the change in a NEEDS: comment.',
        );
      }
    }
    if (pending !== null && !scenario.comments.some((comment) => comment.includes('NEEDS:'))) {
      throw new Error(
        `${where}: ${pending} with no "NEEDS:" comment naming the change it waits on ` +
          '(40-validation/proof/clipboard-search.feature:59-61)',
      );
    }
  }

  // A capture nobody takes is decoration with a baseline attached — and a
  // baseline nothing asserts against is exactly what screenshot-policy §1 calls
  // the thing that proves nothing after two bulk refreshes.
  for (const [name] of feature.captures) {
    const taken = feature.scenarios.some((scenario) =>
      scenario.steps.some((step) => step.text === `the capture "${name}" matches its baseline`),
    );
    if (!taken) {
      throw new Error(
        `${feature.path}: capture "${name}" is declared and no scenario takes it. Either add ` +
          `\`Then the capture "${name}" matches its baseline\` or delete the block (AGENTS.md §1.8).`,
      );
    }
  }
}

export function registerFeatures(root: string): void {
  const files = featureFiles(root);
  if (files.length === 0) throw new Error(`no .feature files under ${root}`);

  for (const file of files) {
    const feature = parseFeature(file);
    validate(feature);
    const domain = path.basename(path.dirname(file));
    const relative = path.relative(path.resolve(root, '..'), file);

    test.describe(`${domain} — ${feature.name}`, () => {
      for (const scenario of feature.scenarios) {
        const pending = pendingTag(scenario);
        const failsToday = scenario.tags.includes('@fails-today');
        const title = scenario.name;

        test(title, async ({ page }, testInfo) => {
          testInfo.annotations.push({ type: 'feature', description: relative });
          for (const tag of scenario.tags) testInfo.annotations.push({ type: 'tag', description: tag });

          if (pending !== null) {
            const reasons = scenario.steps
              .map((step) => findStep(step.text)?.definition.blocked)
              .filter((reason): reason is string => reason !== null && reason !== undefined);
            const reason = `${pending}: ${[...new Set(reasons)].join(' | ') || 'see the NEEDS: comment'}`;
            testInfo.annotations.push({ type: 'pending', description: reason });
            test.skip(true, reason);
            return;
          }

          const world = new World(page, testInfo);
          const ctx = { world, captures: feature.captures, domain };

          if (!failsToday) {
            for (const step of scenario.steps) {
              await test.step(`${step.written} ${step.text}`, async () => {
                await runStep(ctx, step);
              });
            }
            return;
          }

          // §7.8. The steps are run for real and the *failure* is the assertion.
          let failure: unknown = null;
          for (const step of scenario.steps) {
            try {
              await runStep(ctx, step);
            } catch (error) {
              failure = error;
              break;
            }
          }
          expect(
            failure,
            `this scenario is tagged @fails-today and every step passed. If the fix has landed, drop the ` +
              `tag and move the capability off 'partial' in the same change — that drift is what the ` +
              'manifest exists to catch (strategy.md §7.8).',
          ).not.toBeNull();
          const first = String(failure instanceof Error ? failure.message : failure).split('\n')[0];
          testInfo.annotations.push({ type: 'fails-today', description: `${title} — ${first}` });
        });
      }
    });
  }
}
