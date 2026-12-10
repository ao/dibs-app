import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';
import path from 'node:path';

export default defineConfig({
  plugins: [react()],
  resolve: {
    alias: {
      '@dibs/api': path.resolve(__dirname, 'packages/api/src'),
    },
  },
  test: {
    environment: 'jsdom',
    setupFiles: ['./src/test-setup.ts'],
    globals: true,
    // A hang guard, never a bound. No test asserts on wall-clock time (the flaky-test rule), so a
    // timeout only stops a run that would otherwise never end, and it is set far past any test's
    // need: vitest's default of 5 s was reached on the shared EC2 builder by tests that take under
    // a second on an idle one (six at 28d87cb; one at 5.2 s under 96 busy loops, 2026-10-29). The
    // waitFor/findBy ceiling under it is src/test-setup.ts's.
    testTimeout: 60_000,
    hookTimeout: 60_000,
    // `scripts/**/*.test.mjs`: the release and install scripts' decisions (`scripts/lib/`). Each
    // of those files opts into the node environment itself; nothing there renders a DOM.
    include: [
      'src/**/*.{test,spec}.{ts,tsx}',
      'packages/**/*.{test,spec}.{ts,tsx}',
      'scripts/**/*.test.mjs',
    ],
  },
});
