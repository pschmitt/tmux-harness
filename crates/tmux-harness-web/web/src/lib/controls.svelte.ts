import { ApiError, call, reason, session as path } from './api'
import { effortName, effortNow, modeLabel, modelName } from './controls'
import { daemon } from './hosts'
import { toast } from './toasts.svelte'
import type { Agent, Model, Session } from './types'

export type What = 'model' | 'mode' | 'effort'
export interface Switch {
  target: string
  state: 'sending' | 'requested' | 'failed'
  /** The model or effort before: the daemon reports the new one when the agent says it. */
  from?: string
  problem?: string
}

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
    const from = what === 'effort' ? effortNow(session) : session.model
    if (this.get(id, what)?.state === 'sending') return
    this.set(id, what, { target, from, state: 'sending' })
    try {
      await call('POST', `${path(id)}/${what}`, { [what]: target })
      this.set(id, what, what === 'mode' ? undefined : { target, from, state: 'requested' })
    } catch (error) {
      // The mode route says why in `error`, which `ApiError` keeps as the code
      const problem = what === 'mode' && error instanceof ApiError && error.code ? error.code : reason(error)
      this.set(id, what, { target, from, state: 'failed', problem })
      // An open sheet says it itself
      if (this.picking?.id !== id || this.picking.what !== what)
        toast(`Not switched to ${{ mode: modeLabel, model: modelName, effort: effortName }[what](target)}: ${problem}`)
    }
  }
}

export const controls = new Controls()

export async function models(session: Session): Promise<Model[]> {
  const answer = await call<Agent[] | { agents: Agent[] }>('GET', daemon(session.host, 'agents'))
  const agents = Array.isArray(answer) ? answer : answer.agents
  return (agents.find((a) => a.id === session.agentId) ?? agents.find((a) => a.kind === session.agent))?.models ?? []
}
