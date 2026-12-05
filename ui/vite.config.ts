import { svelte } from '@sveltejs/vite-plugin-svelte';
import tailwindcss from '@tailwindcss/vite';
import { svelteTesting } from '@testing-library/svelte/vite';
import { defineConfig } from 'vitest/config';
import { uiLicenses } from './scripts/licenses.mjs';

// The hub serves the build from its root with relative asset URLs (ADR-0005).
export default defineConfig({
  base: './',
  plugins: [tailwindcss(), svelte(), svelteTesting(), uiLicenses()],
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    sourcemap: false,
    // Fails loudly instead of silently growing past the 500 KB budget (see `pnpm size`).
    chunkSizeWarningLimit: 400,
  },
  server: {
    host: '127.0.0.1',
    port: 5173,
    strictPort: true,
    hmr: { host: '127.0.0.1', clientPort: 5173 },
    proxy: {
      '/api': { target: 'http://127.0.0.1:6274', ws: true, changeOrigin: false },
    },
  },
  test: {
    environment: 'jsdom',
    include: ['src/**/*.test.ts'],
    setupFiles: ['src/test-setup.ts'],
  },
});
