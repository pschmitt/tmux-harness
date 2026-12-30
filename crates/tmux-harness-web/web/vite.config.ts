import { svelte } from '@sveltejs/vite-plugin-svelte'
import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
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

/**
 * `src/look.js` runs before the first picture, as a classic script in the head: a module would come after it, and the
 * page's policy allows no script in the HTML itself. Named by its content, as all that the browser keeps for good.
 */
const look = (): Plugin => {
  const source = readFileSync(new URL('src/look.js', import.meta.url), 'utf8')
  const fileName = `assets/look-${createHash('sha256').update(source).digest('hex').slice(0, 8)}.js`
  let built = false
  return {
    name: 'look',
    configResolved: (config) => void (built = config.command === 'build'),
    generateBundle() { this.emitFile({ type: 'asset', fileName, source }) },
    transformIndexHtml: () => [{ tag: 'script', attrs: { src: built ? `/${fileName}` : '/src/look.js' }, injectTo: 'head-prepend' }],
  }
}

export default defineConfig({
  plugins: [svelte(), look(), worker()],
  // The page's policy allows no data: fonts or scripts
  build: { assetsInlineLimit: 0 },
})
