// Where a conversation's tmux window goes, and how that looks before tmux has done it.

import { split } from './hosts'
import type { Session, TmuxWindow } from './types'

/** A new place: a tmux session, and next to whom or at which position there; neither: its end. */
export interface Drop { tmuxSession: string; before?: Session; after?: Session; index?: number }

/** The windows of a tmux session as they will be. */
export interface Move { windowId: string; tmuxSession: string; tmuxSessionName: string; order: string[] }

export interface TmuxSession { id: string; name: string; windows: string[] }

/** The tmux sessions of a host with their windows in order, from the conversations and terminals it has. */
export function tmuxSessions(host: string, sessions: Session[], windows: TmuxWindow[]): TmuxSession[] {
  const by = new Map<string, { name: string; windows: Map<string, number> }>()
  const put = (id: string, name: string, window: string, index: number) => {
    let found = by.get(id)
    if (!found) by.set(id, (found = { name, windows: new Map() }))
    found.windows.set(window, index)
  }
  for (const w of windows) if (w.host === host) put(w.session, w.sessionName, w.id, w.index)
  // Newer than the list of windows, which is only read now and then
  for (const s of sessions) {
    if (s.host !== host || !s.windowId) continue
    for (const t of by.values()) t.windows.delete(s.windowId)
    put(s.tmuxSession, s.tmuxSessionName || split(s.tmuxSession)[1], s.windowId, s.windowIndex)
  }
  return [...by]
    .filter(([, t]) => t.windows.size)
    .map(([id, t]) => ({ id, name: t.name, windows: [...t.windows].sort((a, b) => a[1] - b[1]).map(([w]) => w) }))
    .sort((a, b) => a.id.localeCompare(b.id, undefined, { numeric: true }))
}

/** What a drop makes of the tmux sessions; nothing when it changes nothing. */
export function planned(s: Session, drop: Drop, all: TmuxSession[]): Move | undefined {
  const windowId = s.windowId!
  const target = all.find((t) => t.id === drop.tmuxSession)
  if (!target) return
  const order = target.windows.filter((w) => w !== windowId)
  const anchor = drop.before ?? drop.after
  let at = drop.index ?? order.length
  if (anchor) {
    const found = order.indexOf(anchor.windowId!)
    if (found < 0) return
    at = found + (drop.after ? 1 : 0)
  }
  order.splice(Math.min(at, order.length), 0, windowId)
  if (s.tmuxSession === target.id && order.join() === target.windows.join()) return
  return { windowId, tmuxSession: target.id, tmuxSessionName: target.name, order }
}

/** What the daemon is asked. Its own tmux session goes unsaid, which every daemon understands. */
export function request(s: Session, drop: Drop) {
  const own = (id: string) => split(id)[1]
  return {
    tmuxSession: drop.tmuxSession === s.tmuxSession ? undefined : own(drop.tmuxSession),
    before: drop.before && own(drop.before.id),
    after: drop.after && own(drop.after.id),
    index: drop.index,
  }
}

/** The cards in tmux's order, host by host, as they are or as `move` will have them. */
export function arranged(all: Session[], hosts: string[], move?: Move): Session[] {
  const list = all.map((s) =>
    move && s.windowId === move.windowId ? { ...s, tmuxSession: move.tmuxSession, tmuxSessionName: move.tmuxSessionName } : s)
  const at = (s: Session) => {
    const found = move && s.tmuxSession === move.tmuxSession ? move.order.indexOf(s.windowId!) : -1
    return found < 0 ? s.windowIndex : found
  }
  return list.sort((a, b) =>
    hosts.indexOf(a.host) - hosts.indexOf(b.host) || a.tmuxSession.localeCompare(b.tmuxSession, undefined, { numeric: true }) || at(a) - at(b))
}

/**
 * What it means to hold `dragged` over the card at `over` of the cards as they are shown:
 * it takes that card's place. Null: nothing changes (itself), undefined: not there (another host).
 * `firstHalf` decides on which side of a card of another tmux session it lands.
 */
export function dropOn(cards: Session[], dragged: Session, over: number, firstHalf: boolean): Drop | null | undefined {
  const card = cards[over]!
  if (card.host !== dragged.host) return undefined
  if (card.windowId === dragged.windowId) return null
  const from = cards.findIndex((s) => s.windowId === dragged.windowId)
  const before = from >= 0 && cards[from]!.tmuxSession === card.tmuxSession ? over < from : firstHalf
  return { tmuxSession: card.tmuxSession, [before ? 'before' : 'after']: card }
}
