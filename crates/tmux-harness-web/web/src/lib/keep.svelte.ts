// A quick chat that is to stay: its window goes to where the other conversations are, and it no longer closes by itself.
import { call, reason, session as path } from './api'
import { split } from './hosts'
import { sessions } from './sessions.svelte'
import { toast } from './toasts.svelte'
import type { Session } from './types'

export const keeping = $state<{ busy?: string }>({})

export async function keep(s: Pick<Session, 'id'>) {
  if (keeping.busy) return
  keeping.busy = s.id
  try {
    sessions.put(split(s.id)[0], await call<Session>('POST', `${path(s.id)}/keep`, {}))
    toast('Kept. It is a normal conversation now.')
  } catch (error) {
    toast(`Not kept: ${reason(error)}`)
  } finally {
    keeping.busy = undefined
  }
}
