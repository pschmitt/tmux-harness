import { call } from './api'
import type { Session, TmuxWindow } from './types'

/** All tmux windows. Nothing tells when they change, so they are read when one may look at them. */
class Windows {
  all = $state.raw<TmuxWindow[]>([])

  async refresh() {
    try {
      this.all = await call<TmuxWindow[]>('GET', '/term/windows')
    } catch {
      // The list of conversations says when the connection is gone
    }
  }

  find(number: number) {
    return this.all.find((w) => w.id === `@${number}`)
  }

  /** Those without an agent: they have no conversation to open. */
  plain(sessions: Session[]) {
    const taken = new Set(sessions.map((s) => s.windowId))
    return this.all.filter((w) => !taken.has(w.id))
  }
}

export const windows = new Windows()
export const windowNumber = (id: string) => Number(id.slice(1))
