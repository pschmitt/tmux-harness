// Keeps the conversations in this browser as they were last seen, with their images, to read them without a network.
// Those that are opened, and those that came to an end or ask something while the page is looked at.

import { account } from './account.svelte'
import { ApiError, call, session } from './api'
import { adoptItem, hostOf } from './hosts'
import { outbox } from './outbox.svelte'
import { prefs } from './prefs.svelte'
import { sessions, type Look } from './sessions.svelte'
import { starts } from './starts.svelte'
import { IMAGES, all, del, get, put, wipe } from './store'
import type { Item, Page, Session } from './types'

export interface Talk {
  id: string
  items: Item[]
  /** Of the session, when this was fetched. */
  since?: number
  /** In Unix milliseconds. */
  at: number
}
export interface List extends Look { id: string; label: string; sessions: Session[]; at: number }

const TALKS = 40
const ITEMS = 80
const LARGEST = 10 * 1024 * 1024
const ALL_IMAGES = 200 * 1024 * 1024

const imagesOf = (items: Item[]) => items.flatMap((i) => ('images' in i ? (i.images ?? []) : [])).map((i) => i.url)
export const clock = (at: number) => new Date(at).toLocaleString([], Date.now() - at < 12 * 3600_000 ? { hour: '2-digit', minute: '2-digit' } : { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' })

class Offline {
  /** The kept conversations, and the `since` of each. */
  #kept?: Map<string, number | undefined>
  #timer: ReturnType<typeof setTimeout> | undefined
  #working = false

  talk(id: string) { return get<Talk>('talks', id) }

  async keep(id: string, items: Item[]) {
    if (!prefs.offline || !items.length) return
    const since = sessions.find(id)?.since
    const talk: Talk = { id, items: items.slice(-ITEMS), since, at: Date.now() }
    await put('talks', talk)
    this.#kept?.set(id, since)
    await this.#images(talk)
  }

  /** The list has changed: soon, and together with what else changes. */
  look() {
    if (prefs.offline) this.#timer ??= setTimeout(() => { this.#timer = undefined; void this.sync() }, 5000)
  }

  async sync() {
    if (!prefs.offline || this.#working) return
    this.#working = true
    try {
      for (const h of sessions.hosts) {
        if (h.link === 'live') await put('lists', { id: h.name, label: h.label, color: h.color, icon: h.icon, sessions: sessions.all.filter((s) => s.host === h.name), at: Date.now() } satisfies List)
      }
      this.#kept ??= new Map((await all<Talk>('talks')).map((t) => [t.id, t.since]))
      const saves = (navigator as { connection?: { saveData?: boolean } }).connection?.saveData
      // An open one keeps itself
      const news = sessions.all.filter((s) => ['done', 'waiting', 'error'].includes(s.state ?? '') && s.since !== this.#kept!.get(s.id) && !outbox.views.has(s.id))
      for (const { id } of news) {
        if (document.hidden || saves || sessions.on(hostOf(id))?.link !== 'live') continue
        try {
          const page = await call<Page>('GET', `${session(id)}/messages?limit=60&turns=2&compact=1&maxBody=600`)
          await this.keep(id, page.items.map((i) => adoptItem(hostOf(id), i)))
          // Nothing said yet; not again before that changes
          if (!page.items.length) this.#kept.set(id, sessions.find(id)?.since)
        } catch (error) {
          if (!(error instanceof ApiError)) return
        }
      }
      if (news.length) await this.#tidy()
    } finally {
      this.#working = false
    }
  }

  async #images(talk: Talk) {
    if (!('caches' in window)) return
    const cache = await caches.open(IMAGES)
    for (const url of new Set(imagesOf(talk.items))) {
      if (!url.startsWith('/') || (await cache.match(url, { ignoreVary: true }))) continue
      try {
        const response = await fetch(url, { redirect: 'error' })
        if (response.ok && Number(response.headers.get('content-length') ?? 0) <= LARGEST) await cache.put(url, response)
      } catch {
        // No network, or no room; the next time
        return
      }
    }
  }

  /** Only so many conversations, and no image that none of them shows. */
  async #tidy() {
    const talks = (await all<Talk>('talks')).sort((a, b) => b.at - a.at)
    for (const { id } of talks.slice(TALKS)) {
      await del('talks', id)
      this.#kept?.delete(id)
    }
    if (!('caches' in window)) return
    const cache = await caches.open(IMAGES)
    const wanted = new Set(talks.slice(0, TALKS).flatMap((t) => imagesOf(t.items)))
    let left = ALL_IMAGES
    for (const url of wanted) {
      const size = Number((await cache.match(url, { ignoreVary: true }))?.headers.get('content-length') ?? 0)
      if (size > left) wanted.delete(url)
      else left -= size
    }
    for (const request of await cache.keys()) if (!wanted.has(new URL(request.url).pathname)) await cache.delete(request)
  }

  async set(on: boolean) {
    prefs.offline = on
    localStorage.setItem('offline', on ? 'on' : 'off')
    if (on) return this.sync()
    this.#kept = undefined
    await wipe(['talks', 'lists'])
  }

  /** What to say of the connection while there is none. */
  get says() {
    const n = outbox.waiting + starts.waiting
    const what = account.down ? 'The server does not answer.' : sessions.asOf ? 'No connection.' : 'Connection lost.'
    return [
      `${what} ${sessions.asOf ? `This is from ${clock(sessions.asOf)}.` : 'Trying again.'}`,
      n ? `${n} ${n === 1 ? 'prompt goes' : 'prompts go'} out once it is back.` : navigator.onLine && !account.down ? 'If it stays away, reload to sign in.' : '',
    ].filter(Boolean).join(' ')
  }
}
export const offline = new Offline()
