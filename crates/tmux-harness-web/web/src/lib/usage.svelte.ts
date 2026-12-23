import { call } from './api'
import { daemon } from './hosts'
import type { AgentUsage } from './types'

/**
 * The usage limits of each host's accounts. Asked once when its events connect;
 * after that `usage.updated` tells what changed, so nothing here polls.
 */
class Usage {
  byHost = $state.raw<Record<string, AgentUsage[]>>({})

  async load(host: string) {
    try {
      this.set(host, (await call<{ usage: AgentUsage[] }>('GET', daemon(host, 'usage'))).usage)
    } catch {
      // Without numbers there is nothing to show
    }
  }

  set(host: string, usage: AgentUsage[]) {
    this.byHost = { ...this.byHost, [host]: [...usage].sort((a, b) => a.agentId.localeCompare(b.agentId)) }
  }

  of(host: string, agentId: string) {
    return this.byHost[host]?.find((u) => u.agentId === agentId)
  }
}

export const usage = new Usage()
