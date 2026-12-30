// Keeps the page itself, so that the installed app starts without a network, and serves the images that
// the page has put aside (lib/offline.svelte.ts). Other requests to the daemon are not touched here.
import { alone, deliver, settle } from './lib/deliver'
import { assetsOf, firstOf } from './lib/shell'
import { IMAGES, all, get, put } from './lib/store'

const SHELL = 'shell'

self.addEventListener('install', (event) => {
  self.skipWaiting()
  // A phone takes 150 ms to start this worker. Where the browser can (Chromium), it gets the page's files without it,
  // and asks the server for the page meanwhile; what is below is for when that fails, and for the others
  event.waitUntil(event.addRoutes?.([
    { condition: { urlPattern: new URLPattern({ pathname: '/assets/*', baseURL: location.origin }) }, source: { cacheName: SHELL } },
    { condition: { urlPattern: new URLPattern({ pathname: '/', baseURL: location.origin }), requestMode: 'navigate', requestMethod: 'GET' }, source: 'race-network-and-fetch-handler' },
  ]).catch(() => {}))
})
self.addEventListener('activate', (event) => event.waitUntil(self.clients.claim()))

self.addEventListener('fetch', (event) => {
  const { request } = event
  const url = new URL(request.url)
  if (request.method === 'POST' && url.origin === location.origin && url.pathname === '/share') return event.respondWith(share(request))
  if (request.method !== 'GET' || url.origin !== location.origin) return
  // The network first: it has the newest page, and the sign-in
  if (url.pathname === '/' && request.mode === 'navigate') event.respondWith(page(event))
  // Named by their content
  else if (/^(\/h\/[^/]+)?\/v1\/images\//.test(url.pathname)) event.respondWith(caches.match(request, { cacheName: IMAGES, ignoreVary: true }).then((hit) => hit ?? fetch(request)))
  // Their names change with their content
  else if (url.pathname.startsWith('/assets/')) event.respondWith(caches.match(url.pathname).then((hit) => hit ?? fetch(request)))
  else if (url.pathname === '/logo.svg') event.respondWith(live(request, '/logo.svg'))
})

/** How long the page waits for the server once it was here before: a VPN that is off or a bad line would keep it for minutes. */
const PATIENCE = 400

/** The page from the server if it is quick, else the one that is kept. A newer one that comes later is there the next time. */
async function page(event) {
  const kept = await caches.match('/')
  if (!kept) return fetch(event.request)
  const live = fetch(event.request).then((response) => (response.status < 500 ? response : undefined), () => undefined)
  const first = await firstOf(live, PATIENCE)
  if (first) return first
  event.waitUntil(live.then((late) => late?.ok && adopt(late)))
  return kept
}

/** Keeps this page with what it names; the rest it asks for when it runs, and then it is kept too. */
async function adopt(page) {
  const cache = await caches.open(SHELL)
  await Promise.all(assetsOf(await page.clone().text()).map(async (file) => (await cache.match(file)) ?? cache.add(file)))
  await cache.put('/', page)
}

/** From the server, else what is kept: without a network, and when a proxy says that the server is down. */
async function live(request, path) {
  const response = await fetch(request).catch(() => Response.error())
  if (response.type !== 'error' && response.status < 500) return response
  return (await caches.match(path)) ?? response
}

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
  // The one that runs was kept, and the server has a newer one by now
  if (assetsOf(await page.clone().text()).some((file) => !files.includes(file))) return adopt(page)
  const cache = await caches.open(SHELL)
  await Promise.all(files.map(async (file) => (await cache.match(file)) ?? cache.add(file)))
  await cache.put('/', page)
  for (const { url } of await cache.keys()) {
    const { pathname } = new URL(url)
    if (pathname !== '/' && !files.includes(pathname)) await cache.delete(url)
  }
}

// There is a network again, and prompts wait. Browsers without Background Sync send them once the page is open.
self.addEventListener('sync', (event) => { if (event.tag === 'outbox') event.waitUntil(sendWaiting()) })

async function sendWaiting() {
  const pages = await self.clients.matchAll({ type: 'window' })
  // One that is looked at does it itself
  if (pages.some((page) => page.visibilityState === 'visible')) return
  const entries = (await all('outbox')).filter((e) => e.state === 'waiting').sort((a, b) => a.at - b.at)
  const left = await Promise.all([...new Set(entries.map((e) => e.to))].map((to) => alone(to, async () => {
    for (const { id } of entries.filter((e) => e.to === to)) {
      const entry = await get('outbox', id)
      if (entry?.state !== 'waiting') continue
      const result = await deliver(entry, (e) => put('outbox', e))
      const now = await settle(entry, result)
      if ('later' in result || 'moved' in result) return true
      if (now) await self.registration.showNotification('Prompt not sent', { body: now.text, icon: '/icon-192.png', data: { id: now.to }, tag: now.id }).catch(() => {})
    }
  }, true)))
  // Then the browser tries again later
  if (left.some(Boolean)) throw new Error('Some prompts still wait')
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
