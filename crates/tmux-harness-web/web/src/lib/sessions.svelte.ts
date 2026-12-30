import { ApiError, BACK, away, backoff, call, listen, pause } from './api'
import { grace } from './grace'
import { adoptSession, at, daemon } from './hosts'
import { byRank } from './order'
import { all } from './store'
import type { List } from './offline.svelte'
import type { Dialog, Session, Shelved, State } from './types'
import { usage } from './usage.svelte'

export interface Host extends Look {
  /** Empty for the one whose ids bear no name. Mostly it serves this page, but there can be two servers. */
  name: string
  /** What to call it. */
  label: string
  /** `connecting` until the first snapshot. */
  link: 'connecting' | 'live' | 'lost'
  problem?: string
  /** What is shown of it was kept then (Unix milliseconds), as it has not answered yet. */
  asOf?: number
  /** It was last there then. */
  left?: number
}

/** What tells a host from the others, as far as the server was told: `#rrggbb`, and a name or character for `HostIcon`. */
export interface Look { color?: string; icon?: string }

/** What the server says of itself and of the hosts it reaches. */
interface Hosts { here: string; speech?: boolean; hosts: ({ name: string; label: string } & Look)[] }

/** A connection that comes back within this was never gone. A phone drops it whenever the page is left. */
const GRACE = 10_000
/** After this long without a word what was kept is shown. */
const PATIENCE = 1500
/** All streams come back at about the same time. */
const TOGETHER = 1000

/** The sessions of all hosts, kept current by their event streams. */
class Sessions {
  all = $state.raw<Session[]>([])
  hosts = $state<Host[]>([{ name: '', label: '', link: 'connecting' }])
  /** The server turns speech into text. */
  speech = $state(false)
  /** Whether it needs saying which host something is on. */
  several = $derived(this.hosts.length > 1)
  /** When what is shown was kept (Unix milliseconds), as no host has answered yet. */
  asOf = $derived(this.hosts.some((h) => h.link === 'live' || h.left) ? undefined : Math.max(0, ...this.hosts.map((h) => h.asOf ?? 0)) || undefined)
  /** The host that serves this page. Another one can take over while the page is open. */
  here = $state('')
  /** Of the way to the hosts: when one is there, so is the server. */
  link = $derived<Host['link']>(this.hosts.some((h) => h.link === 'live') ? 'live' : this.on('')!.link)
  /** Those that are missing while others are there. */
  away = $derived(this.hosts.filter((h) => h.link !== 'live' && h.label && (h.name || (this.link === 'live' && (h.link === 'lost' || this.here)))))
  onReplaced: (old: string, now: string) => void = () => {}
  /** The tmux windows of a host are not what they were, or may not be. */
  onWindows: (host: string) => void = () => {}
  /** What is on the shelf of a host; undefined: its daemon knows none. */
  onShelf: (host: string, list?: Shelved[]) => void = () => {}
  /** Calls off saying that a host is lost. */
  #doubts = new Map<string, () => void>()

  get host() { return this.on(this.here)?.label }

  /** That host, or if it is away the one that serves this page: for what is about to start. */
  near(host: string) {
    return this.on(host)?.link !== 'live' && this.on(this.here)?.link === 'live' ? this.here : host
  }

  /** When a conversation was last heard of, if its host is away while others are there. */
  stale(s: Session) {
    const host = this.on(s.host)
    return this.link === 'live' && host && host.link !== 'live' ? (host.asOf ?? host.left) : undefined
  }

  /** Ends following a host that is not there any more. */
  #followed = new Map<string, AbortController>()
  /** Until the page needs none of them. */
  #all!: AbortSignal
  #start(host: Host) {
    if (this.#followed.has(host.name)) return
    const one = new AbortController()
    this.#followed.set(host.name, one)
    void this.#follow(host, AbortSignal.any([this.#all, one.signal]))
  }

