import { Archive, Undo2 } from '@lucide/svelte'
import { tick } from 'svelte'
import { ApiError, call, reason, session as path } from './api'
import { after, closing } from './closing.svelte'
import { at, daemon, split } from './hosts'
import { shelving } from './leave'
import { sessions } from './sessions.svelte'
import { toast } from './toasts.svelte'
import type { Session, Shelved } from './types'

/** The conversations that were put aside: their windows are closed, and a press goes on with them. */
class Shelf {
  /** By host; one whose daemon knows no shelf is not in it. */
  #by = $state.raw<Record<string, Shelved[]>>({})
  /** Those of the hosts that can be reached now, newest first. */
  all = $derived(sessions.hosts.filter((h) => h.link === 'live').flatMap((h) => this.#by[h.name] ?? []).sort((a, b) => b.shelvedAt - a.shelvedAt))
  /** Being opened again. */
  busy = $state<string[]>([])
  /** Whether the list is unfolded. */
  shown = $state(localStorage.getItem('shelf') === 'open')

  knows(host: string) {
    return !!this.#by[host]
  }

  set(host: string, list?: Shelved[]) {
    const { [host]: _, ...rest } = this.#by
    this.#by = list ? { ...rest, [host]: list.map((s) => ({ ...s, host, id: at(host, s.id) })) } : rest
  }

  toggle() {
    this.shown = !this.shown
    localStorage.setItem('shelf', this.shown ? 'open' : 'folded')
  }

  #drop(id: string) {
    const [host] = split(id)
    const list = this.#by[host]
    if (list) this.#by = { ...this.#by, [host]: list.filter((s) => s.id !== id) }
  }

  /** Closes its window and keeps it; false if that failed. */
  async put(id: string): Promise<boolean> {
    shelving.add(id)
    try {
      const item = await call<Shelved>('POST', `${path(id)}/shelve`, {})
      sessions.remove(id)
      // The row goes now, if the event has not taken it: how it does so depends on `shelving`
      await tick()
      const [host] = split(id)
      const shelved = at(host, item.id)
      toast(`Shelved ${item.title}`, { label: 'Undo', icon: Undo2, run: () => void this.resume(shelved) })
      after.closed(id)
      return true
    } catch (error) {
      toast(`Couldn't shelve: ${reason(error)}`)
      return false
    } finally {
      shelving.delete(id)
    }
  }

  async resume(id: string) {
    if (this.busy.includes(id)) return
    this.busy.push(id)
    const [host, own] = split(id)
    try {
      const back = sessions.put(host, await call<Session>('POST', daemon(host, `shelf/${encodeURIComponent(own)}/resume`), {}))
      this.#drop(id)
      after.opened(back.id)
    } catch (error) {
      toast(`Couldn't open: ${reason(error)}`)
    } finally {
      this.busy = this.busy.filter((b) => b !== id)
    }
  }

  async remove(id: string) {
    const [host, own] = split(id)
    try {
      await call('DELETE', daemon(host, `shelf/${encodeURIComponent(own)}`))
    } catch (error) {
      // Somebody else was faster
      if (!(error instanceof ApiError && error.status === 404)) return toast(`Couldn't remove: ${reason(error)}`)
    }
    this.#drop(id)
    toast('Removed from shelf. You can still resume it.')
  }
}

export const shelf = new Shelf()
sessions.onShelf = (host, list) => shelf.set(host, list)

/** Whether shelving breaks something off. */
export const breaksOff = (s: Session, phase: string | undefined = s.state) =>
  phase === 'working' || phase === 'waiting' || !!s.tasks?.some((t) => t.status === 'running')

/** Shelves it; one that is in the middle of something only after a question. */
export function shelve(s: Session, phase: string | undefined = s.state) {
  if (breaksOff(s, phase)) closing.asked = { id: s.id, phase, shelve: true }
  else void shelf.put(s.id)
}

export { Archive as ShelfIcon }
