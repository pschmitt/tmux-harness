import { backoff, call } from './api'
import { adoptWindow, term, windowId } from './hosts'
import { sessions } from './sessions.svelte'
import type { Session, TmuxWindow } from './types'

/** All tmux windows. The daemons tell when they change; older ones do not, so they are also read when one may look at them. */
class Windows {
  #of = $state.raw<Record<string, TmuxWindow[]>>({})
  all = $derived(sessions.hosts.flatMap((h) => (h.name && h.link !== 'live' ? [] : (this.#of[h.name] ?? []))))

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
    const live = sessions.hosts.filter((h) => (!h.name || h.link === 'live') && (!only || only.includes(h.name)))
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
    return this.all.filter((w) => !taken.has(w.id))
  }
}

export const windows = new Windows()
