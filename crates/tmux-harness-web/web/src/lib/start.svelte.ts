// What a new conversation is started with: for the sheet (NewSession) and the box of the start page (StartBox).

import { untrack } from 'svelte'
import { offered } from './agents'
import { away, call, reason } from './api'
import { recentFolders } from './folders'
import { at, daemon, split } from './hosts'
import { prefs } from './prefs.svelte'
import { sessions } from './sessions.svelte'
import { starts } from './starts.svelte'
import type { Agent, Dirs } from './types'

const MESSAGE = 'new message'

/** The first message, the same in both. Kept until it goes out, so that neither a closed sheet nor a reload loses it. */
class Draft {
  #text = $state(localStorage.getItem(MESSAGE) ?? '')
  get text() { return this.#text }
  set text(text: string) {
    this.#text = text
    if (text.trim()) localStorage.setItem(MESSAGE, text)
    else localStorage.removeItem(MESSAGE)
  }
}
export const draft = new Draft()

/** What each host can start, for the time without a connection. */
export async function learnAgents() {
  for (const { name, link } of sessions.hosts) {
    if (link !== 'live' || learned.has(name)) continue
    learned.add(name)
    try {
      learn(name, await call<Offer>('GET', daemon(name, 'agents')))
    } catch {
      learned.delete(name)
    }
  }
}
const learned = new Set<string>()

type Offer = Agent[] | { agents: Agent[]; quick?: boolean }
const canQuick = (host: string) => localStorage.getItem(`quick ${host}`) === 'yes'
function learn(host: string, answer: Offer): Agent[] {
  const { agents, quick } = Array.isArray(answer) ? { agents: answer } : answer
  localStorage.setItem(`agents ${host}`, JSON.stringify(agents))
  localStorage.setItem(`quick ${host}`, quick ? 'yes' : 'no')
  return agents
}

/** What the hosts were last heard to have, each agent once. */
export function everyAgent(): Agent[] {
  const all = new Map<string, Agent>()
  for (const { name } of sessions.hosts) {
    for (const agent of JSON.parse(localStorage.getItem(`agents ${name}`) ?? '[]') as Agent[]) if (!all.has(agent.id)) all.set(agent.id, agent)
  }
  return [...all.values()]
}

/** Create it while a component is set up: it asks the host for its agents and folders as long as that is there. */
export class Starter {
  host = $state('')
  /** Those of the host; none while it has not said. */
  #known = $state.raw<Agent[]>([])
  agents = $derived(this.#known.length ? offered(this.#known, prefs.agents) : [])
  agentId = $state('')
  model = $state('')
  tmux = $state('')
  folder = $state('~')
  /** Chosen here, so that they stay to choose from. */
  #chosen = $state.raw<string[]>([])
  /** Where the last one was started, if that folder is still there. */
  #started = $state('')
  /** The host has said that there is such a folder. */
  found = $state(false)
  problem = $state('')
  busy = $state(false)
  /** Its daemon can start quick chats. */
  quickable = $state(false)
  #quick = $state(localStorage.getItem('quick') === 'on')
  /** To be a quick chat, as the last one was. */
  get quick() { return this.#quick && this.quickable }
  set quick(on: boolean) {
    this.#quick = on
    localStorage.setItem('quick', on ? 'on' : 'off')
  }
  /** It runs in the background: the page does not go there. */
  stays = $derived(this.quick || !prefs.openNew)

  agent = $derived(this.agents.find((a) => a.id === this.agentId))
  #here = $derived(sessions.all.filter((s) => s.host === this.host))
  tmuxSessions = $derived([...new Map(this.#here.map((s) => [s.tmuxSession, s.tmuxSessionName || s.tmuxSession]))])
  /** Where work goes on already is where a new conversation most often belongs. */
  recent = $derived(recentFolders(this.#started ? [...this.#chosen, this.#started] : this.#chosen, this.#here))
  #live = $derived(sessions.on(this.host)?.link === 'live')
  /** Its host did not answer just now. */
  #away = $state(false)
  /** It cannot start now, and will once its host is there. */
  waits = $derived(!this.#live || this.#away)
  why = $derived(sessions.link === 'live' ? `${sessions.on(this.host)?.label || 'That computer'} is not connected. It starts once it is.` : 'No connection. It starts once there is one.')
  ready = $derived(!this.busy && !!this.agent && (this.quick ? !!draft.text.trim() : this.found || this.waits))

  constructor(host: string, wanted = '') {
    this.host = host
    this.folder = this.#last() ?? '~'
    const { again } = starts
    if (again?.host === host && wanted === again.agentId) {
      if (again.quick) this.#quick = true
      else this.use(again.cwd)
      this.model = again.model ?? ''
      this.tmux = again.tmux ? at(host, again.tmux) : ''
    }
    starts.again = undefined
    $effect(() => {
      const from = this.host
      // Once more when it is back
      void this.#live
      void untrack(() => this.#load(from, wanted))
    })
    // What was kept may be gone by now: then it is the home
    $effect(() => {
      const path = daemon(this.host, `dirs?${new URLSearchParams({ path: this.folder, q: '\n' })}`)
      void this.#live
      let current = true
      this.found = false
      void call<Dirs>('GET', path).then((answer) => {
        if (!current) return
        this.found = true
        this.#away = false
        this.folder = answer.current
        if (this.folder === this.#last()) this.#started = this.folder
      }, (error) => { if (current) this.#failed(error) })
      return () => { current = false }
    })
  }

  get #key() { return this.host ? `folder ${this.host}` : 'folder' }
  #last() { return localStorage.getItem(this.#key) }

  #failed(error: unknown) {
    this.#away = away(error)
    if (!this.#away) this.problem = reason(error)
  }

  #offer(agents: Agent[], wanted: string) {
    this.#known = agents
    this.quickable = canQuick(this.host)
    const pick = [this.agentId, wanted, localStorage.getItem('agent')]
    this.agentId = pick.map((id) => this.agents.find((a) => a.id === id)).find(Boolean)?.id ?? this.agents[0]?.id ?? ''
  }

  async #load(from: string, wanted: string) {
    const kept = `agents ${from}`
    if (!this.#known.length) this.#offer(JSON.parse(localStorage.getItem(kept) ?? '[]'), wanted)
    try {
      const answer = learn(from, await call<Offer>('GET', daemon(from, 'agents')))
      if (from === this.host) this.#offer(answer, wanted)
    } catch (error) {
      if (from === this.host) this.#failed(error)
    }
  }

  /** The host is another one: so are its agents, folders and tmux sessions. */
  moved() {
    this.#known = []
    this.quickable = canQuick(this.host)
    this.#away = false
    this.#chosen = []
    this.model = this.tmux = this.problem = this.#started = ''
    this.folder = this.#last() ?? '~'
  }

  use(path: string) {
    this.quick = false
    this.folder = path
    this.#chosen = [path, ...this.#chosen.filter((c) => c !== path)]
  }

  /** Starts it, with the draft as its prompt; without a connection it waits in the list. Nothing when it was refused. */
  async start(): Promise<{ id: string } | { queued: true } | undefined> {
    const { agent, host, folder, quick, stays: stay } = this
    if (!agent || !this.ready) return
    this.busy = true
    this.problem = ''
    const text = draft.text.trim()
    const made = await starts.add({
      host, agentId: agent.id, agent: agent.kind, label: agent.label, color: agent.color, cwd: folder, command: agent.own ? agent.command : undefined,
      model: this.model || undefined, tmux: split(this.tmux)[1] || undefined, text, quick, stay,
    }, !this.waits && (quick || this.found))
    this.busy = false
    if ('problem' in made) return void (this.problem = `Not started: ${made.problem}`)
    localStorage.setItem('agent', agent.id)
    if (!quick) localStorage.setItem(this.#key, folder)
    // Not what was typed meanwhile
    if (draft.text.trim() === text) draft.text = ''
    return made
  }
}
