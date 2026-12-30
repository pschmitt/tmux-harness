// Brings one prompt of the outbox to its agent, once. For the page and the service worker alike.
//
// The daemon knows a send by the id it was given, for an hour (docs/design.md, "Sending twice"). So a send whose
// answer got lost is asked about first, and sent again only while the daemon would know it.

import { headerName } from './attachment'
import { daemon, split } from './hosts'
import { del, put } from './store'
import type { Delivery } from './types'

/** Less than the hour, as the two clocks run apart. */
const KNOWN = 50 * 60_000
/** An upload is found again for as long as the daemon runs; after this it goes up again. */
const UPLOADED = 10 * 60_000

/** `data`: the bytes, not the File. That may point at something the phone takes away, and a browser can lose one it reads from its store and puts back. */
export interface Kept { name: string; type: string; data: ArrayBuffer; thumb: string; id?: string; path?: string; up?: number }

export interface Entry {
  /** The daemon's `operationId`. */
  id: string
  /** The conversation. */
  to: string
  text: string
  replaces?: string
  /** Into the turn that runs, not after it. */
  now?: boolean
  /** Over a draft in the terminal, which is erased. */
  force?: boolean
  files: Kept[]
  /** When it was written, in Unix milliseconds. */
  at: number
  /** When it was sent without hearing what became of it. */
  tried?: number
  /** `unsure`: it may have arrived, so only the user can say whether to send it again. */
  state: 'waiting' | 'unsure' | 'failed'
  note?: string
  /** Why it failed, in the daemon's words for machines. */
  code?: string
}

/** Somebody has typed something in the terminal and not sent it. */
export const DRAFT = 'foreign_draft'

export type Result =
  | { sent: Delivery }
  /** Nothing is lost: try again. `busy`: the agent is there, but does not take it now. */
  | { later: string; busy?: boolean }
  | { failed: string; code?: string; /** The draft in the terminal, gone nevertheless. */ erased?: string }
  | { unsure: string }
  /** The conversation has another id now. */
  | { moved: string }

interface Answer { status: number; json: any; text: string }

export const LOST = 'No connection.'
/** The daemon takes it another time. */
const BUSY = ['modal_open', 'session_busy', 'session_changed', 'not_ready', 'registry_unavailable', 'moving']

export function path(id: string) {
  const [host, own] = split(id)
  return daemon(host, `sessions/${encodeURIComponent(own)}`)
}

async function ask(url: string, init: RequestInit): Promise<Answer | undefined> {
  try {
    const response = await fetch(url, { redirect: 'error', ...init })
    const text = await response.text()
    let json: any
    try {
      json = JSON.parse(text)
    } catch {
      // Not the daemon's words
    }
    return { status: response.status, json, text }
  } catch {
    return undefined
  }
}

const ok = (a: Answer) => a.status >= 200 && a.status < 300
const words = (a: Answer) => {
  const said = a.json?.message || (a.text.trimStart().startsWith('<') ? '' : a.text.trim().slice(0, 200))
  // A proxy in place of a server that is down
  return said || (a.status >= 500 ? LOST : `The request failed (${a.status}).`)
}
/** From something in between, not from the daemon: its own failures of a send say how far they got. */
const between = (a: Answer) => a.status === 401 || (a.status >= 500 && !a.json?.phase)

/** `fresh`: written just now, so there is nothing to ask first. `keep` stores what `entry` says after each step. */
export async function deliver(entry: Entry, keep: (entry: Entry) => Promise<unknown>, fresh = false, signal?: AbortSignal): Promise<Result> {
  if (!fresh || entry.tried) {
    // Also tells whether anyone is there, before a send that could get lost
    const known = await ask(daemon(split(entry.to)[0], `operations/${entry.id}`), { signal })
    if (!known) return { later: LOST }
    if (ok(known)) {
      const { state, result, error } = known.json ?? {}
      if (state === 'sent') return { sent: result }
      if (state === 'running') return { later: 'The agent has not taken it yet.' }
      if (error?.duplicateRisk) return { unsure: error.message }
    } else if (known.status !== 404) return { later: words(known) }
    // A daemon that knows no ids, or one that has forgotten this one by now
    else if (entry.tried && (known.json?.code !== 'operation_unknown' || Date.now() - entry.tried > KNOWN)) return { unsure: 'The connection was lost while it was sent.' }
    entry.tried = undefined
  }

  for (const file of entry.files) {
    if (file.id && Date.now() - (file.up ?? 0) < UPLOADED) continue
    const headers = { 'Content-Type': file.type || 'application/octet-stream', 'X-Filename': headerName(file.name) }
    const done = await ask(`${path(entry.to)}/upload`, { method: 'POST', headers, body: file.data, signal })
    if (!done) return { later: LOST }
    if (done.json?.replacedBy) return { moved: done.json.replacedBy }
    if (between(done) || done.status === 408) return { later: words(done) }
    if (!ok(done) || !done.json?.id) return { failed: `${file.name}: ${words(done)}` }
    Object.assign(file, { id: done.json.id, path: done.json.path, up: Date.now() })
    await keep(entry)
  }

  entry.tried = Date.now()
  await keep(entry)
  const { text, replaces, now, force, id } = entry
  const body = JSON.stringify({ text, images: entry.files.map((f) => f.id), operationId: id, clearFirst: true, replaces, now, force })
  const answer = await ask(`${path(entry.to)}/send`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body, signal })
  if (!answer) return { later: LOST }
  if (ok(answer)) return { sent: answer.json ?? { delivered: true, queued: false, verified: false } }
  if (between(answer)) return { later: words(answer) }
  if (answer.json?.duplicateRisk) return { unsure: words(answer) }
  // From here on it certainly did not arrive
  entry.tried = undefined
  if (answer.json?.replacedBy) return { moved: answer.json.replacedBy }
  if (BUSY.includes(answer.json?.code)) return { later: words(answer), busy: true }
  const { code, erased } = answer.json ?? {}
  return { failed: code === DRAFT ? 'There is an unsent draft in the terminal.' : words(answer), code, erased }
}

/** Puts down what came of it; the entry as it is now, or nothing when it is through. */
export async function settle(entry: Entry, result: Result): Promise<Entry | undefined> {
  if ('sent' in result) return void (await del('outbox', entry.id))
  const now: Entry =
    'moved' in result ? { ...entry, to: atHostOf(entry.to, result.moved) }
    : 'failed' in result ? { ...entry, state: 'failed', note: result.failed, code: result.code }
    : 'unsure' in result ? { ...entry, state: 'unsure', note: result.unsure }
    : { ...entry, note: result.later }
  await put('outbox', now)
  return now
}

function atHostOf(old: string, now: string) {
  const [host] = split(old)
  return host ? `${host}/${now}` : now
}

/** One at a time for each conversation, over all tabs and the service worker. `free`: only when nobody else is at it. */
export async function alone<T>(to: string, act: () => Promise<T>, free = false): Promise<T | undefined> {
  if (!navigator.locks) return act()
  return navigator.locks.request(`outbox ${to}`, { ifAvailable: free }, (lock) => (lock ? act() : undefined)) as Promise<T | undefined>
}
