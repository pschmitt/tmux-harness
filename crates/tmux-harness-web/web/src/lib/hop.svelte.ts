// Conversations on their way to another computer. The gateway moves them and
// goes on without this page; the page asks how far it is.

import { call, reason } from './api'
import { at, split } from './hosts'
import { sessions } from './sessions.svelte'
import { toast } from './toasts.svelte'
import type { Session } from './types'

export interface Note { code: string; text: string; items?: string[] }
export interface Plan {
  busy: string | null
  bytes: number
  folders: { path: string; bytes: number; large: boolean }[]
  notes: Note[]
  clone?: string
}
export interface Hop {
  id: number
  from: string
  to: string
  session: string
  title: string
  phase: 'waiting' | 'copying' | 'cloning' | 'starting' | 'closing' | 'done' | 'failed' | 'cancelled'
  bytes: number
  arrived?: string
  message?: string
}

export const over = (hop: Hop) => ['done', 'failed', 'cancelled'].includes(hop.phase)

export function size(bytes: number) {
  const units = ['bytes', 'KB', 'MB', 'GB', 'TB']
  let n = 0
  while (bytes >= 1000 && n < units.length - 1) { bytes /= 1024; n++ }
  return `${bytes < 10 && n ? bytes.toFixed(1) : Math.round(bytes)} ${units[n]}`
}

export function says(hop: Hop) {
  switch (hop.phase) {
    case 'waiting': return 'waits until the agent is done'
    case 'copying': return hop.bytes ? `${size(hop.bytes)} copied` : 'copying'
    case 'cloning': return 'cloning the project there'
    case 'starting': return 'starting it there'
    case 'closing': return 'closing the old one'
    default: return ''
  }
}

class Hops {
  all = $state.raw<Hop[]>([])
  /** On their way, or failed and not yet read. */
  shown = $derived(this.all.filter((h) => !over(h) || h.phase === 'failed'))
  /** Those that this page saw under way. */
  #seen = new Set<number>()
  #read = new Set<number>()
  #asking = false
  onArrived: (old: string, now: string) => void = () => {}

  of(s: Session) {
    return this.all.find((h) => !over(h) && at(h.from, h.session) === s.id)
  }

  plan(s: Session, to: string) {
    const [from, session] = split(s.id)
    return call<Plan>('POST', '/moves/plan', { from, to, session })
  }

  async start(s: Session, to: string, accepted: string[], large: string[]) {
    const [from, session] = split(s.id)
    const hop = await call<Hop>('POST', '/moves', { from, to, session, accepted, with: large })
    this.#seen.add(hop.id)
    this.all = [...this.all, hop]
    void this.follow()
  }

  async cancel(hop: Hop) {
    try {
      await call('POST', `/moves/${hop.id}/cancel`)
    } catch (error) {
      toast(reason(error))
    }
    void this.follow()
  }

  dismiss(hop: Hop) {
    this.#read.add(hop.id)
    this.all = this.all.filter((h) => h !== hop)
  }

  /** Asks until none is under way. */
  async follow() {
    if (this.#asking) return
    this.#asking = true
    try {
      for (;;) {
        const all = await call<Hop[]>('GET', '/moves').catch(() => undefined)
        if (all) this.#take(all.filter((h) => !this.#read.has(h.id)))
        if (this.all.every(over)) return
        await new Promise((next) => setTimeout(next, 1000))
      }
    } finally {
      this.#asking = false
    }
  }

  #take(all: Hop[]) {
    this.all = all
    for (const hop of all) {
      if (!over(hop)) this.#seen.add(hop.id)
      else if (hop.phase === 'done' && this.#seen.delete(hop.id)) {
        const old = at(hop.from, hop.session)
        const now = at(hop.to, hop.arrived!)
        const place = sessions.on(hop.to)?.label ?? hop.to
        toast(hop.message ? `Moved to ${place}. ${hop.message}` : `Moved to ${place}`, { label: 'Open', run: () => (location.hash = `#/s/${encodeURIComponent(now)}`) })
        this.onArrived(old, now)
      }
    }
  }
}

export const hops = new Hops()
