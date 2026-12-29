// The end of the conversations beside the open one, and of those that were just open: what a swipe pulls in
// and what one begins with, until its own have come.
import { SvelteMap } from 'svelte/reactivity'
import { call, session as path } from './api'
import { adoptItem, hostOf } from './hosts'
import { sessions } from './sessions.svelte'
import type { Item, Page } from './types'

const CONVERSATIONS = 8
const ITEMS = 60

class Near {
  #kept = new SvelteMap<string, { items: Item[]; mark: string; at: number }>()
  #busy = new Set<string>()

  /** Changes with each turn. */
  #mark(id: string) {
    const s = sessions.find(id)
    return `${s?.state} ${s?.since}`
  }

  of(id: string) { return this.#kept.get(id)?.items }

  put(id: string, items: Item[]) {
    if (!items.length) return
    this.#kept.delete(id)
    this.#kept.set(id, { items: items.slice(-ITEMS), mark: this.#mark(id), at: Date.now() })
    for (const [old] of this.#kept) if (this.#kept.size > CONVERSATIONS) this.#kept.delete(old)
  }

  /** `fresh`: it is about to be seen, so what is said within a turn counts too. */
  async load(id: string, fresh = false) {
    const had = this.#kept.get(id)
    if (this.#busy.has(id) || sessions.on(hostOf(id))?.link !== 'live') return
    if (had?.mark === this.#mark(id) && !(fresh && sessions.find(id)?.state === 'working' && Date.now() - had.at > 5000)) return
    this.#busy.add(id)
    try {
      const page = await call<Page>('GET', `${path(id)}/messages?limit=60&turns=2&compact=1&maxBody=600`)
      this.put(id, page.items.map((i) => adoptItem(hostOf(id), i)))
    } catch {
      // It says so itself once it is open
    } finally {
      this.#busy.delete(id)
    }
  }
}
export const near = new Near()
