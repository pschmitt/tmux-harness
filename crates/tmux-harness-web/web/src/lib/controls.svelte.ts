import { ApiError, call, reason, session as path } from './api'
import { effortName, effortNow, modeLabel, modelName, stageAfter, type Stage } from './controls'
import { daemon } from './hosts'
import { sessions } from './sessions.svelte'
import { toast } from './toasts.svelte'
import type { Agent, Model, Session } from './types'

export type What = 'model' | 'mode' | 'effort'
export interface Switch {
  target: string
  state: 'sending' | 'requested' | 'failed'
  /** The model or effort before: the daemon reports the new one when the agent says it. */
  from?: string
  stage?: Stage
  problem?: string
}

/** The status line of an agent comes a little after its answer. */
const GRACE = 3000

const now = (session: Session, what: What) => (what === 'effort' ? effortNow(session) : session.model)

class Controls {
  /** The sheet that is open, and for which conversation. */
  picking = $state.raw<{ id: string; what: What | 'usage' }>()
  #switches = $state.raw<Record<string, Switch>>({})

  get(id: string, what: What): Switch | undefined {
    return this.#switches[`${what} ${id}`]
  }

  set(id: string, what: What, value: Switch | undefined) {
    const { [`${what} ${id}`]: _, ...rest } = this.#switches
    this.#switches = value ? { ...rest, [`${what} ${id}`]: value } : rest
  }

  async to(session: Session, what: What, target: string) {
    const { id } = session
    const from = now(session, what)
    if (this.get(id, what)?.state === 'sending') return
    this.set(id, what, { target, from, state: 'sending' })
    try {
      await call('POST', `${path(id)}/${what}`, { [what]: target })
      this.set(id, what, what === 'mode' ? undefined : { target, from, state: 'requested', stage: stageAfter(undefined, session.state) })
    } catch (error) {
      // The mode route says why in `error`, which `ApiError` keeps as the code
      const problem = what === 'mode' && error instanceof ApiError && error.code ? error.code : reason(error)
      this.set(id, what, { target, from, state: 'failed', problem })
      // An open sheet says it itself
      if (this.picking?.id !== id || this.picking.what !== what)
        toast(`Couldn't switch to ${{ mode: modeLabel, model: modelName, effort: effortName }[what](target)}: ${problem}`)
    }
  }

  /** Forgets the switches that the agent has reported, and those that it had a whole turn to report. */
  follow(all: Session[]) {
    for (const [key, change] of Object.entries(this.#switches)) {
      if (change.state !== 'requested' || change.stage === 'over') continue
      const [what, id] = [key.slice(0, key.indexOf(' ')) as What, key.slice(key.indexOf(' ') + 1)]
      const session = all.find((s) => s.id === id)
      if (!session) continue
      if (now(session, what) !== change.from) {
        this.set(id, what, undefined)
        continue
      }
      const stage = stageAfter(change.stage, session.state)
      if (stage === change.stage) continue
      const changed = { ...change, stage }
      this.set(id, what, changed)
      if (stage === 'over') setTimeout(() => this.#give(id, what, changed), GRACE)
    }
  }

  /** The agent did not take it, whatever it said. */
  #give(id: string, what: What, change: Switch) {
    if (this.get(id, what) !== change) return
    this.set(id, what, undefined)
    const session = sessions.find(id)
    if (!session || what !== 'effort' || !change.from || change.from === change.target || now(session, what) !== change.from) return
    toast(`Couldn't switch to ${effortName(change.target)}: the agent still uses ${effortName(change.from)}.`)
  }
}

export const controls = new Controls()

export async function models(session: Session): Promise<Model[]> {
  const answer = await call<Agent[] | { agents: Agent[] }>('GET', daemon(session.host, 'agents'))
  const agents = Array.isArray(answer) ? answer : answer.agents
  return (agents.find((a) => a.id === session.agentId) ?? agents.find((a) => a.kind === session.agent))?.models ?? []
}
