// The latest messages of subagents. They come by plain requests, over the connection that is open already: a
// WebSocket needs a new one, and browsers let only one of them at a time wait for its server.

import { ApiError, call } from './api'
import { adoptItem, hostOf } from './hosts'
import { openable, ordered, taskPath } from './tasks'
import type { Item, Task } from './types'

/** How many messages come at a time: little enough for a slow connection. */
export const PAGE = 20
/** What is kept of each, and of how many. */
const KEPT = 60
const SUBAGENTS = 12
/** How many are read ahead when the list opens. */
const AHEAD = 4
/** For so long, in ms, what was read ahead of one that runs is good enough. */
const FRESH = 10_000

/** `earlier`: how many messages there are before these. */
export type Latest = { items: Item[]; earlier: number }

const kept = new Map<string, Latest & { at: number }>()
const busy = new Map<string, Promise<Latest>>()
const name = (conversation: string, id: string) => `${conversation} ${id}`

export const seen = (conversation: string, id: string): Latest | undefined => kept.get(name(conversation, id))

export function keep(conversation: string, id: string, { items, earlier }: Latest) {
  if (!items.length) return
  const key = name(conversation, id)
  const cut = Math.max(0, items.length - KEPT)
  kept.delete(key)
  kept.set(key, { items: items.slice(cut), earlier: earlier + cut, at: Date.now() })
  if (kept.size > SUBAGENTS) kept.delete(kept.keys().next().value!)
}

async function page(conversation: string, id: string, query: string): Promise<Latest> {
  const { items, nextCursor } = await call<{ items: Item[]; nextCursor?: number }>('GET', `${taskPath(conversation, id, 'items')}?${query}`)
  return { items: items.map((item) => adoptItem(hostOf(conversation), item)), earlier: nextCursor ?? 0 }
}

/** The latest messages; one request for all who ask meanwhile. An older daemon knows a subagent only by its `transcript`. */
export function latest(conversation: string, id: string, transcript?: string): Promise<Latest> {
  const key = name(conversation, id)
  const running = busy.get(key)
  if (running) return running
  const query = `limit=${PAGE}&maxBody=4000`
  const asked = page(conversation, id, query)
    .catch((error) => {
      if (transcript && transcript !== id && error instanceof ApiError && error.status === 404) return page(conversation, transcript, query)
      throw error
    })
    .then((found) => (keep(conversation, id, found), found))
    .finally(() => busy.delete(key))
  busy.set(key, asked)
  return asked
}

/** The messages before those one has. */
export const before = (conversation: string, id: string, { items, earlier }: Latest) =>
  page(conversation, id, `limit=${PAGE * 2}&before=${earlier}&beforeId=${encodeURIComponent(items[0]!.id)}`)

/** Reads those ahead that are likely to be opened: the ones that run, then the latest that ended. */
export async function ahead(conversation: string, tasks: Task[], signal: AbortSignal) {
  for (const task of ordered(tasks.filter((t) => t.kind === 'agent' && openable(t))).slice(0, AHEAD)) {
    if (signal.aborted) return
    const had = kept.get(name(conversation, task.id))
    if (had && (task.status !== 'running' ? had.at > (task.endedAt ?? 0) : Date.now() - had.at < FRESH)) continue
    // Whoever opens it hears what is wrong
    await latest(conversation, task.id, task.transcript).catch(() => {})
  }
}

/**
 * What there is once `news`, the latest messages, have come. They go on from what one has if they have a message in
 * common; else something is missing between them, and only the news are sure to be complete.
 */
export function join(had: Latest, news: Latest, merge: (items: Item[], incoming: Item[]) => Item[]): Latest {
  const known = new Set(had.items.map((item) => item.id))
  if (news.earlier < had.earlier || !news.items.some((item) => known.has(item.id))) return news
  return { items: merge(had.items, news.items), earlier: had.earlier }
}
