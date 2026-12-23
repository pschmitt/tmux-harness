import { svelte } from '@sveltejs/vite-plugin-svelte'
import { defineConfig } from 'vite'

export default defineConfig({
  plugins: [svelte()],
  // The page's policy allows no data: fonts or scripts
  build: { assetsInlineLimit: 0 },
})
