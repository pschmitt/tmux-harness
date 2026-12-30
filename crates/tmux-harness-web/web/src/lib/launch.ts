// Starts one conversation of the list of those that wait (starts.svelte.ts), once.
//
// The daemon knows a start by the id it was given, for an hour (docs/design.md, "Sending twice"). So one whose answer
// got lost is started again only while the daemon would answer with the agent that runs already.

import { ApiError, away, call, reason } from './api'
import { daemon } from './hosts'
import type { Dirs, Session } from './types'

/** Less than the hour, as the two clocks run apart. */
const KNOWN = 50 * 60_000

export interface Start {
  /** The daemon's `operationId`. */
  id: string
  host: string
  /** The configured agent, its kind, and what to call it. */
  agentId: string
  agent: string
  label: string
  color?: string
  cwd: string
  /** What to run instead of the host's command for that agent. */
  command?: string
  model?: string
  /** The tmux session, as its host calls it. */
  tmux?: string
  text: string
  /** A quick chat: its host finds a folder for it, and the agent gets `text` as it starts. */
  quick?: boolean
  /** The page stays where it is. */
  stay?: boolean
  /** When it was written, in Unix milliseconds. */
  at: number
  /** When it was tried without hearing what became of it. */
  tried?: number
  /** `unsure`: it may run, so only the user can say whether to start it again. */
  state: 'waiting' | 'unsure' | 'failed'
  note?: string
}

export type Launched =
  | { session: Session }
  /** Nothing is lost: try again. */
  | { later: string }
  | { failed: string }
  | { unsure: string }

const LOST = 'The connection was lost while it was started.'
const passes = (error: unknown) => away(error) || (error instanceof ApiError && error.status === 401)

/** `seen`: its host has just said that there is such a folder. `keep` stores what `start` says before it goes out. */
export async function launch(start: Start, keep: (start: Start) => void, seen = false): Promise<Launched> {
  const { id, host, cwd } = start
  if (start.tried) {
    try {
      const known = await call<any>('GET', daemon(host, `starts/${id}`))
      if (known.state === 'running') return { later: 'It is starting.' }
      if (known.error?.duplicateRisk) return { unsure: known.error.message }
    } catch (error) {
      if (passes(error)) return { later: reason(error) }
      // A daemon that knows no ids, or one that has forgotten this one by now
      if (!(error instanceof ApiError && error.code === 'operation_unknown') || Date.now() - start.tried > KNOWN) return { unsure: LOST }
    }
  } else if (!seen && !start.quick) {
    // The daemon answers with the home for one that is gone, and would start there
    try {
      const { current, displayPath } = await call<Dirs>('GET', daemon(host, `dirs?${new URLSearchParams({ path: cwd, q: '\n' })}`))
      if (displayPath === '~' && cwd !== '~' && cwd !== current) return { failed: `There is no folder ${cwd} any more.` }
    } catch (error) {
      return passes(error) ? { later: reason(error) } : { failed: reason(error) }
    }
  }
  start.tried = Date.now()
  keep(start)
  try {
    const body = { agent: start.agent, agentId: start.agentId, command: start.command, model: start.model, operationId: id, ...(start.quick ? { quick: true, prompt: start.text } : { cwd, tmuxSession: start.tmux }) }
    return { session: await call<Session>('POST', daemon(host, 'sessions/new'), body) }
  } catch (error) {
    if (passes(error)) return { later: reason(error) }
    if (!(error instanceof ApiError) || error.duplicateRisk || error.status >= 500) return { unsure: reason(error) }
    start.tried = undefined
    return { failed: reason(error) }
  }
}
