// Keeps the page itself, so that the installed app starts without a network.
// What the daemon says is never kept: requests to it are not touched here.
const SHELL = 'shell'

self.addEventListener('install', () => self.skipWaiting())
self.addEventListener('activate', (event) => event.waitUntil(self.clients.claim()))

self.addEventListener('fetch', (event) => {
  const { request } = event
  const url = new URL(request.url)
  if (request.method === 'POST' && url.origin === location.origin && url.pathname === '/share') return event.respondWith(share(request))
  if (request.method !== 'GET' || url.origin !== location.origin) return
  // The network first: it has the newest page, and the sign-in
  if (url.pathname === '/' && request.mode === 'navigate') event.respondWith(fetch(request).catch(() => kept('/')))
  // Their names change with their content
  else if (url.pathname.startsWith('/assets/')) event.respondWith(caches.match(url.pathname).then((hit) => hit ?? fetch(request)))
  else if (url.pathname === '/logo.svg') event.respondWith(fetch(request).catch(() => kept('/logo.svg')))
})

const kept = async (path) => (await caches.match(path)) ?? Response.error()

/**
 * Another app shared something with the installed one (`share_target`). It never goes to the server from here:
 * the page asks for the conversation, and reads and deletes this (lib/shared.svelte.ts).
 */
async function share(request) {
  const form = await request.formData()
  await caches.delete('shared')
  const cache = await caches.open('shared')
  const files = form.getAll('files').filter((file) => file instanceof File && file.size)
  await Promise.all(files.map((file, i) => cache.put(`/shared/${i}`, new Response(file, {
    headers: { 'content-type': file.type || 'application/octet-stream', 'x-name': encodeURIComponent(file.name) },
  }))))
  const text = [...new Set(['title', 'text', 'url'].map((key) => form.get(key)).filter(Boolean))].join('\n')
  if (text && !files.length) await cache.put('/shared/text', new Response(text))
  return Response.redirect('/', 303)
}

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

// From the gateway, for a page that is closed or asleep (src/push.rs)
self.addEventListener('push', (event) => event.waitUntil(told(event.data?.json() ?? {})))

async function told(notice) {
  const pages = await self.clients.matchAll({ type: 'window', includeUncontrolled: true })
  // One that is looked at rings by itself
  if (!notice.test && pages.some((page) => page.visibilityState === 'visible')) return
  await self.registration.showNotification(notice.title ?? 'tmux-harness', {
    body: notice.body, icon: '/icon-192.png', data: notice,
    // The next one of the conversation takes its place, and is heard again
    tag: notice.id ?? 'gateway', renotify: true,
    actions: (notice.dialog && notice.verdicts) || [],
  })
}

self.addEventListener('pushsubscriptionchange', (event) => event.waitUntil(renew()))

/** The browser gave the push service up for another address. */
async function renew() {
  const { key } = await (await fetch('/push')).json()
  if (!key) return
  const subscription = await self.registration.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: key })
  await post('/push/subscribe', subscription)
}

const post = (path, body) => fetch(path, { method: 'POST', redirect: 'error', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) })

self.addEventListener('notificationclick', (event) => {
  event.notification.close()
  const notice = event.notification.data ?? {}
  event.waitUntil(event.action && notice.dialog ? answer(notice, event.action) : show(notice.id))
})

/** Allow or Deny. The daemon takes it for this very question only; if that is over, or one is signed out, the page tells. */
async function answer({ id, dialog }, action) {
  const slash = id.indexOf('/')
  const host = slash < 0 ? '' : `/h/${encodeURIComponent(id.slice(0, slash))}`
  const path = `${host}/v1/sessions/${encodeURIComponent(id.slice(slash + 1))}/respond`
  const taken = await post(path, { action, dialogId: dialog }).then((response) => response.ok, () => false)
  if (!taken) await show(id)
}

async function show(id) {
  const [page] = await self.clients.matchAll({ type: 'window' })
  if (!page) return self.clients.openWindow(id ? `/#/s/${encodeURIComponent(id)}` : '/')
  await page.focus()
  page.postMessage({ open: id })
}
