import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import path from 'node:path';

const host = process.env.TAURI_DEV_HOST;

export default defineConfig(async () => ({
  plugins: [react()],

  resolve: {
    alias: {
      // The generated contracts. Rust is the source of truth; see
      // src-tauri/src/contracts.rs.
      '@dibs/api': path.resolve(__dirname, 'packages/api/src'),
    },
  },

  // Tauri expects a fixed port and fails if it is unavailable.
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host ? { protocol: 'ws', host, port: 1421 } : undefined,
    watch: {
      // Rust rebuilds are not a frontend concern.
      ignored: ['**/src-tauri/**'],
    },
  },
}));
