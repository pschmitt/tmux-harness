import { brief, command, shortPath } from './timeline'
import type { ToolItem } from './types'

/** What a step is, for its picture and for the sum of several. */
export type Sort = 'command' | 'edit' | 'read' | 'search' | 'web' | 'agent' | 'other' | 'yours' | 'thinking'

const SORTS: [Sort, RegExp][] = [
  ['command', /^(bash|shell|exec_command|run_command|local_shell)$/],
  ['edit', /^(edit|multiedit|write|write_file|write_to_file|create_file|notebookedit|apply_patch|replace_file_content)$/],
  ['read', /^(read|read_file|view_file|view|cat)$/],
  ['search', /^(grep|glob|grep_search|find_by_name|list|ls|list_dir|toolsearch|codebase_search)$/],
  ['web', /^(webfetch|websearch|web_search|web_fetch|search_web|read_url_content)$/],
  ['agent', /^(agent|task|spawn_agent)$/],
]

export function sort(item: ToolItem): Sort {
  if (item.kind === 'diff') return 'edit'
  if (item.kind === 'shell') return 'yours'
  if (item.kind === 'thinking') return 'thinking'
  const name = item.name.toLowerCase()
  return SORTS.find(([, names]) => names.test(name))?.[0] ?? 'other'
}

const upper = (text: string) => text.charAt(0).toUpperCase() + text.slice(1)

/** "mcp__plugin_hm_concord__start_work" is `start work` of `Concord`. */
function tool(name: string): { server?: string; name: string } {
  const parts = /^mcp__(?:plugin_[^_]+_|claude_ai_)?(.+?)__(.+)$/.exec(name)
  if (!parts) return { name }
  return { server: upper(parts[1]!.replace(/[_-]+/g, ' ')), name: parts[2]!.replace(/_+/g, ' ') }
}

const base = (path: string) => path.replace(/\/+$/, '').split('/').pop() || path
const folder = (path: string) => shortPath(path.replace(/\/+$/, '').split('/').slice(0, -1).join('/'))

/** The command of a shell step, also when its input was cut short. */
function commandOf(item: Extract<ToolItem, { kind: 'tool_call' }>): string {
  const input = item.input ?? ''
  const whole = command(item.name, input)
  if (whole !== input) return whole.trim()
  const cut = /"(?:command|cmd|CommandLine)":\s*"((?:[^"\\]|\\.)*)/.exec(input)
  if (!cut) return ''
  try {
    return (JSON.parse(`"${cut[1]}"`) as string).trim()
  } catch {
    return ''
  }
}

export interface Label {
  title: string
  /** The title is the command itself. */
  code?: boolean
  /** The command, the folder or the tool: what is worth a second, smaller line. */
  detail?: string
}

const line = (text: string) => text.split('\n').find((l) => l.trim())?.trim() ?? ''

/** What a step did, in the agent's own words where it gave some. */
export function label(item: ToolItem): Label {
  if (item.kind === 'diff') return { title: `Edited ${base(item.path)}`, detail: folder(item.path) }
  if (item.kind === 'shell') return { title: 'You ran', detail: item.command }
  if (item.kind === 'thinking') return { title: 'Thinking', detail: item.text.trim().slice(0, 160) }
  const said = brief(item.name, item.summary).trim()
  const what = sort(item)
  if (what === 'command') {
    const run = line(commandOf(item))
    // Without a description the daemon's summary is the start of the command
    if (!said || (run && run.startsWith(said.replace(/(…|\.\.\.)$/, '')))) return { title: run || said || 'Ran a command', code: !!(run || said) }
    return { title: upper(said), detail: run }
  }
  if (said && !/\s/.test(said) && (what === 'read' || what === 'edit')) {
    return { title: `${what === 'read' ? 'Read' : 'Wrote'} ${base(said)}`, detail: folder(said) }
  }
  const { server, name } = tool(item.name)
  if (server) return { title: said ? upper(said) : upper(name), detail: said ? `${server}: ${name}` : server }
  return said ? { title: upper(said), detail: name } : { title: name }
}

const some = (n: number, one: string, many: string) => (n === 1 ? one : many.replace('#', String(n)))

function phrase(what: Sort, items: ToolItem[]): string {
  const n = items.length
  const files = new Set(items.map((i) => (i.kind === 'diff' ? i.path : i.kind === 'tool_call' ? brief(i.name, i.summary) : i.id))).size
  switch (what) {
    case 'command': return some(n, 'ran a command', 'ran # commands')
    case 'edit': return some(files, 'edited a file', 'edited # files')
    case 'read': return some(files, 'read a file', 'read # files')
    case 'search': return some(n, 'searched once', 'searched # times')
    case 'web': return 'looked on the web'
    case 'agent': return some(n, 'started an agent', 'started # agents')
    case 'yours': return some(n, 'you ran a command', 'you ran # commands')
    case 'thinking': return 'thought'
    case 'other': {
      const names = [...new Set(items.map((i) => (i.kind === 'tool_call' ? (tool(i.name).server ?? i.name) : '')))]
      return names.length > 2 ? `used ${n} tools` : `used ${names.join(' and ')}`
    }
  }
}

export interface Summary {
  text: string
  /** The sort most of the steps are of. */
  sort: Sort
  failed: number
  added: number
  removed: number
}

export const wrong = (item: ToolItem) => item.kind !== 'thinking' && item.status === 'error'

/** "Ran 5 commands, edited 2 files": what the agent did between two messages. */
export function summary(items: ToolItem[]): Summary {
  const steps = items.filter((i) => i.kind !== 'thinking')
  const groups = new Map<Sort, ToolItem[]>()
  for (const item of steps.length ? steps : items) {
    const what = sort(item)
    groups.set(what, [...(groups.get(what) ?? []), item])
  }
  const most = [...groups].reduce((a, b) => (b[1].length > a[1].length ? b : a))
  // A single step is told as what it was for
  const only = steps.length === 1 && steps[0]!.kind === 'tool_call' ? label(steps[0]!) : undefined
  const text = only && !only.code ? only.title : [...groups].map(([what, of]) => phrase(what, of)).join(', ')
  const lines = (key: 'added' | 'removed') => items.reduce((n, i) => n + (i.kind === 'diff' && !wrong(i) ? (i[key] ?? 0) : 0), 0)
  return { text: upper(text), sort: most[0], failed: items.filter(wrong).length, added: lines('added'), removed: lines('removed') }
}
