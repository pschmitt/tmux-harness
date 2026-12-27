// Prompts with files that wait in an agent's queue. The queue has only their words, so this browser keeps the files
// until the agent gets to them: for another look after a reload, or after another conversation was shown.

import type { Kept } from './deliver'
import { QUEUED } from './store'

export interface Queued { id: string; text: string; files: Kept[] }
/** Without the bytes, which are in the cache. */
interface Note { id: string; to: string; at: number; text: string; files: Omit<Kept, 'data'>[] }

const LONGEST = 24 * 60 * 60_000
const address = (id: string, n: number) => `/queued/${id}/${n}`

function notes(): Note[] {
  try {
    return JSON.parse(localStorage.getItem(QUEUED) ?? '[]') as Note[]
  } catch {
    return []
  }
}
function write(list: Note[]) {
  try {
    if (list.length) localStorage.setItem(QUEUED, JSON.stringify(list))
    else localStorage.removeItem(QUEUED)
  } catch {
    // Full, or not allowed: then they are there for as long as the conversation is open
  }
}

export async function keep(to: string, { id, text, files }: Queued) {
  if (!('caches' in globalThis) || notes().some((n) => n.id === id)) return
  write([...notes(), { id, to, at: Date.now(), text, files: files.map(({ data: _, ...rest }) => rest) }])
  try {
    const cache = await caches.open(QUEUED)
    await Promise.all(files.map((f, n) => cache.put(address(id, n), new Response(f.data))))
  } catch {
    write(notes().filter((n) => n.id !== id))
  }
}

export async function forget(id: string) {
  const note = notes().find((n) => n.id === id)
  if (!note) return
  write(notes().filter((n) => n.id !== id))
  const cache = await caches.open(QUEUED).catch(() => undefined)
  await Promise.all(note.files.map((_, n) => cache?.delete(address(id, n)))).catch(() => {})
}

/** Those of a conversation, as far as they are still there in full. */
export async function queuedFor(to: string): Promise<Queued[]> {
  const found: Queued[] = []
  for (const { id, to: whose, at, text, files } of notes()) {
    if (Date.now() - at > LONGEST) void forget(id)
    else if (whose === to) {
      const cache = await caches.open(QUEUED).catch(() => undefined)
      const data = await Promise.all(files.map(async (_, n) => (await cache?.match(address(id, n)))?.arrayBuffer())).catch(() => [])
      if (data.length === files.length && data.every((d) => d)) found.push({ id, text, files: files.map((f, n) => ({ ...f, data: data[n]! })) })
    }
  }
  return found
}
