import { call, reason, session as path } from './api'
import { sessions } from './sessions.svelte'
import { toast } from './toasts.svelte'
import type { Session } from './types'

/** Names or pins a conversation; an empty title gives the agent's own back. False if that failed. */
export async function label(s: Pick<Session, 'id' | 'host'>, change: { title?: string; pinned?: boolean }): Promise<boolean> {
  try {
    sessions.put(s.host, await call<Session>('POST', `${path(s.id)}/label`, change))
    return true
  } catch (error) {
    toast(`Couldn't save: ${reason(error)}`)
    return false
  }
}
