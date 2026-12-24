import { call } from './api'
import { daemon } from './hosts'
import type { Agent, AgentUsage } from './types'

/**
 * The usage limits of each host's accounts. Asked once when its events connect;
 * after that `usage.updated` tells what changed, so nothing here polls.
 */
class Usage {
  byHost = $state.raw<Record<string, AgentUsage[]>>({})

  /** What the accounts are called and their colours, also of one with no conversation open. */
  #agents = $state.raw<Record<string, Agent[]>>({})

  async load(host: string) {
    void this.#name(host)
    try {
      this.set(host, (await call<{ usage: AgentUsage[] }>('GET', daemon(host, 'usage'))).usage)
    } catch {
      // Without numbers there is nothing to show
    }
  }

  set(host: string, usage: AgentUsage[]) {
    this.byHost = { ...this.byHost, [host]: [...usage].sort((a, b) => a.agentId.localeCompare(b.agentId)) }
  }

  async #name(host: string) {
    try {
      const answer = await call<Agent[] | { agents: Agent[] }>('GET', daemon(host, 'agents'))
      this.#agents = { ...this.#agents, [host]: Array.isArray(answer) ? answer : answer.agents }
    } catch {
      // They go by their ids and the colours of their kind
    }
  }

  agent(host: string, id: string) {
    return this.#agents[host]?.find((a) => a.id === id)
  }

  of(host: string, agentId: string) {
    return this.byHost[host]?.find((u) => u.agentId === agentId)
  }
}

export const usage = new Usage()
