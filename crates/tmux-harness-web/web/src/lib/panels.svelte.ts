// What the chips at the composer and the drawer share.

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
  /** Closed here, though the session list may still name them. */
  gone = $state<string[]>([])

  list = (session: Session | undefined): Panel[] => (session?.panels ?? []).filter((p) => !this.gone.includes(p.paneId))

  toggle(pane: string) {
    this.open = this.open === pane ? undefined : pane
  }

  /** The background tasks, or what one of them does. */
  show(task?: string) {
    this.task = task
    this.open = ACTIVITY
    // What was pressed may be gone, and Escape belongs to the drawer
    void tick().then(() => document.querySelector<HTMLElement>('section.drawer')?.focus({ preventScroll: true }))
  }

  /** Back to the chip the drawer came from. */
  dismiss() {
    const pane = this.open
    this.open = undefined
    // Behind the sheet nothing takes the focus until it is gone
    if (pane) void tick().then(() => document.querySelector<HTMLElement>(`[data-panel="${CSS.escape(pane)}"]`)?.focus())
  }

  resize(percent: number) {
    this.width = Math.round(Math.max(20, Math.min(75, percent)))
    localStorage.setItem('panel:width', String(this.width))
  }

  async act(conversation: string, pane: string, what: 'stop' | 'close') {
    try {
      await call('POST', panelPath(conversation, pane, what))
    } catch (error) {
      // Gone already is as good as closed
      if (!(what === 'close' && error instanceof ApiError && error.status === 404)) {
        return toast(`Not ${what === 'stop' ? 'stopped' : 'closed'}: ${error instanceof Error ? error.message : error}`)
      }
    }
    if (what === 'close') {
      this.gone = [...this.gone, pane]
      if (this.open === pane) this.open = undefined
      // The pane id may come back for another panel
      setTimeout(() => (this.gone = this.gone.filter((p) => p !== pane)), 8000)
    }
  }
}
