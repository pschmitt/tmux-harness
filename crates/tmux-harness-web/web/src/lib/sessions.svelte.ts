import { ApiError, backoff, call, listen, pause } from './api'
import { adoptSession, at, daemon } from './hosts'
import type { Session, State } from './types'
import { usage } from './usage.svelte'

export interface Host {
  /** Empty for the one that serves this page. */
  name: string
  /** What to call it. */
  label: string
  /** `connecting` until the first snapshot. */
  link: 'connecting' | 'live' | 'lost'
  problem?: string
}

/** The sessions of all hosts, kept current by their event streams. */
class Sessions {
  all = $state.raw<Session[]>([])
  hosts = $state<Host[]>([{ name: '', label: '', link: 'connecting' }])
  /** Whether it needs saying which host something is on. */
  several = $derived(this.hosts.length > 1)
  onReplaced: (old: string, now: string) => void = () => {}

  get host() { return this.hosts[0]!.label }
  get link() { return this.hosts[0]!.link }

  follow(signal: AbortSignal) {
    void this.#follow(this.hosts[0]!, signal)
    void this.#others(signal)
  }

  async #others(signal: AbortSignal) {
    for (let failures = 0; !signal.aborted; await pause(backoff(failures++), signal)) {
      try {
        const names = await call<string[]>('GET', '/hosts')
        this.hosts.push(...names.map((name) => ({ name, label: name, link: 'connecting' as const })))
        for (const host of this.hosts.slice(1)) void this.#follow(host, signal)
        return
      } catch {
        // The first host says that the connection is gone
      }
    }
  }

  async #follow(host: Host, signal: AbortSignal) {
    const { name } = host
    let failures = 0
    while (!signal.aborted) {
      const { opened } = await listen(daemon(name, 'events'), (frame) => {
        failures = 0
        this.#take(host, frame)
      }, signal)
      if (signal.aborted) return
      if (name && !opened) {
        // A refused socket does not say why
        const problem = await call('GET', daemon(name, 'health')).then(() => undefined, (error) => error)
        if (problem instanceof ApiError && problem.status !== 401) {
          host.problem = problem.message
          this.all = this.all.filter((s) => s.host !== name)
        }
      }
      host.link = 'lost'
      // A laptop may sleep for days
      await pause(backoff(failures++, name ? 60_000 : undefined), signal)
    }
  }

  find(id: string) {
    return this.all.find((s) => s.id === id)
  }

  on(name: string) {
    return this.hosts.find((h) => h.name === name)
  }

  /** What the daemon of a host answered with; returns it with the id it has here. */
  put(host: string, answer: Session): Session {
    const session = adoptSession(host, answer)
    // A pane holds one session: a new id in it takes the old one's place
    const rest = this.all.filter((s) => s.id !== session.id && s.paneId !== session.paneId)
    this.all = [...rest, session]
    return session
  }

  remove(id: string) {
    this.all = this.all.filter((s) => s.id !== id)
  }

  #take(host: Host, frame: any) {
    const { name } = host
    switch (frame.type) {
      case 'snapshot':
        if (!name) host.label = frame.host
        this.all = [...this.all.filter((s) => s.host !== name), ...frame.sessions.map((s: Session) => adoptSession(name, s))]
        host.link = 'live'
        host.problem = undefined
        void usage.load(name)
        break
      case 'usage.updated':
        usage.set(name, frame.usage)
        break
      case 'session.added':
      case 'session.updated':
        this.put(name, frame.session)
        break
      case 'session.removed':
        this.remove(at(name, frame.id))
        break
      case 'session.replaced':
        this.onReplaced(at(name, frame.old), at(name, frame.new))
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

export interface Group { host: string; name: string; urgent: boolean; sessions: Session[] }

/** Those that wait for the user first, then the tmux sessions of each host in window order. */
export function grouped(all: Session[], hosts = ['']): Group[] {
  const order = (a: Session, b: Session) => a.windowIndex - b.windowIndex || a.paneId.localeCompare(b.paneId)
  const urgent = all.filter(needsYou).sort((a, b) => (a.since ?? 0) - (b.since ?? 0))
  const rest = all.filter((s) => !needsYou(s))
  return [
    ...(urgent.length ? [{ host: '', name: 'Needs you', urgent: true, sessions: urgent }] : []),
    ...hosts.flatMap((host) => {
      const byTmux = Map.groupBy(rest.filter((s) => s.host === host), (s) => s.tmuxSessionName || s.tmuxSession)
      const groups = [...byTmux].sort(([a], [b]) => a.localeCompare(b, undefined, { numeric: true }))
      return groups.map(([name, list]) => ({ host, name, urgent: false, sessions: list.sort(order) }))
    }),
  ]
}
