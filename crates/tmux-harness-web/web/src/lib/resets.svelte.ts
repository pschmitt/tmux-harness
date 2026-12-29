import { ApiError, away, backoff, call, pause, reason } from './api'
import { daemon } from './hosts'
import type { SavedResets } from './types'
import { usage } from './usage.svelte'

/** The account whose saved reset is being asked about; ResetDialog.svelte asks. */
export const resetting = $state<{ asked?: { host: string; agentId: string } }>({})

export type Answer = { outcome: string; left?: number } | { problem: string; unknown?: boolean; changed?: boolean; lost?: boolean }

/**
 * Uses one. `operationId` stands for this one use: asked again with it, after an answer that got
 * lost, no second one is used. `lost`: an earlier try got no answer, so it may have used one.
 */
export async function useReset(host: string, agentId: string, operationId: string, available: number, id?: string): Promise<Answer> {
  for (let failures = 0; ; ) {
    try {
      const done = await call<{ outcome: string; resets?: SavedResets }>('POST', daemon(host, `usage/${encodeURIComponent(agentId)}/reset`), { operationId, available, id })
      void usage.load(host)
      return { outcome: done.outcome, left: done.resets?.available }
    } catch (error) {
      const open = away(error) || (error instanceof ApiError && error.duplicateRisk)
      if (open && failures < 5) {
        await pause(backoff(failures++))
        continue
      }
      const changed = error instanceof ApiError && error.code === 'resets_changed'
      if (changed) await usage.load(host)
      return { problem: reason(error), unknown: open, changed, lost: failures > 0 }
    }
  }
}
