import type { Item, ToolItem } from './types'

/** Puts items in by id: one that is there already changes in place. */
export function merge(items: Item[], incoming: Item[]): Item[] {
  if (!incoming.length) return items
  const next = items.slice()
  const at = new Map(next.map((item, i) => [item.id, i]))
  for (const item of incoming) {
    const i = at.get(item.id)
    if (i === undefined) {
      at.set(item.id, next.length)
      next.push(item)
    } else next[i] = item
  }
  return next
}

export type Block =
  | { type: 'item'; id: string; item: Exclude<Item, ToolItem> }
  | { type: 'work'; id: string; items: ToolItem[] }

/** What the agent did between two messages is one block. */
export function blocks(items: Item[]): Block[] {
  const out: Block[] = []
  for (const item of items) {
    if (item.kind === 'user' || item.kind === 'assistant' || item.kind === 'system') {
      out.push({ type: 'item', id: item.id, item })
      continue
    }
    if (item.kind === 'thinking' && !item.text.trim()) continue
    const last = out.at(-1)
    if (last?.type === 'work') last.items.push(item)
    else out.push({ type: 'work', id: `work-${item.id}`, items: [item] })
  }
  return out
}

const count = (n: number, one: string, many: string) => (n ? [`${n} ${n === 1 ? one : many}`] : [])

/** "3 tool calls, 2 edits, 1 failed" */
export function workSummary(items: ToolItem[]): string {
  const of = (test: (i: ToolItem) => boolean) => items.filter(test).length
  const parts = [
    ...count(of((i) => i.kind === 'tool_call'), 'tool call', 'tool calls'),
    ...count(of((i) => i.kind === 'diff'), 'edit', 'edits'),
    ...count(of((i) => i.kind === 'shell'), 'command of yours', 'commands of yours'),
    ...count(of((i) => i.kind !== 'thinking' && i.status === 'error'), 'failed', 'failed'),
  ]
  return parts.join(', ') || 'Thinking'
}

const plain = (text: string) => text.replace(/\s+/g, ' ').trim()

/** Whether a prompt of the transcript is the one that was sent. */
export const samePrompt = (a: string, b: string) => plain(a) === plain(b)

export function ago(seconds: number, now = Date.now() / 1000): string {
  const s = Math.max(0, now - seconds)
  if (s < 60) return 'now'
  if (s < 3600) return `${Math.floor(s / 60)} min`
  if (s < 86400) return `${Math.floor(s / 3600)} h`
  return `${Math.floor(s / 86400)} d`
}

export const shortPath = (path: string) => path.replace(/^\/(?:home|Users)\/[^/]+(?=\/|$)/, '~')

/** "2 min 14 s", for something that is still going on. */
export function lasting(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds))
  if (s < 60) return `${s} s`
  if (s < 3600) return `${Math.floor(s / 60)} min ${s % 60} s`
  return `${Math.floor(s / 3600)} h ${Math.floor((s % 3600) / 60)} min`
}

/** How well `text` matches what was typed: lower is better, `undefined` is no match. */
export function matches(text: string, typed: string): number | undefined {
  const hay = text.toLowerCase()
  let score = 0
  for (const word of typed.toLowerCase().split(/\s+/).filter(Boolean)) {
    const at = hay.indexOf(word)
    if (at < 0) return undefined
    score += at && /\w/.test(hay[at - 1]!) ? at + 50 : at
  }
  return score
}
