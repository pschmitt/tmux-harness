import { RotateCcw } from '@lucide/svelte'
import { call, reason, session as path } from './api'
import { daemon, hostOf } from './hosts'
import { sessions } from './sessions.svelte'
import { toast } from './toasts.svelte'
import type { Session } from './types'

/** The conversation whose closing, or shelving, is being asked about; CloseDialog.svelte asks. */
export const closing = $state<{ asked?: { id: string; phase?: string; shelve?: boolean } }>({})

/** What the page does then; App.svelte says. */
export const after: { closed: (id: string) => void; opened: (id: string) => void } = { closed: () => {}, opened: () => {} }

/** Ends the agent and its pane; false if that failed. `show`: a reopened one is also opened in the page. */
export async function end(id: string, show = true): Promise<boolean> {
  try {
    const { label, resume } = await call<{ resume?: string; label: string }>('POST', `${path(id)}/close`)
    sessions.remove(id)
    toast(`Closed ${label}`, resume ? { label: 'Reopen', icon: RotateCcw, run: () => void reopen(hostOf(id), resume, show) } : undefined)
    after.closed(id)
    return true
  } catch (error) {
    toast(`Not closed: ${reason(error)}`)
    return false
  }
}

async function reopen(host: string, token: string, show: boolean) {
  try {
    const back = sessions.put(host, await call<Session>('POST', daemon(host, 'sessions/resume'), { token }))
    if (show) after.opened(back.id)
  } catch (error) {
    toast(`Not reopened: ${reason(error)}`)
  }
}
