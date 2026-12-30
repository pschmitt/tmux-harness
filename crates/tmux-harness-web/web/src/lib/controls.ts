// What the daemon can switch per agent (docs/design.md) and how to say it.
import type { Model, Session, Tokens } from './types'

export const modes = [
  { id: 'default', label: 'Default', hint: 'Asks before edits and commands' },
  { id: 'acceptEdits', label: 'Accept edits', hint: 'Edits files without asking' },
  { id: 'plan', label: 'Plan', hint: 'Reads and plans, changes nothing' },
  { id: 'auto', label: 'Auto', hint: 'Approves safe actions itself, asks for the rest' },
  { id: 'bypassPermissions', label: 'Bypass', hint: 'Skips every permission prompt', risky: true },
] as const

export const modeLabel = (id: string) => modes.find((m) => m.id === id)?.label ?? id

/** `model`, `effort`: whether they switch; `modes`: those it can be told to take. */
export function choices(agent: string): { model: boolean; effort: boolean; modes: (typeof modes)[number][] } {
  switch (agent) {
    case 'claude':
      return { model: true, effort: true, modes: [...modes] }
    case 'codex':
      return { model: true, effort: true, modes: modes.filter((m) => m.id !== 'auto') }
    case 'opencode':
    case 'agy':
      return { model: true, effort: true, modes: [] }
    default:
      return { model: false, effort: false, modes: [] }
  }
}

/**
 * Why the daemon would refuse to switch that now. Claude and agy are switched by keys. Both take a
 * model or effort while they work. Claude's mode is cycled, maybe through one that asks for
 * nothing, so that waits for the end of the turn.
 */
export function busy(agent: string, phase: string | undefined, what: string): string | undefined {
  if (agent === 'agy') return phase === 'waiting' ? 'Answer the agent first.' : undefined
  if (agent !== 'claude') return
  if (phase === 'working' && what === 'mode') return 'Claude is working. It switches once it is done.'
  if (phase === 'waiting' || phase === 'error') return 'Answer the agent first.'
}

const capital = (word: string) => word.charAt(0).toUpperCase() + word.slice(1)

export const effortName = (effort: string) => (effort === 'xhigh' ? 'Extra high' : capital(effort))

const unsized = (id: string) => id.split('#')[0]!.replace(/\[\w+\]$/, '')

/**
 * The one of the agent's list that is in use: by its id, the id an alias stands for, an alias that
 * does not tell, or (OpenCode, whose sessions may leave it out) without the provider.
 */
export function modelNow(list: Model[], current: string | undefined): Model | undefined {
  if (!current) return
  const now = unsized(current)
  return list.find((m) => m.id === current || m.resolved === current) ??
    list.find((m) => unsized(m.id) === now) ??
    list.find((m) => m.resolved && unsized(m.resolved) === now) ??
    list.find((m) => !m.resolved && isCurrent(now, unsized(m.id))) ??
    list.find((m) => m.id.slice(m.id.indexOf('/') + 1) === now)
}

/** The efforts the current model takes; for one that is not listed, those of its family. */
export const efforts = (list: Model[], current: string | undefined): string[] =>
  (modelNow(list, current) ?? list.find((m) => isCurrent(current && unsized(current), unsized(m.id))))?.efforts ?? []

/**
 * Where a switch that the agent took stands. In the turn it came in (`busy`) it may not count yet; once a turn that
 * began after it is `over`, the agent has reported what it runs with.
 */
export type Stage = 'busy' | 'rest' | 'turn' | 'over'
export function stageAfter(stage: Stage | undefined, state: string | undefined): Stage {
  const turn = state === 'working' || state === 'waiting'
  if (!stage || stage === 'busy') return turn ? 'busy' : 'rest'
  if (stage === 'rest') return state === 'working' ? 'turn' : 'rest'
  return turn && stage === 'turn' ? 'turn' : 'over'
}

/** The effort a session is at. OpenCode reports none for its `default` variant. */
export const effortNow = (s: Pick<Session, 'agent' | 'effort'>) => s.effort ?? (s.agent === 'opencode' ? 'default' : undefined)

/**
 * An id as people say it: `claude-opus-5-6` is Opus 5.6. Without the provider, the date and the
 * `effort`, which agy has in the id (`gemini-4-neon-high`) and which is shown on its own.
 */
export function modelName(model: string, effort?: string): string {
  let id = model.slice(model.lastIndexOf('/') + 1).split('#')[0]!.replace(/^claude-/, '').replace(/-\d{8}(?=$|\[)/, '')
  if (effort && id.endsWith(`-${effort}`)) id = id.slice(0, -effort.length - 1)
  return id
    .replace(/(?<=(?:^|-)\d{1,2})-(?=\d{1,2}(?:$|[-[]))/g, '.')
    .replace(/\[(\w+)\]$/, (_, size: string) => `-(${size.toUpperCase()})`)
    .split('-')
    .map((word) => (/^(gpt|glm)$/.test(word) || /^\d+[bm]$/.test(word) ? word.toUpperCase() : capital(word)))
    .join(' ')
    .replace(/^GPT (?=\d)/, 'GPT-')
}

/** A model in a list. agy lists each once per effort, and leaves the version out of some names. */
export function modelOption({ id, label }: { id: string; label: string }): string {
  const effort = /-(low|medium|high|xhigh)$/.exec(id)?.[1]
  return effort && /\(\w+\)$/.test(label) ? `${modelName(id, effort)} (${effortName(effort).toLowerCase()})` : label
}

/** The choice of no model, with what that comes to. */
export function defaultOption({ models = [], defaultModel }: { models?: { id: string; label: string; resolved?: string }[]; defaultModel?: string }): string {
  if (!defaultModel) return 'Default'
  const listed = models.find((m) => m.id === defaultModel) ?? models.find((m) => m.resolved === defaultModel)
  const name = listed && listed.label !== listed.id ? modelOption(listed) : modelName(defaultModel)
  return `Default (${name.replace(/ \(([^)]+)\)$/, ', $1')})`
}

/** Whether `option` may be the model in use; which one an alias such as `opus` stands for only the list tells (`modelNow`). */
export function isCurrent(current: string | undefined, option: string) {
  if (!current) return false
  if (current === option) return true
  return /^[a-z]+$/.test(option) && current.split(/[-[]/).includes(option)
}

export function contextPercent(tokens: Tokens | undefined): number | undefined {
  if (!tokens) return
  if (tokens.contextPercent !== undefined) return Math.min(100, tokens.contextPercent)
  if (tokens.context !== undefined && tokens.window) return Math.min(100, Math.round((tokens.context / tokens.window) * 100))
}

export const count = (n: number) => (n >= 1e6 ? `${+(n / 1e6).toFixed(1)}M` : n >= 1e3 ? `${Math.round(n / 1e3)}k` : `${n}`)

export function tokenLines(tokens: Tokens | undefined): [string, string][] {
  if (!tokens) return []
  const lines: [string, string][] = []
  if (tokens.context !== undefined) lines.push(['In context', `${count(tokens.context)} tokens`])
  if (tokens.window) lines.push(['Context window', `${count(tokens.window)} tokens`])
  if (tokens.total) lines.push(['Used by this conversation', `${count(tokens.total)} tokens`])
  if (tokens.cost !== undefined) lines.push(['Cost', `$${tokens.cost.toFixed(2)}`])
  return lines
}

/** The account a session's usage is counted to. */
export const account = (s: Pick<Session, 'agent' | 'agentId'>) => s.agentId ?? s.agent
