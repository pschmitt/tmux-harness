import { call, pause } from './api'
import { at, daemon } from './hosts'
import { keyOf } from './recorded'
import { sessions } from './sessions.svelte'
import type { Recorded } from './types'

export interface Said { key: string; host: string; item: Recorded }

/** Shorter ones are in nearly every conversation. */
export const LEAST = 3
/** Each answers within about 3 seconds, with what it found so far. */
const ROUNDS = 3
const PER_HOST = 8

/** What was said in the conversations of all hosts, for the palette. Each host answers for itself. */
export class SaidSearch {
  /** In the order it came, so that nothing moves below the pointer. */
  found = $state.raw<Said[]>([])
  /** The hosts that are still looking. */
  busy = $state(0)
  /** The names of those that did not answer. */
  silent = $state.raw<string[]>([])
  /** What `found` was looked for with. */
  query = $state('')
  #stop = new AbortController()

  look(typed: string) {
    this.stop()
    const query = typed.trim()
    this.found = []
    this.silent = []
    this.query = query
    if (query.length < LEAST) return
    const hosts = sessions.hosts.filter((h) => h.link === 'live')
    const { signal } = (this.#stop = new AbortController())
    this.busy = hosts.length
    for (const h of hosts) {
      void this.#ask(h.name, query, signal).catch(() => {
        if (!signal.aborted) this.silent = [...this.silent, h.label]
      }).finally(() => {
        if (!signal.aborted) this.busy--
      })
    }
  }

  stop() {
    this.#stop.abort()
    this.busy = 0
  }

  async #ask(host: string, query: string, signal: AbortSignal) {
    await pause(300, signal)
    let before: number | undefined
    let count = 0
    for (let round = 0; round < ROUNDS && count < PER_HOST && !signal.aborted; round++) {
      const more = new URLSearchParams({ q: query, messages: 'true', limit: String(PER_HOST), ...(before !== undefined && { before: String(before) }) })
      const { items, next } = await call<{ items: Recorded[]; next?: number }>('GET', daemon(host, `history?${more}`), undefined, signal)
      if (signal.aborted) return
      // An open one that only its title or folder gave away is in the list above
      const said = items.filter((i) => i.match || !i.session || !sessions.find(at(host, i.session)))
        .map((item) => ({ key: `said ${host} ${keyOf(item)}`, host, item }))
        .filter((s) => !this.found.some((f) => f.key === s.key))
      this.found = [...this.found, ...said]
      count += said.length
      before = next
      if (next === undefined) return
    }
  }
}
