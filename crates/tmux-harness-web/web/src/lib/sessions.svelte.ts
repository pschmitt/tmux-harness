import { ApiError, BACK, backoff, call, listen, pause } from './api'
import { grace } from './grace'
import { adoptSession, at, daemon } from './hosts'
import { byRank } from './order'
import { all } from './store'
import type { List } from './offline.svelte'
import type { Dialog, Session, Shelved, State } from './types'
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

/** A connection that comes back within this was never gone. A phone drops it whenever the page is left. */
const GRACE = 10_000
/** After this long without a word what was kept is shown. */
const PATIENCE = 3000

/** The sessions of all hosts, kept current by their event streams. */
class Sessions {
  all = $state.raw<Session[]>([])
  hosts = $state<Host[]>([{ name: '', label: '', link: 'connecting' }])
  /** Whether it needs saying which host something is on. */
  several = $derived(this.hosts.length > 1)
  /** When what is shown was kept (Unix milliseconds), as no host has answered yet. */
  asOf = $state<number>()
  onReplaced: (old: string, now: string) => void = () => {}
  /** The tmux windows of a host are not what they were, or may not be. */
  onWindows: (host: string) => void = () => {}
  /** What is on the shelf of a host; undefined: its daemon knows none. */
  onShelf: (host: string, list?: Shelved[]) => void = () => {}
  /** Calls off saying that a host is lost. */
  #doubts = new Map<string, () => void>()

  get host() { return this.hosts[0]!.label }
  get link() { return this.hosts[0]!.link }

  follow(signal: AbortSignal) {
    void this.#follow(this.hosts[0]!, signal)
    void this.#others(signal)
    const late = setTimeout(() => void this.#recall(), PATIENCE)
    signal.addEventListener('abort', () => clearTimeout(late))
  }

  #recalled = false
  /** Without an answer of the first host: the lists as they were last seen. */
  async #recall() {
    if (this.#recalled || this.link === 'live') return
    this.#recalled = true
    for (const kept of (await all<List>('lists')).sort((a, b) => a.id.localeCompare(b.id))) {
      // It may have come meanwhile
      if (this.on('')?.link === 'live') return
      if (!this.on(kept.id)) this.hosts.push({ name: kept.id, label: kept.label, link: 'connecting' })
      const host = this.on(kept.id)!
      host.label ||= kept.label
      if (host.link === 'live' || this.all.some((s) => s.host === kept.id)) continue
      this.all = [...this.all, ...kept.sessions]
      this.asOf = Math.max(this.asOf ?? 0, kept.at)
    }
  }

  async #others(signal: AbortSignal) {
    for (let failures = 0; !signal.aborted; await pause(backoff(failures++), signal)) {
      try {
        const names = await call<string[]>('GET', '/hosts')
        // Some may be there from what was kept
        this.hosts = this.hosts.filter((h) => !h.name || names.includes(h.name))
        this.all = this.all.filter((s) => this.on(s.host))
        this.hosts.push(...names.filter((name) => !this.on(name)).map((name) => ({ name, label: name, link: 'connecting' as const })))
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
    let known = false
    while (!signal.aborted) {
      const { opened } = await listen(daemon(name, 'events?steps=1&windows=1'), (frame) => {
        failures = 0
        known = true
        this.#take(host, frame)
      }, signal)
      if (signal.aborted) return
      this.#doubt(host)
      if (!name && !known) void this.#recall()
      let off = false
      if (name && !opened) {
        // A refused socket does not say why
        const problem = await call('GET', daemon(name, 'health')).then(() => undefined, (error) => error)
        if (problem instanceof ApiError && problem.status !== 401) {
          off = true
          host.problem = problem.message
          if (host.link === 'lost') this.#forget(host)
        }
      }
      // A laptop may sleep for days. One that was there a moment ago is likely back soon,
      // and without a network here nothing is known about it
      // The page's own server is looked for more often while someone waits for it
      const longest = off && (!known || failures > 12) ? 60_000 : !name && !document.hidden ? 4000 : undefined
      await pause(backoff(failures++, longest), signal)
    }
  }

  /** Its stream has ended. What was live stays as it was for a while. */
  #doubt(host: Host) {
    if (host.link !== 'live') host.link = 'lost'
    else if (!this.#doubts.has(host.name)) {
      this.#doubts.set(host.name, grace(GRACE, () => {
        this.#doubts.delete(host.name)
        host.link = 'lost'
        if (host.problem) this.#forget(host)
      }))
    }
  }

  #forget(host: Host) {
    this.all = this.all.filter((s) => s.host !== host.name)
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
        if (!name) {
          host.label = frame.host
          this.asOf = undefined
        }
        this.all = [...this.all.filter((s) => s.host !== name), ...frame.sessions.map((s: Session) => adoptSession(name, s))]
        this.onShelf(name, frame.shelf)
        this.#doubts.get(name)?.()
        this.#doubts.delete(name)
        // What changed in the gap was told to nobody
        if (host.link === 'live') this.onWindows(name)
        host.link = 'live'
        host.problem = undefined
        globalThis.dispatchEvent?.(new Event(BACK))
        void usage.load(name)
        break
      case 'shelf.changed':
        this.onShelf(name, frame.shelf)
        break
      case 'windows.changed':
        this.onWindows(name)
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

