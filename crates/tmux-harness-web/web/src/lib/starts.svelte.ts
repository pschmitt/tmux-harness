// The conversations that are yet to be started: without a connection they wait here, in this browser, and start as
// soon as their host answers again. All tabs share one list, in the storage; each of them is started by one tab only.

import { ArrowRight } from '@lucide/svelte'
import { account } from './account.svelte'
import { backoff, newId } from './api'
import { alone } from './deliver'
import { sendFirst } from './first.svelte'
import { launch, type Start } from './launch'
import { sessions } from './sessions.svelte'
import { STARTS } from './store'
import { toast } from './toasts.svelte'

const LONGEST = 60_000

function read(): Start[] {
  try {
    return JSON.parse(localStorage.getItem(STARTS) ?? '[]')
  } catch {
    return []
  }
}

/** Its id once it runs, or why it does not; else it waits. */
export type Added = { id: string } | { problem: string } | { queued: true }

class Starts {
  /** Oldest first. */
  entries = $state.raw<Start[]>(read())
  /** The ids of those that are being started. */
  busy = $state.raw<string[]>([])
  /** Changes when there is something to do. */
  due = $derived(this.entries.map((e) => `${e.id} ${e.state} ${this.#reachable(e.host)}`).join())
  /** One that was taken back, for the next sheet to begin with. */
  again: Start | undefined
  #failures = 0
  #timer: ReturnType<typeof setTimeout> | undefined

  constructor() {
    globalThis.addEventListener?.('storage', () => (this.entries = read()))
  }

  get waiting() { return this.entries.filter((e) => e.state === 'waiting').length }

  /** `now`: its host is there, and so is the folder. */
  async add(start: Omit<Start, 'id' | 'at' | 'state'>, now: boolean): Promise<Added> {
    const entry: Start = { ...start, id: newId(), at: Date.now(), state: 'waiting' }
    if (now) this.busy = [...this.busy, entry.id]
    this.#change(entry.id, entry)
    if (!now) return { queued: true }
    const result = await this.#go(entry.id, true)
    if (result && 'id' in result) return result
    const kept = this.entries.find((e) => e.id === entry.id)
    // It goes back to where it was written
    if (kept?.state === 'failed') {
      this.drop(entry.id)
      return { problem: kept.note ?? '' }
    }
    this.#later()
    return { queued: true }
  }

  drop(id: string) { this.#change(id) }

  /** Out of the list, to be written anew. */
  take(id: string): Start | undefined {
    const entry = read().find((e) => e.id === id)
    if (!entry || this.busy.includes(id)) return
    this.drop(id)
    return (this.again = entry)
  }

  /** As another start: the user says that the first one did not work. */
  retry(id: string) {
    const old = read().find((e) => e.id === id)
    if (!old || this.busy.includes(id)) return
    this.#change(id, { ...old, id: newId(), state: 'waiting', tried: undefined, note: undefined })
    this.wake()
  }

  /** Starts what can start, one after the other. */
  wake() {
    const next = this.entries.find((e) => e.state === 'waiting' && !this.busy.includes(e.id) && this.#reachable(e.host))
    if (!next || this.busy.length) return
    this.busy = [...this.busy, next.id]
    void this.#go(next.id, false).then((result) => (result ? this.wake() : this.#later()))
  }

  #reachable(host: string) { return sessions.on(host)?.link === 'live' && !account.out }

  /** Nothing when it is to be tried again. */
  async #go(id: string, seen: boolean): Promise<{ id: string } | { done: true } | undefined> {
    try {
      return await alone(`start ${id}`, async () => {
        // Another tab may have started it
        const entry = read().find((e) => e.id === id)
        if (entry?.state !== 'waiting') return { done: true }
        const result = await launch(entry, (e) => this.#change(id, { ...e }), seen)
        if ('later' in result) return void this.#change(id, { ...entry, note: result.later })
        this.#failures = 0
        if (!('session' in result)) {
          const failed = 'failed' in result
          this.#change(id, { ...entry, state: failed ? 'failed' : 'unsure', note: failed ? result.failed : result.unsure })
          return { done: true }
        }
        const session = sessions.put(entry.host, result.session)
        // That one stores the text itself, before this one forgets it
        if (entry.text && !entry.quick) void sendFirst(session, entry.text)
        this.#change(id)
        if (!seen || entry.stay) toast(entry.quick ? 'Quick chat started.' : `${entry.label} has started.`, { label: 'Open', icon: ArrowRight, run: () => (location.hash = `#/s/${encodeURIComponent(session.id)}`) })
        return { id: session.id }
      })
    } finally {
      this.busy = this.busy.filter((b) => b !== id)
    }
  }

  /** Another tab may have changed the others. */
  #change(id: string, now?: Start) {
    const all = read()
    const at = all.findIndex((e) => e.id === id)
    if (at < 0) { if (now) all.push(now) } else all.splice(at, 1, ...(now ? [now] : []))
    localStorage.setItem(STARTS, JSON.stringify(all))
    this.entries = all
  }

  #later() {
    clearTimeout(this.#timer)
    this.#timer = setTimeout(() => this.wake(), backoff(this.#failures++, LONGEST))
  }
}
export const starts = new Starts()
