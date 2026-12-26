import { svelte } from '@sveltejs/vite-plugin-svelte'
import { build, defineConfig, type Plugin } from 'vite'

/** The service worker: one classic script of its own at `/sw.js`, which shares some modules with the page. */
const worker = (): Plugin => ({
  name: 'service-worker',
  apply: 'build',
  async closeBundle() {
    await build({
      configFile: false,
      publicDir: false,
      logLevel: 'warn',
      build: { emptyOutDir: false, rollupOptions: { input: 'src/sw.js', output: { format: 'iife', entryFileNames: 'sw.js' } } },
    })
  },
})

export default defineConfig({
  plugins: [svelte(), worker()],
  // The page's policy allows no data: fonts or scripts
  build: { assetsInlineLimit: 0 },
})
