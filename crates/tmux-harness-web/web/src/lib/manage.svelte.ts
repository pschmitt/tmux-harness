// The dialog with all one can do to a conversation; Manage.svelte shows it.
import type { Session } from './types'
import { windows } from './windows.svelte'

/** `first`: what it was opened for. */
export const managing = $state<{
  asked?: { id: string; first?: 'name' | 'move' }
  /** One without a window that is to go to another computer; SendAway.svelte asks to which. */
  away?: { id: string; host: string; title: string; shelved?: boolean }
}>({})

export function manage(s: Pick<Session, 'id'>, first?: 'name' | 'move') {
  managing.asked = { id: s.id, first }
  // Where it can go to
  void windows.refresh()
}
