// The dialog with all one can do to a conversation; Manage.svelte shows it.
import type { Session } from './types'
import { windows } from './windows.svelte'

/** `move`: opened to move it, so that comes first. */
export const managing = $state<{ asked?: { id: string; move: boolean } }>({})

export function manage(s: Pick<Session, 'id'>, move = false) {
  managing.asked = { id: s.id, move }
  // Where it can go to
  void windows.refresh()
}
