import '@testing-library/jest-dom/vitest';
import { configure } from '@testing-library/react';

// waitFor and findBy give up after 1 s by default: a wall-clock bound inside every test that
// waits, which a busy machine misses while the test is right (the EC2 builder under load). A
// ceiling instead, like vitest.config.ts's timeouts, and under them, so a wait that never comes
// true fails with its own assertion rather than as a timeout. No test may lower it to mean
// something; one that must say "at once" says it without a clock.
configure({ asyncUtilTimeout: 15_000 });
