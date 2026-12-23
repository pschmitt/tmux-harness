import { backoff, call } from './api'
import { adoptWindow, term, windowId } from './hosts'
import { sessions } from './sessions.svelte'
import type { Session, TmuxWindow } from './types'

/** All tmux windows. Nothing tells when they change, so they are read when one may look at them. */
class Windows {
  #of = $state.raw<Record<string, TmuxWindow[]>>({})
  all = $derived(sessions.hosts.flatMap((h) => (h.name && h.link !== 'live' ? [] : (this.#of[h.name] ?? []))))

  #again = 0
  #failures = 0

  async refresh() {
    clearTimeout(this.#again)
    let failed = false
    const live = sessions.hosts.filter((h) => !h.name || h.link === 'live')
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
