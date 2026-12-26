// What a new conversation is started with: for the sheet (NewSession) and the box of the start page (StartBox).

import { untrack } from 'svelte'
import { call, reason } from './api'
import { sendFirst } from './first.svelte'
import { recentFolders } from './folders'
import { daemon, split } from './hosts'
import { sessions } from './sessions.svelte'
import type { Agent, Dirs, Session } from './types'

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

/** Create it while a component is set up: it asks the host for its agents and folders as long as that is there. */
export class Starter {
  host = $state('')
  agents = $state.raw<Agent[]>([])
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

  agent = $derived(this.agents.find((a) => a.id === this.agentId))
  #here = $derived(sessions.all.filter((s) => s.host === this.host))
  tmuxSessions = $derived([...new Map(this.#here.map((s) => [s.tmuxSession, s.tmuxSessionName || s.tmuxSession]))])
  /** Where work goes on already is where a new conversation most often belongs. */
  recent = $derived(recentFolders(this.#started ? [...this.#chosen, this.#started] : this.#chosen, this.#here))
  ready = $derived(!this.busy && !!this.agent && this.found)

  constructor(host: string, wanted = '') {
    this.host = host
    this.folder = this.#last() ?? '~'
    $effect(() => {
      const from = this.host
      void untrack(() => this.#load(from, wanted))
    })
    // What was kept may be gone by now: then it is the home
    $effect(() => {
      const path = daemon(this.host, `dirs?${new URLSearchParams({ path: this.folder, q: '\n' })}`)
      let current = true
      this.found = false
      void call<Dirs>('GET', path).then((answer) => {
        if (!current) return
        this.found = true
        this.folder = answer.current
        if (this.folder === this.#last()) this.#started = this.folder
      }, (error) => { if (current) this.problem = reason(error) })
      return () => { current = false }
    })
  }

  get #key() { return this.host ? `folder ${this.host}` : 'folder' }
  #last() { return localStorage.getItem(this.#key) }

  async #load(from: string, wanted: string) {
    try {
      const answer = await call<Agent[] | { agents: Agent[] }>('GET', daemon(from, 'agents'))
      if (from !== this.host) return
      this.agents = Array.isArray(answer) ? answer : answer.agents
      const last = localStorage.getItem('agent')
      this.agentId = this.agents.find((a) => a.id === wanted)?.id ?? this.agents.find((a) => a.id === last)?.id ?? this.agents[0]?.id ?? ''
    } catch (error) {
      if (from === this.host) this.problem = reason(error)
    }
  }

  /** The host is another one: so are its agents, folders and tmux sessions. */
  moved() {
    this.agents = []
    this.#chosen = []
    this.model = this.tmux = this.problem = this.#started = ''
    this.folder = this.#last() ?? '~'
  }

  use(path: string) {
    this.folder = path
    this.#chosen = [path, ...this.#chosen.filter((c) => c !== path)]
  }

  /** Starts it, sends the draft along, and returns its id; nothing when that failed. */
  async start(): Promise<string | undefined> {
    const { agent, host, folder } = this
    if (!agent || !this.ready) return
    this.busy = true
    this.problem = ''
    try {
      const body = { agent: agent.kind, agentId: agent.id, cwd: folder, model: this.model || undefined, tmuxSession: split(this.tmux)[1] || undefined }
      const session = sessions.put(host, await call<Session>('POST', daemon(host, 'sessions/new'), body))
      localStorage.setItem('agent', agent.id)
      localStorage.setItem(this.#key, folder)
      if (draft.text.trim()) void sendFirst(session, draft.text.trim())
      draft.text = ''
      return session.id
    } catch (error) {
      this.problem = `Not started: ${reason(error)}`
    } finally {
      this.busy = false
    }
  }
}
