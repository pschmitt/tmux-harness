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
  | { type: 'notes'; id: string; items: Note[] }

export type Note = Extract<Item, { kind: 'system' }>

/** A system message that says something went wrong. */
export const failed = (item: Note) => ['error', 'failed', 'retrying'].includes(item.status ?? '')

/** What the agent did between two messages is one block, and so are notices that follow each other. */
export function blocks(items: Item[]): Block[] {
  const out: Block[] = []
  for (const item of items) {
    // Trouble stays on its own, where it cannot be folded away
    if (item.kind === 'system' && !failed(item)) {
      const last = out.at(-1)
      if (last?.type === 'notes') last.items.push(item)
      else out.push({ type: 'notes', id: item.id, items: [item] })
      continue
    }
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

const bare = (text: string) => text.toLowerCase().replace(/[^a-z0-9]/g, '')

/** A tool call's summary without the tool's name, which stands before it anyway. */
export function brief(name: string, summary: string): string {
  const prefix = /^([^\s:]+): /.exec(summary)
  // The daemon shortens long names: "search/web/query" is "mcp__…_search__web__query"
  if (prefix && bare(name).endsWith(bare(prefix[1]!))) return summary.slice(prefix[0].length)
  return bare(name).endsWith(bare(summary)) ? '' : summary
}

/** The input of a shell tool as the command it is, not as its JSON. */
export function command(name: string, input: string): string {
  if (!/(bash|shell|exec_command|run_command)$/i.test(name)) return input
  try {
    const parsed = JSON.parse(input)
    const found = parsed.command ?? parsed.cmd ?? parsed.CommandLine
    // Codex gives the argument list, often of a shell around the command
    if (Array.isArray(found)) return /sh$/.test(found[0]) && /^-l?c$/.test(found[1]) ? found.slice(2).join(' ') : found.join(' ')
    return typeof found === 'string' ? found : input
  } catch {
    // Cut short, or no JSON at all
    return input
  }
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
