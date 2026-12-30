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

/** The end of a background task: what it was, and how it ended unless well. */
export function outcome(item: Note): { title: string; how: string } | undefined {
  if (!['ok', 'stopped', 'failed', 'running'].includes(item.status ?? '')) return
  // Claude's: Background command "Run the tests" failed (exit code 1)
  const parts = /^[A-Z][a-z]+(?: [a-z]+)* "(.+)" (.+)$/s.exec(item.text)
  // Agent "Survey" is working again: another agent sent it a message
  const how = item.status === 'running' ? 'working again' : parts?.[2]
  return { title: parts?.[1] ?? item.text, how: parts && item.status !== 'ok' ? how! : '' }
}

/** A compaction: `Conversation compacted · auto · 444k tokens`. */
export function compaction(item: Note): { title: string; how: string } | undefined {
  if (item.status !== 'compacted') return
  const [title = '', ...rest] = item.text.split(' · ')
  // That it was automatic is the usual; asked for is worth a word
  const how = rest.filter((word) => word !== 'auto').map((word) => (word === 'manual' ? 'manual' : word.replace(/^(.+) tokens$/, 'from $1 tokens')))
  return { title, how: how.join(', ') }
}

/** The first block of the answer at the end, or of what is there after `read`, up to which somebody has seen it. */
export function answerStart(list: Block[], read?: string): string | undefined {
  let start: string | undefined
  for (const block of list.toReversed()) {
    if (block.type !== 'item' || block.item.kind !== 'assistant' || block.id === read) break
    start = block.id
  }
  return start
}

/** What the agent did between two messages is one block, and so are notices that follow each other. */
export function blocks(items: Item[]): Block[] {
  const out: Block[] = []
  for (const item of items) {
    // Trouble stays on its own, where it cannot be folded away
    if (item.kind === 'system' && !failed(item) && item.status !== 'peer') {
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

/** Who another session's message is from, and what it says. */
export function sender({ status, text }: { status?: string; text: string }): { name: string; text: string } | undefined {
  const [, name, said] = (status === 'peer' && /^Message from ([^:]+): ([^]*)$/.exec(text)) || []
  return name && said ? { name, text: said } : undefined
}
