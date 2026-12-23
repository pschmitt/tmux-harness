// Keeps the page itself, so that the installed app starts without a network.
// What the daemon says is never kept: requests to it are not touched here.
const SHELL = 'shell'

self.addEventListener('install', () => self.skipWaiting())
self.addEventListener('activate', (event) => event.waitUntil(self.clients.claim()))

self.addEventListener('fetch', (event) => {
  const { request } = event
  const url = new URL(request.url)
  if (request.method !== 'GET' || url.origin !== location.origin) return
  // The network first: it has the newest page, and the sign-in
  if (url.pathname === '/' && request.mode === 'navigate') event.respondWith(fetch(request).catch(() => kept('/')))
  // Their names change with their content
  else if (url.pathname.startsWith('/assets/')) event.respondWith(caches.match(url.pathname).then((hit) => hit ?? fetch(request)))
  else if (url.pathname === '/logo.svg') event.respondWith(fetch(request).catch(() => kept('/logo.svg')))
})

const kept = async (path) => (await caches.match(path)) ?? Response.error()

self.addEventListener('message', (event) => {
  if (Array.isArray(event.data?.keep)) event.waitUntil(keep(event.data.keep))
})

/** Replaces what is kept by the page and the files it loaded. */
async function keep(files) {
  const page = await fetch('/', { redirect: 'manual' })
  // Signed out meanwhile
  if (!page.ok) return
  const cache = await caches.open(SHELL)
  await Promise.all(files.map(async (file) => (await cache.match(file)) ?? cache.add(file)))
  await cache.put('/', page)
  for (const { url } of await cache.keys()) {
    const { pathname } = new URL(url)
    if (pathname !== '/' && !files.includes(pathname)) await cache.delete(url)
  }
}

self.addEventListener('notificationclick', (event) => {
  event.notification.close()
  event.waitUntil(show(event.notification.data?.id))
})

async function show(id) {
  const [page] = await self.clients.matchAll({ type: 'window' })
  if (!page) return self.clients.openWindow(id ? `/#/s/${encodeURIComponent(id)}` : '/')
  await page.focus()
  page.postMessage({ open: id })
}
