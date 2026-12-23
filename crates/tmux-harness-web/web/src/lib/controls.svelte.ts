import { ApiError, call, reason, session as path } from './api'
import { modeLabel, modelName } from './controls'
import { daemon } from './hosts'
import { toast } from './toasts.svelte'
import type { Agent, Session } from './types'

export type What = 'model' | 'mode'
export interface Switch {
  target: string
  state: 'sending' | 'requested' | 'failed'
  /** The model before: the daemon reports the new one with the agent's next answer. */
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
    const { id, model: from } = session
    if (this.get(id, what)?.state === 'sending') return
    this.set(id, what, { target, from, state: 'sending' })
    try {
      await call('POST', `${path(id)}/${what}`, { [what]: target })
      this.set(id, what, what === 'model' ? { target, from, state: 'requested' } : undefined)
    } catch (error) {
      // The mode route says why in `error`, which `ApiError` keeps as the code
      const problem = what === 'mode' && error instanceof ApiError && error.code ? error.code : reason(error)
      this.set(id, what, { target, from, state: 'failed', problem })
      // An open sheet says it itself
      if (this.picking?.id !== id || this.picking.what !== what)
        toast(`Not switched to ${what === 'mode' ? modeLabel(target) : modelName(target)}: ${problem}`)
    }
  }
}

export const controls = new Controls()

export async function models(session: Session): Promise<{ id: string; label: string }[]> {
  const answer = await call<Agent[] | { agents: Agent[] }>('GET', daemon(session.host, 'agents'))
  const agents = Array.isArray(answer) ? answer : answer.agents
  return (agents.find((a) => a.id === session.agentId) ?? agents.find((a) => a.kind === session.agent))?.models ?? []
}
