import { RotateCcw } from '@lucide/svelte'
import { ApiError, call, reason, session as path } from './api'
import { daemon, hostOf, term, windowKey } from './hosts'
import { sessions } from './sessions.svelte'
import { toast } from './toasts.svelte'
import type { Session, TmuxWindow } from './types'
import { windows } from './windows.svelte'

/** The conversation whose closing, or shelving, is being asked about; CloseDialog.svelte asks. */
export const closing = $state<{
  asked?: { id: string; phase?: string; shelve?: boolean }
  /** The id of the tmux window whose closing is; CloseTerminal.svelte asks. */
  terminal?: string
}>({})

/** What the page does then; App.svelte says. */
export const after: { closed: (id: string) => void; opened: (id: string) => void; left: () => void } = { closed: () => {}, opened: () => {}, left: () => {} }

/** Ends the agent and its pane; false if that failed. `show`: a reopened one is also opened in the page. */
export async function end(id: string, show = true): Promise<boolean> {
  try {
    const { label, resume } = await call<{ resume?: string; label: string }>('POST', `${path(id)}/close`)
    sessions.remove(id)
    toast(`Closed ${label}`, resume ? { label: 'Reopen', icon: RotateCcw, run: () => void reopen(hostOf(id), resume, show) } : undefined)
    after.closed(id)
    return true
  } catch (error) {
    toast(`Couldn't close: ${reason(error)}`)
    return false
  }
}

/** Closes a tmux window with what runs in it. 'changed': by now that is something else than `w` says. */
export async function endTerminal(w: TmuxWindow): Promise<boolean | 'changed'> {
  const key = windowKey(w.id)
  // tmux shows the next window once this one is gone, and the page would go along
  const open = location.hash === `#/t/${key}`
  try {
    await call('POST', term(w.host, `${key.slice(key.lastIndexOf('/') + 1)}/close`), { command: w.command, panes: w.panes })
  } catch (error) {
    if (error instanceof ApiError && error.status === 409) {
      await windows.refresh([w.host])
      return 'changed'
    }
    // It ended by itself
    if (!(error instanceof ApiError && error.status === 404)) {
      toast(`Couldn't close: ${reason(error)}`)
      return false
    }
  }
  windows.remove(w)
  toast(`Closed ${w.name}`)
  if (open) after.left()
  return true
}

async function reopen(host: string, token: string, show: boolean) {
  try {
    const back = sessions.put(host, await call<Session>('POST', daemon(host, 'sessions/resume'), { token }))
    if (show) after.opened(back.id)
  } catch (error) {
    toast(`Couldn't reopen: ${reason(error)}`)
  }
}
