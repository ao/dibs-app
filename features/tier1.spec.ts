/**
 * The one spec file Playwright collects. Everything it runs is generated from
 * the `.feature` files beside it, so a scenario is added by writing Gherkin and
 * never by writing a test.
 *
 * `features/_support/` holds the whole runtime: the parser, the finite step
 * vocabulary, the capture rules and the tag semantics. Read
 * `features/README.md` first — it is two pages and it says how to run this.
 */
import path from 'node:path';
import { registerFeatures } from './_support/runner';

registerFeatures(path.resolve(import.meta.dirname));
