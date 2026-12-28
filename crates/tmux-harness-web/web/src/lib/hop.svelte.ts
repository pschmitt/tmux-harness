// Conversations on their way to another computer. The gateway moves them and
// goes on without this page; the page asks how far it is.

import { ArrowRight, RotateCw } from '@lucide/svelte'
import { call, reason } from './api'
import { at, split } from './hosts'
import type { Moving } from './moving'
import { sessions } from './sessions.svelte'
import { toast } from './toasts.svelte'

/** A conversation; also one without a window, by the id its session had. */
export interface Movable { id: string; host: string; moving?: Moving }

export interface Note { code: string; text: string; items?: string[] }
export interface Plan {
  busy: string | null
  bytes: number
  notes: Note[]
  clone?: string
  /** Whether the project's git state goes along; absent when there is nothing to choose. */
  tree?: 'goes' | 'stays'
}
export interface Hop {
  id: number
  from: string
  to: string
  session: string
  title: string
  phase: 'waiting' | 'copying' | 'cloning' | 'starting' | 'asking' | 'closing' | 'done' | 'failed' | 'cancelled'
  bytes: number
  /** Of one without a window: how much of it is copied, uncompressed. */
  copied?: { bytes: number; total?: number; rate?: number }
  /** It is not opened there. */
  kept?: boolean
  arrived?: string
  /** Why it failed, or what the agent over there asks. */
  message?: string
  /** The last lines of an agent that ended over there. */
  said?: string[]
}

export const over = (hop: Hop) => ['done', 'failed', 'cancelled'].includes(hop.phase)

class Hops {
  all = $state.raw<Hop[]>([])
  /** Those that this page saw under way. */
  #seen = new Set<number>()
  #read = new Set<number>()
  #asking = false
  onArrived: (old: string, now: string) => void = () => {}

  of(s: Movable) {
    return this.all.find((h) => !over(h) && at(h.from, h.session) === s.id)
  }

  /** The last try, while nobody has read that it failed. */
  failed(s: Movable) {
    return this.all.findLast((h) => h.phase === 'failed' && at(h.from, h.session) === s.id)
  }

  /** What its daemon says; it does so for every client, whoever moves it. In its first moment only the gateway knows. */
  moving(s: Movable): Moving | undefined {
    if (s.moving) return s.moving
    const hop = this.of(s)
    return hop && { to: sessions.on(hop.to)?.label ?? hop.to, phase: hop.phase as Moving['phase'], bytes: hop.bytes, ...hop.copied, arrived: hop.arrived }
  }

  /** Where it went, when that was a moment ago. */
  went(s: Movable) {
    const hop = this.all.findLast((h) => h.phase === 'done' && at(h.from, h.session) === s.id)
    return hop && (sessions.on(hop.to)?.label ?? hop.to)
  }

  /** `leave`: the project's git state is not to go along. */
  plan(s: Movable, to: string, closed = false, leave = false) {
    const [from, session] = split(s.id)
    return call<Plan>('POST', '/moves/plan', { from, to, session, closed, leave })
  }

  /** `closed`: it has no window; then `open` opens it over there. */
  async start(s: Movable, to: string, accepted: string[], closed = false, open = false, leave = false) {
    const [from, session] = split(s.id)
    this.#begun(await call<Hop>('POST', '/moves', { from, to, session, accepted, closed, open, leave }))
  }

  #begun(hop: Hop) {
    this.#seen.add(hop.id)
    this.all = [...this.all.filter((h) => h.from !== hop.from || h.session !== hop.session), hop]
    void this.follow()
  }

  /** The same once more. */
  async again(hop: Hop) {
    try {
      this.#begun(await call<Hop>('POST', `/moves/${hop.id}/again`))
    } catch (error) {
      toast(reason(error))
    }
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
    // For the other clients; here it is gone either way
    void call('POST', `/moves/${hop.id}/dismiss`).catch(() => {})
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
        toast(hop.message ? `Moved to ${place}. ${hop.message}` : `Moved to ${place}`, hop.kept ? undefined : { label: 'Open', icon: ArrowRight, run: () => (location.hash = `#/s/${encodeURIComponent(now)}`) })
        this.onArrived(old, now)
      } else if (hop.phase === 'failed' && this.#seen.delete(hop.id)) {
        const id = at(hop.from, hop.session)
        // The conversation itself says why, to whom looks at it
        if (!sessions.find(id)) toast(`“${hop.title}” was not moved. ${hop.message}`, { label: 'Try again', icon: RotateCw, run: () => void this.again(hop) })
        else if (location.hash !== `#/s/${encodeURIComponent(id)}`) toast(`“${hop.title}” was not moved.`, { label: 'Open', icon: ArrowRight, run: () => (location.hash = `#/s/${encodeURIComponent(id)}`) })
      }
    }
  }
}

export const hops = new Hops()
