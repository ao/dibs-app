// @vitest-environment node
/**
 * `scripts/lib/mac-only-tests.mjs`: which library tests the Mac has to run itself. The EC2 builder
 * runs the whole suite on Linux; what Linux cannot compile — `platform::macos`, and every
 * `#[cfg(target_os = "macos")]` test elsewhere — is the difference between the two lists, worked
 * out rather than written down, so a new macOS-only test is in the Mac's run the day it exists.
 */
import { describe, expect, it } from 'vitest';
import { macOnly, parseTestList } from './mac-only-tests.mjs';

const LIST = `     Running unittests src/lib.rs (target/debug/deps/dibs_lib-1)
actions::calc::tests::adds: test
files::tests::an_alias_is_told_by_its_finder_flags: test
platform::macos::clipboard::tests::reads_types_first: test
platform::macos::paster::tests::secure_input_only_logs: test
store::bench_like: bench

4 tests, 1 benchmark
`;

describe('parseTestList', () => {
  it('reads the names cargo test -- --list prints, tests only', () => {
    expect(parseTestList(LIST)).toEqual([
      'actions::calc::tests::adds',
      'files::tests::an_alias_is_told_by_its_finder_flags',
      'platform::macos::clipboard::tests::reads_types_first',
      'platform::macos::paster::tests::secure_input_only_logs',
    ]);
  });
});

describe('macOnly', () => {
  const linux = {
    suite: 'rust',
    tests: {
      'src/lib.rs | actions::calc::tests::adds': 'passed',
      'tests/architecture.rs | files::tests::an_alias_is_told_by_its_finder_flags': 'passed',
    },
  };

  it('is the library tests the Linux run did not have', () => {
    expect(macOnly(parseTestList(LIST), linux)).toEqual([
      // In another binary on Linux, which says nothing about the library's own copy.
      'files::tests::an_alias_is_told_by_its_finder_flags',
      'platform::macos::clipboard::tests::reads_types_first',
      'platform::macos::paster::tests::secure_input_only_logs',
    ]);
  });

  it('is empty when the lists agree', () => {
    expect(macOnly(['a::b'], { suite: 'rust', tests: { 'src/lib.rs | a::b': 'ignored' } })).toEqual([]);
  });
});
