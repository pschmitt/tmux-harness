import { backoff, call } from './api'
import { adoptWindow, term, windowId } from './hosts'
import { sessions, type Host } from './sessions.svelte'
import type { Session, TmuxWindow } from './types'

function kept(): string[] {
  try {
    return JSON.parse(localStorage.getItem('terminals') ?? '[]') as string[]
  } catch {
    return []
  }
}

/** Not one that nobody has reached yet, or that all are cut off from. */
const gone = (h: Host) => h.link !== 'live' && (!!h.name || sessions.link === 'live')

/** All tmux windows. The daemons tell when they change; older ones do not, so they are also read when one may look at them. */
class Windows {
  #of = $state.raw<Record<string, TmuxWindow[]>>({})
  all = $derived(sessions.hosts.flatMap((h) => (gone(h) ? [] : (this.#of[h.name] ?? []))))

  /** The ids of those the user put in an order, in this browser. */
  #order = $state.raw<string[]>(kept())

  #again = 0
  #failures = 0

  /** Hosts whose windows changed, until they are read. */
  #stale = new Set<string>()
  #soon = 0

  constructor() {
    sessions.onWindows = (host) => {
      this.#stale.add(host)
      this.#catchUp()
    }
    globalThis.document?.addEventListener('visibilitychange', () => this.#catchUp())
  }

  /** Nobody looks at a hidden page, so it waits. */
  #catchUp() {
    if (document.hidden || !this.#stale.size || this.#soon) return
    this.#soon = setTimeout(() => {
      this.#soon = 0
      const hosts = [...this.#stale]
      if (hosts.length) void this.refresh(hosts)
    }, 200) as unknown as number
  }

  /** Of all hosts, or of those. */
  async refresh(only?: string[]) {
    clearTimeout(this.#again)
    let failed = false
    const live = sessions.hosts.filter((h) => !gone(h) && (!only || only.includes(h.name)))
    for (const { name } of live) this.#stale.delete(name)
    await Promise.all(live.map(async ({ name }) => {
      try {
        const windows = await call<TmuxWindow[]>('GET', term(name, 'windows'))
        this.#of = { ...this.#of, [name]: windows.map((w) => adoptWindow(name, w)) }
      } catch {
        // The list of conversations says when the connection is gone
        failed = true
      }
    }))
    this.#failures = failed ? this.#failures + 1 : 0
    // tmux was busy, perhaps; one that is gone for good is not asked forever
    if (failed && this.#failures < 6) {
      clearTimeout(this.#again)
      this.#again = setTimeout(() => void this.refresh(), backoff(this.#failures)) as unknown as number
    }
  }

  find(key: string) {
    const id = windowId(key)
    return this.all.find((w) => w.id === id)
  }

  /** Those without an agent: they have no conversation to open. */
  plain(sessions: Session[]) {
    const taken = new Set(sessions.map((s) => s.windowId))
    const place = (w: TmuxWindow) => (this.#order.includes(w.id) ? this.#order.indexOf(w.id) : Infinity)
    // Both at the end: as tmux has them
    return this.all.filter((w) => !taken.has(w.id)).toSorted((a, b) => (place(a) === place(b) ? 0 : place(a) - place(b)))
  }
  /** One that was closed goes at once. */
  remove(w: TmuxWindow) {
    this.#of = { ...this.#of, [w.host]: (this.#of[w.host] ?? []).filter((o) => o.id !== w.id) }
  }
  arrange(ids: string[]) {
    this.#order = ids
    localStorage.setItem('terminals', JSON.stringify(ids))
  }
}

export const windows = new Windows()
