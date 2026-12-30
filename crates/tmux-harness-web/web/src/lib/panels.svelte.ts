// What the button in the header and the drawer share.

import { tick } from 'svelte'
import { ApiError, call } from './api'
import { daemon, hostOf } from './hosts'
import { ACTIVITY } from './tasks'
import { toast } from './toasts.svelte'
import type { Panel, Session } from './types'

/** A path of one panel on the host of its conversation. */
export const panelPath = (conversation: string, paneId: string, what: 'content' | 'stream' | 'stop' | 'close') =>
  daemon(hostOf(conversation), `panels/${encodeURIComponent(paneId)}/${what}`)

const stored = (key: string, otherwise: number) => Number(localStorage.getItem(key)) || otherwise

export class PanelDock {
  /** The pane of the panel that is shown; one at a time. */
  open = $state<string>()
  /** Of the background tasks, the one that is shown; none: their list. */
  task = $state<string>()
  /** Share of the view, in percent, where it is beside the conversation. */
  width = $state(stored('panel:width', 46))
  /** The same where it has a place above or below the conversation. */
  height = $state(stored('panel:height', 45))
  /** Closed here, though the session list may still name them. */
  gone = $state<string[]>([])

  list = (session: Session | undefined): Panel[] => (session?.panels ?? []).filter((p) => !this.gone.includes(p.paneId))

  /** For the button in the header. */
  toggle(session: Session) {
    if (this.open) return this.dismiss()
    const [only, more] = this.list(session)
    // A list of one is a press for nothing
    if (only && !more && !session.tasks?.length) this.look(only.paneId)
    else this.show()
  }

  look(pane: string) {
    this.task = undefined
    this.open = pane
    this.#focus()
  }

  /** The list of all there is, or what one of the background tasks does. */
  show(task?: string) {
    this.task = task
    this.open = ACTIVITY
    this.#focus()
  }

  #focus() {
    // What was pressed may be gone, and Escape belongs to the drawer
    void tick().then(() => document.querySelector<HTMLElement>('section.drawer')?.focus({ preventScroll: true }))
  }

  dismiss() {
    const was = this.open
    this.open = undefined
    // Behind the sheet nothing takes the focus until it is gone
    if (was) void tick().then(() => document.querySelector<HTMLElement>('[data-background]')?.focus())
  }

  resize(percent: number) {
    this.width = Math.round(Math.max(20, Math.min(75, percent)))
    localStorage.setItem('panel:width', String(this.width))
  }

  heighten(percent: number) {
    this.height = Math.round(Math.max(20, Math.min(80, percent)))
    localStorage.setItem('panel:height', String(this.height))
  }

  /** `next`: what is shown instead of one that was closed. */
  async act(conversation: string, pane: string, what: 'stop' | 'close', next?: string) {
    try {
      await call('POST', panelPath(conversation, pane, what))
    } catch (error) {
      // Gone already is as good as closed
      if (!(what === 'close' && error instanceof ApiError && error.status === 404)) {
        return toast(`Couldn't ${what === 'stop' ? 'stop' : 'remove'} panel: ${error instanceof Error ? error.message : error}`)
      }
    }
    if (what === 'close') {
      this.gone = [...this.gone, pane]
      if (this.open === pane) {
        this.open = next
        if (next) this.#focus()
      }
      // The pane id may come back for another panel
      setTimeout(() => (this.gone = this.gone.filter((p) => p !== pane)), 8000)
    }
  }
}
