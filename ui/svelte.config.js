import { vitePreprocess } from '@sveltejs/vite-plugin-svelte';

export default {
  preprocess: vitePreprocess(),
  compilerOptions: {
    // Runes only: the legacy `$:` / `export let` syntax is a compile error.
    runes: true,
  },
};
