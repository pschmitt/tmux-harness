// The prompts on their way. Each is stored in the browser before it is sent and goes away once the daemon has it, so
// one written without a network, or cut off half way, is sent as soon as its host answers again. With the page closed
// the service worker does it, where the browser offers that (src/sw.js).

import { ArrowRight, Copy } from '@lucide/svelte'
import { account } from './account.svelte'
import { backoff, newId } from './api'
import { alone, deliver, DRAFT, settle, type Entry, type Kept } from './deliver'
import { hostOf } from './hosts'
import { sessions } from './sessions.svelte'
import { all, del, get, put } from './store'
import { toast } from './toasts.svelte'
import type { Delivery } from './types'

const LONGEST = 60_000

/** Why a prompt that was just written was not taken. `draft`: only for one in the terminal, so it can be forced. */
export interface Refusal { note: string; draft?: boolean }

/** What a forced prompt erased in the terminal can still be had. */
function erasure(text: string | undefined) {
  if (!text?.trim()) return
  const copy = () => void navigator.clipboard.writeText(text).then(() => toast('Copied.'), () => toast('This browser did not let it be copied.'))
  toast('The draft in the terminal was erased.', { label: 'Copy it', icon: Copy, run: copy })
}

class Outbox {
  /** Oldest first. */
  entries = $state.raw<Entry[]>([])
  /** The ids of those that are being sent. */
  busy = $state.raw<string[]>([])
  /** Those the conversation shows already, though the answer to the send is still out. */
  shown = $state.raw<string[]>([])
  /** The open conversations, which show a sent one until the transcript does. */
  views = new Map<string, (entry: Entry, delivery: Delivery) => void>()
  /** Changes when there is something to do. */
  due = $derived(this.entries.map((e) => `${e.id} ${e.state} ${e.to} ${this.#reachable(e.to)} ${this.#asks(e.to)}`).join())

  #running = new Map<string, AbortController>()
  /** The composers that wait to hear whether their prompt is taken. */
  #fresh = new Map<string, (problem?: Refusal) => void>()
  /** Those that are on their way into the store. */
  #storing = new Set<string>()
  #failures = 0
  #timer: ReturnType<typeof setTimeout> | undefined

