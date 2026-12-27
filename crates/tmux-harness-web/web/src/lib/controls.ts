// What the daemon can switch per agent (docs/design.md) and how to say it.
import type { Session, Tokens } from './types'

export const modes = [
  { id: 'default', label: 'Default', hint: 'Asks before edits and commands' },
  { id: 'acceptEdits', label: 'Accept edits', hint: 'Edits files without asking' },
  { id: 'plan', label: 'Plan', hint: 'Reads and plans, changes nothing' },
  { id: 'auto', label: 'Auto', hint: 'Approves safe actions itself, asks for the rest' },
  { id: 'bypassPermissions', label: 'Bypass', hint: 'Skips every permission prompt', risky: true },
] as const

export const modeLabel = (id: string) => modes.find((m) => m.id === id)?.label ?? id

/** `model`: whether it switches; `modes`: those it can be told to take. */
export function choices(agent: string): { model: boolean; modes: (typeof modes)[number][] } {
  switch (agent) {
    case 'claude':
      return { model: true, modes: [...modes] }
    case 'codex':
      return { model: true, modes: modes.filter((m) => m.id !== 'auto') }
    case 'opencode':
      return { model: true, modes: [] }
    default:
      return { model: false, modes: [] }
  }
}

/** Why the daemon would refuse now. Claude is switched by keys, which only an idle one takes. */
export function busy(agent: string, phase: string | undefined): string | undefined {
  if (agent !== 'claude') return
  if (phase === 'working') return 'Claude switches only while it is idle.'
  if (phase === 'waiting' || phase === 'error') return 'Answer the agent first.'
}

const capital = (word: string) => word.charAt(0).toUpperCase() + word.slice(1)

export const effortName = (effort: string) => (effort === 'xhigh' ? 'Extra high' : capital(effort))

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

/** Whether `option` is the model in use; aliases such as `opus` stand for a full id. */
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