export interface Group { state: State; sessions: Session[] }

const states: State[] = ['waiting', 'error', 'working', 'done', 'idle']

/** By state, what needs the user first, each in the user's own order. A row that joins those that wait or work goes to their end, so that none above it moves. */
export function grouped(all: Session[]): Group[] {
  const by = Map.groupBy(all, (s) => s.state ?? 'idle')
  return states.flatMap((state) => {
    const newest = state === 'waiting' || state === 'working' ? 1 : -1
    const list = by.get(state)?.toSorted((a, b) => Number(!!b.pinned) - Number(!!a.pinned) || byRank(a, b, newest > 0) || newest * ((a.since ?? 0) - (b.since ?? 0)) || a.id.localeCompare(b.id))
    return list ? [{ state, sessions: list }] : []
  })
}

/**
 * Allow and Deny for the list. Only for a plain yes or no that can be read there in full;
 * the rest is answered in the conversation.
 */
export function verdicts(dialog?: Dialog): { label: string; action: string }[] {
  // A warning is read in the conversation first
  if (!dialog || dialog.questions?.length || dialog.warning) return []
  const detail = dialog.detail ?? []
  // The daemon marks what it cut off
  if (!detail.length || detail.length > 5 || detail.join('').length > 240 || detail.some((line) => line.includes('…'))) return []
  const yes = dialog.options[0]
  const no = dialog.options.find((o) => /^(no|deny|reject|decline)\b/i.test(o.label))
  if (!yes || !no || !/^(yes|allow|approve|accept)\b/i.test(yes.label)) return []
  return [{ label: 'Allow', action: `option:${yes.key}` }, { label: 'Deny', action: `option:${no.key}` }]
}

/** An answer that the start page offers. */
export interface Answer {
  key: string
  label: string
  /** What the agent says about this choice. */
  hint?: string
  action: string
  answers?: { question: number; options: string[] }[]
  /** Allow, the plain yes. */
  sure?: boolean
}

/** The answers to what can be read in full on the start page: allow or deny, or one question with one choice. */
export function answers(dialog?: Dialog): Answer[] {
  const plain = verdicts(dialog).map((v, i) => ({ ...v, key: v.action, sure: i === 0 }))
  if (plain.length || !dialog || dialog.warning || dialog.questions?.length !== 1) return plain
  const { multiSelect, options } = dialog.questions[0]!
  if (multiSelect || dialog.detail?.length || !options.length || options.length > 4) return []
  if (options.some((o) => o.label.length + (o.description?.length ?? 0) > 200)) return []
  return options.map((o) => ({
    key: o.key, label: o.label, hint: [o.recommended && 'Recommended.', o.description].filter(Boolean).join(' ') || undefined,
    action: 'answers', answers: [{ question: 0, options: [o.key] }],
  }))
}