  follow(signal: AbortSignal) {
    this.#all = signal
    signal.addEventListener('abort', () => this.#followed.clear())
    this.#start(this.on('')!)
    void this.#others(signal)
    const late = setTimeout(() => void this.#recall(), PATIENCE)
    signal.addEventListener('abort', () => clearTimeout(late))
  }

  #recalled = new Set<string>()
  /** The lists as they were last seen: all of them while no host answers, and that of the unnamed one while it is away. */
  async #recall() {
    if (this.link === 'live' && (this.on('')?.link !== 'lost' || this.#recalled.has(''))) return
    const wanted = (name: string) => !this.#recalled.has(name) && (this.link !== 'live' || (!name && this.on('')?.link === 'lost'))
    for (const kept of (await all<List>('lists')).sort((a, b) => a.id.localeCompare(b.id))) {
      // It may have come meanwhile
      if (!wanted(kept.id)) continue
      this.#recalled.add(kept.id)
      if (!this.on(kept.id)) this.hosts.push({ name: kept.id, label: kept.label, link: 'connecting' })
      const host = this.on(kept.id)!
      host.label ||= kept.label
      host.color ??= kept.color
      host.icon ??= kept.icon
      if (host.link === 'live' || this.all.some((s) => s.host === kept.id)) continue
      this.all = [...this.all, ...kept.sessions]
      host.asOf = kept.at
    }
  }

  async #others(signal: AbortSignal) {
    for (let failures = 0; !signal.aborted; await pause(backoff(failures++), signal)) {
      try {
        const { here, hosts, speech } = await call<Hosts>('GET', '/hosts')
        if (signal.aborted) return
        this.here = here
        this.speech = !!speech
        // Some may be there from what was kept, or from the server that was asked before
        const there = (name: string) => !name || hosts.some((h) => h.name === name)
        for (const { name } of this.hosts) {
          if (there(name)) continue
          this.#followed.get(name)?.abort()
          this.#followed.delete(name)
          this.#doubts.get(name)?.()
          this.#doubts.delete(name)
        }
        this.hosts = this.hosts.filter((h) => there(h.name))
        this.all = this.all.filter((s) => this.on(s.host))
        for (const { name, label, color, icon } of hosts) {
          const known = this.on(name)
          if (!known) this.hosts.push({ name, label: label || name, link: 'connecting' })
          else if (label) known.label = label
          Object.assign(this.on(name)!, { color, icon })
          this.#start(this.on(name)!)
        }
        return
      } catch {
        // That the connection is gone the hosts say
      }
    }
  }

  #asking = 0
  /** Another server may answer after a gap, and reach other hosts. */
  #again() {
    clearTimeout(this.#asking)
    this.#asking = setTimeout(() => void this.#others(this.#all), TOGETHER) as unknown as number
  }

  async #follow(host: Host, signal: AbortSignal) {
    const { name } = host
    let failures = 0
    let known = false
    while (!signal.aborted) {
      const health = () => call('GET', daemon(name, 'health'), undefined, signal).then(() => undefined, (error) => error)
      // Browsers let only one WebSocket at a time wait for its server. One for a host that is off would hold up all
      // the others, for a conversation that is there too, so a plain request finds out first
      let problem = name ? await health() : undefined
      const { opened } = problem ? { opened: false } : await listen(daemon(name, 'events?steps=1&windows=1'), (frame) => {
        failures = 0
        if (known && frame.type === 'snapshot') this.#again()
        known = true
        this.#take(host, frame)
      }, signal)
      if (signal.aborted) return
      this.#doubt(host)
      if (!known) void this.#recall()
      let off = false
      if (!opened) {
        // A refused socket does not say why
        problem ??= await health()
        // For the unnamed one it is mostly the server itself that is not well
        if (problem instanceof ApiError && problem.status !== 401 && (name || away(problem))) {
          off = true
          host.problem = problem.message
          if (host.link === 'lost') this.#forget(host)
        }
      }
      // A laptop may sleep for days. One that was there a moment ago is likely back soon,
      // and without a network here nothing is known about it
      // While no host is there someone waits, so it is looked for more often
      const waited = !name && !document.hidden && this.link !== 'live'
      const longest = waited ? 4000 : off && (!known || failures > 12) ? 60_000 : undefined
      await pause(backoff(failures++, longest), signal)
    }
  }

  /** Its stream has ended. What was live stays as it was for a while. */
  #doubt(host: Host) {
    if (host.link === 'live') host.left ??= Date.now()
    if (host.link !== 'live') host.link = 'lost'
    else if (!this.#doubts.has(host.name)) {
      this.#doubts.set(host.name, grace(GRACE, () => {
        this.#doubts.delete(host.name)
        host.link = 'lost'
        if (host.problem) this.#forget(host)
      }))
    }
  }

  /** What a host that is off had. That of the unnamed one stays to be read. */
  #forget(host: Host) {
    if (!host.name) return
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
        // The server has not told a name
        if (!name) host.label ||= frame.host
        host.asOf = host.left = undefined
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
  waiting: 'Needs input',
  done: 'Done',
  idle: 'Idle',
  error: 'Failed',
}

/** A group of the lists: a state, or the quick chats. */
export type Part = State | 'quick'
export const partLabel: Record<Part, string> = { ...stateLabel, quick: 'Quick chats' }

export interface Group { part: Part; sessions: Session[] }

const parts: Part[] = ['waiting', 'error', 'working', 'quick', 'done', 'idle']

/** A quick chat that needs the user is where all of those are. */
const partOf = (s: Session): Part => (s.quick && !needsYou(s) ? 'quick' : (s.state ?? 'idle'))

/** By state, what needs the user first, each in the user's own order. A row that joins those that wait or work goes to their end, so that none above it moves. */
export function grouped(all: Session[]): Group[] {
  const by = Map.groupBy(all, partOf)
  return parts.flatMap((part) => {
    const newest = part === 'waiting' || part === 'working' ? 1 : -1
    const list = by.get(part)?.toSorted((a, b) => Number(!!b.pinned) - Number(!!a.pinned) || byRank(a, b, newest > 0) || newest * ((a.since ?? 0) - (b.since ?? 0)) || a.id.localeCompare(b.id))
    return list ? [{ part, sessions: list }] : []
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
