import { backoff, listen, pause } from './api'
import type { Session, State } from './types'

/** The sessions of the host, kept current by the event stream. */
class Sessions {
  all = $state.raw<Session[]>([])
  host = $state('')
  /** `connecting` until the first snapshot. */
  link = $state<'connecting' | 'live' | 'lost'>('connecting')
  onReplaced: (old: string, now: string) => void = () => {}

  async follow(signal: AbortSignal) {
    let failures = 0
    while (!signal.aborted) {
      await listen('events', (frame) => {
        failures = 0
        this.#take(frame)
      }, signal)
      if (signal.aborted) return
      this.link = 'lost'
      await pause(backoff(failures++), signal)
    }
  }

  find(id: string) {
    return this.all.find((s) => s.id === id)
  }

  put(session: Session) {
    // A pane holds one session: a new id in it takes the old one's place
    const rest = this.all.filter((s) => s.id !== session.id && s.paneId !== session.paneId)
    this.all = [...rest, session]
  }

  remove(id: string) {
    this.all = this.all.filter((s) => s.id !== id)
  }

  #take(frame: any) {
    switch (frame.type) {
      case 'snapshot':
        this.host = frame.host
        this.all = frame.sessions
        this.link = 'live'
        break
      case 'session.added':
      case 'session.updated':
        this.put(frame.session)
        break
      case 'session.removed':
        this.remove(frame.id)
        break
      case 'session.replaced':
        this.onReplaced(frame.old, frame.new)
        break
    }
  }
}

export const sessions = new Sessions()

export const needsYou = (s: Session) => s.state === 'waiting' || s.state === 'error'

export const stateLabel: Record<State, string> = {
  working: 'Working',
  waiting: 'Needs you',
  done: 'Done',
  idle: 'Idle',
  error: 'Failed',
}

export interface Group { name: string; urgent: boolean; sessions: Session[] }

/** Those that wait for the user first, then the tmux sessions in window order. */
export function grouped(all: Session[]): Group[] {
  const order = (a: Session, b: Session) => a.windowIndex - b.windowIndex || a.paneId.localeCompare(b.paneId)
  const urgent = all.filter(needsYou).sort((a, b) => (a.since ?? 0) - (b.since ?? 0))
  const byTmux = Map.groupBy(all.filter((s) => !needsYou(s)), (s) => s.tmuxSessionName || s.tmuxSession)
  const groups = [...byTmux].sort(([a], [b]) => a.localeCompare(b, undefined, { numeric: true }))
  return [
    ...(urgent.length ? [{ name: 'Needs you', urgent: true, sessions: urgent }] : []),
    ...groups.map(([name, list]) => ({ name, urgent: false, sessions: list.sort(order) })),
  ]
}
