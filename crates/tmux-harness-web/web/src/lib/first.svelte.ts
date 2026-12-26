// The first message of a conversation that was just started. The agent takes a moment until it reads its input,
// so the message waits here, not in a view: the view changes when the agent gets its own id, and one may leave it.
// It is known by its pane, which stays the same. Kept in the browser until it is sent, so a reload does not lose it.

import { ArrowRight } from '@lucide/svelte'
import { ApiError, Unreachable, backoff, call, newId, pause, reason, session as path } from './api'
import { daemon } from './hosts'
import { sessions } from './sessions.svelte'
import { toast } from './toasts.svelte'
import type { Delivery, Session } from './types'

/** How long an agent may take to start. */
const PATIENCE = 90_000
const AGAIN = 700

export interface First {
  text: string
  /** Still on its way; else it is back, to go into the prompt, and `note` says why. */
  waiting: boolean
  note: string
}

const KEY = 'first:'
const all = $state<Record<string, First>>({})

/** What became of a try to send it. */
export type Outcome = { sent: true } | { again: true } | { sent: false; note: string }

/** Whether to go on, by how a send failed. Never again once it may have arrived. */
export function afterFailure(error: unknown): Outcome {
  if (!(error instanceof ApiError)) return { sent: false, note: `Not sent: ${reason(error)}` }
  if (error.duplicateRisk) return { sent: false, note: `It may have arrived already: ${error.message}` }
  if (error.code === 'modal_open') return { sent: false, note: ASKS }
  // Just started: its id changes, and the prompt shows a moment later than it takes input
  if (['not_ready', 'session_not_found', 'session_changed', 'session_busy', 'registry_unavailable', 'paste_unverified', 'operation_unknown'].includes(error.code ?? '')) return { again: true }
  return { sent: false, note: `Not sent: ${error.message}` }
}

/** Whether a send that was answered went anywhere. A daemon from before `whenReady` types without looking. */
export function afterDelivery(delivery: Delivery, agent: string): Outcome {
  const seen = delivery.delivered || delivery.queued || delivery.verified || agent === 'opencode'
  return seen ? { sent: true } : { sent: false, note: 'It may not have arrived: the agent had just started.' }
}

const ASKS = 'Not sent yet: the agent asks something first.'

async function attempt(s: Session, text: string): Promise<Outcome> {
  const operationId = newId()
  try {
    return afterDelivery(await call<Delivery>('POST', `${path(s.id)}/send`, { text, clearFirst: true, whenReady: true, operationId }), s.agent)
  } catch (error) {
    if (!(error instanceof Unreachable)) return afterFailure(error)
  }
  // The answer got lost: the daemon knows what became of it
  for (let tries = 0; tries < 8; tries++) {
    await pause(backoff(tries), new AbortController().signal)
    try {
      const found = await call<any>('GET', daemon(s.host, `operations/${operationId}`))
      if (found.state === 'sent') return afterDelivery(found.result, s.agent)
      if (found.state === 'failed') return afterFailure(new ApiError(502, found.error.message, found.error.code, found.error.duplicateRisk))
    } catch (error) {
      if (error instanceof ApiError && error.code === 'operation_unknown') return { again: true }
    }
  }
  return { sent: false, note: 'It may have arrived already: the connection was lost.' }
}

/** Sends `text` to the agent in that pane once it takes input. */
export async function sendFirst(started: Session, text: string, patience = PATIENCE) {
  const pane = started.paneId
  all[pane] = { text, waiting: true, note: '' }
  localStorage.setItem(KEY + pane, text)
  const end = Date.now() + patience
  let gone = 0
  while (all[pane]?.waiting) {
    const now = sessions.all.find((s) => s.paneId === pane)
    // Between two ids it is not listed for a moment
    gone = now ? 0 : gone + 1
    const outcome: Outcome =
      gone > 12 ? { sent: false, note: 'Not sent: the agent has ended.' }
      : now?.dialog ? { sent: false, note: ASKS }
      : now ? await attempt(now, text)
      : { again: true }
    if ('again' in outcome) {
      if (all[pane]?.note) return back(pane, '')
      if (Date.now() < end) {
        await new Promise((done) => setTimeout(done, AGAIN))
        continue
      }
      return back(pane, 'Not sent: the agent did not get ready in time.')
    }
    if (!outcome.sent) return back(pane, outcome.note)
    return forget(pane)
  }
}

function back(pane: string, note: string) {
  const entry = all[pane]
  if (!entry) return
  Object.assign(entry, { waiting: false, note: note || entry.note })
  // A prompt that is open takes it at once; else say where it is
  setTimeout(() => {
    const s = sessions.all.find((one) => one.paneId === pane)
    if (all[pane] && s) toast(`${s.title || s.windowName}: the first message was not sent. It is in the prompt.`, { label: 'Open', icon: ArrowRight, run: () => (location.hash = `#/s/${encodeURIComponent(s.id)}`) })
  }, 100)
}

function forget(pane: string) {
  delete all[pane]
  localStorage.removeItem(KEY + pane)
}

/** What waits for that pane, or came back from it, also from before a reload. */
export function firstOf(pane: string): First | undefined {
  const entry = all[pane]
  if (entry) return entry
  const kept = localStorage.getItem(KEY + pane)
  return kept ? { text: kept, waiting: false, note: 'The page was closed before this was sent. Look whether it arrived.' } : undefined
}

/** One wants to change it first. A try that is under way may still get through; then it is not given back. */
export function callOff(pane: string) {
  const entry = all[pane]
  if (entry?.waiting) entry.note = 'Not sent.'
}

/** It is in the prompt now. */
export const taken = forget