  /** Another tab or the service worker may have sent some meanwhile. */
  async load() {
    const before = new Set(this.entries.map((e) => e.id))
    const kept = await all<Entry>('outbox')
    // What changed here while that was read counts more
    const now = new Set(this.entries.map((e) => e.id))
    const added = this.entries.filter((e) => (!before.has(e.id) || this.#storing.has(e.id)) && !kept.some((k) => k.id === e.id))
    this.entries = [...kept.filter((e) => now.has(e.id) || !before.has(e.id)), ...added].sort((a, b) => a.at - b.at)
  }

  of(id: string) { return this.entries.filter((e) => e.to === id && !this.shown.includes(e.id)) }
  get waiting() { return this.entries.filter((e) => e.state === 'waiting').length }

  /** Resolves to a problem when the agent refused it right away, so that the text can go back into the composer. */
  async add(to: string, text: string, replaces: string | undefined, files: Kept[], now?: boolean, force?: boolean): Promise<Refusal | undefined> {
    const entry: Entry = { id: newId(), to, text, replaces, now, force, files, at: Date.now(), state: 'waiting' }
    const direct = this.#reachable(to)
    const answer = direct && new Promise<Refusal | undefined>((resolve) => this.#fresh.set(entry.id, resolve))
    this.#storing.add(entry.id)
    this.entries = [...this.entries, entry]
    await put('outbox', entry)
    this.#storing.delete(entry.id)
    if (!answer) return void this.#later()
    void this.#run(to)
    return answer
  }

  /** Out of the outbox, for good or to be written anew. */
  async take(id: string): Promise<Entry | undefined> {
    const entry = this.entries.find((e) => e.id === id)
    if (!entry || this.busy.includes(id)) return
    this.#drop(id)
    await del('outbox', id)
    return entry
  }

  /** As another send: the user says that the first one did not arrive, or has changed its files. False when it is gone. */
  async again(id: string, files?: Kept[], force?: boolean) {
    const old = await this.take(id)
    if (!old) return false
    const entry: Entry = { ...old, files: files ?? old.files, force: force ?? old.force, id: newId(), state: 'waiting', note: undefined, code: undefined, tried: undefined }
    this.entries = [...this.entries, entry].sort((a, b) => a.at - b.at)
    await put('outbox', entry)
    this.wake()
    return true
  }

  /** The transcript shows a prompt with these words. `at`: when, in Unix milliseconds. */
  seen(entry: Entry, at: number) {
    if (!entry.tried || at < entry.tried - 60_000) return false
    if (entry.state === 'unsure') void this.take(entry.id)
    else if (!this.shown.includes(entry.id)) this.shown = [...this.shown, entry.id]
    else return false
    return true
  }

  moved(old: string, now: string) {
    if (old === now) return
    const mine = this.entries.filter((e) => e.to === old && !this.busy.includes(e.id)).map((e) => ({ ...e, to: now }))
    if (!mine.length) return
    this.entries = this.entries.map((e) => mine.find((m) => m.id === e.id) ?? e)
    void Promise.all(mine.map((e) => put('outbox', e))).then(() => this.wake())
  }

  /** Sends what can go. */
  wake() {
    for (const [to, stop] of this.#running) if (!this.#reachable(to)) stop.abort()
    for (const to of new Set(this.entries.map((e) => e.to))) if (this.#next(to)) void this.#run(to)
  }

  #reachable(to: string) { return sessions.on(hostOf(to))?.link === 'live' && !account.out }
  /** Then it takes no prompt. One that moves takes them again where it arrives. */
  #asks(to: string) { const s = sessions.find(to); return !!(s?.dialog || s?.moving) }

  #next(to: string) {
    if (!this.#reachable(to)) return
    return this.entries.find((e) => e.to === to && e.state === 'waiting' && (this.#fresh.has(e.id) || !this.#asks(to)))
  }

  async #run(to: string) {
    if (this.#running.has(to)) return
    const stop = new AbortController()
    this.#running.set(to, stop)
    let stuck = false
    await alone(to, async () => {
      for (let next = this.#next(to); next && !stuck; next = this.#next(to)) stuck = !(await this.#send(next.id, stop.signal))
    }).catch(() => (stuck = true))
    this.#running.delete(to)
    if (stuck) {
      // They wait here now, not in the composer
      for (const e of this.entries) if (e.to === to) this.#told(e.id)
      this.#later()
    }
    // One that came in just now
    else if (this.#next(to)) void this.#run(to)
  }

  /** False when it is better to wait before the next try. */
  async #send(id: string, signal: AbortSignal): Promise<boolean> {
    const entry = await get<Entry>('outbox', id)
    if (!entry || !this.entries.some((e) => e.id === id)) {
      // Somebody else has sent it, or it was taken back while it was read
      this.#told(id)
      this.#drop(id)
      return true
    }
    this.busy = [...this.busy, id]
    const fresh = this.#fresh.has(id)
    const result = await deliver(entry, (e) => {
      this.#put({ ...e })
      return put('outbox', e)
    }, fresh, signal)
    erasure('sent' in result ? result.sent.erased : 'failed' in result ? result.erased : undefined)
    // One that was written a moment ago goes back to where it was written
    const refused = !fresh ? undefined : 'failed' in result ? result.failed : 'later' in result && result.busy ? result.later : undefined
    if (refused) await del('outbox', id)
    const now = refused ? undefined : await settle(entry, result)
    this.busy = this.busy.filter((b) => b !== id)
    if (now) this.#put(now)
    else {
      if ('sent' in result && !this.shown.includes(id)) this.views.get(entry.to)?.(entry, result.sent)
      this.#drop(id)
    }
    this.#told(id, refused ? { note: `Not sent: ${refused}`, draft: 'code' in result && result.code === DRAFT } : undefined)
    if ('later' in result && !refused) return false
    this.#failures = 0
    if (now && now.state !== 'waiting' && !this.views.has(now.to)) {
      const to = sessions.find(now.to)
      toast(`${to?.title || to?.windowName || 'A conversation'}: a prompt ${now.state === 'unsure' ? 'may not have arrived' : 'was not sent'}.`, { label: 'Open', icon: ArrowRight, run: () => (location.hash = `#/s/${encodeURIComponent(now.to)}`) })
    }
    return true
  }

  #told(id: string, problem?: Refusal) {
    this.#fresh.get(id)?.(problem)
    this.#fresh.delete(id)
  }
  #put(entry: Entry) { this.entries = this.entries.map((e) => (e.id === entry.id ? entry : e)) }
  #drop(id: string) {
    this.entries = this.entries.filter((e) => e.id !== id)
    this.shown = this.shown.filter((s) => s !== id)
  }

  #later() {
    clearTimeout(this.#timer)
    this.#timer = setTimeout(() => this.wake(), backoff(this.#failures++, LONGEST))
    // In case the page is gone by then
    void navigator.serviceWorker?.getRegistration().then((r) => (r as { sync?: { register: (tag: string) => Promise<void> } } | undefined)?.sync?.register('outbox')).catch(() => {})
  }
}
export const outbox = new Outbox()
