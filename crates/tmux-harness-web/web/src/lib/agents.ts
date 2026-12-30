// Which agents a new conversation can have: those of its host, and what this browser, or the app around the page, makes
// of them. The host's list is what is installed there; the list here has the last word.

import type { Agent } from './types'

/** Changes the fields it has of an agent with that id, takes it out (`enabled: false`), or is one more. */
export interface OwnAgent {
  id: string
  label?: string
  kind?: string
  /** A program icon, by the name of its kind of agent. */
  icon?: string
  /** What its host runs for it. */
  command?: string
  /** `#rrggbb` */
  color?: string
  enabled?: boolean
}

const kinds = ['opencode', 'codex', 'agy', 'claude'] as const
const known = (kind?: string) => kinds.find((k) => k === kind?.trim().toLowerCase())

/** Of an agent that only says what it is called and runs. */
function kindOf(id: string, command = '') {
  const words = `${id} ${command}`.toLowerCase()
  return kinds.find((k) => words.includes(k)) ?? (words.includes('antigravity') ? 'agy' : 'claude')
}

/** Only what makes sense of a list that somebody wrote. */
export function ownAgents(given: unknown): OwnAgent[] {
  if (!Array.isArray(given)) return []
  const seen = new Set<string>()
  return given.flatMap((one): OwnAgent[] => {
    const text = (key: string) => (typeof one?.[key] === 'string' && one[key].trim() ? { [key]: one[key].trim() } : {})
    const { id } = text('id') as { id?: string }
    if (!id || seen.has(id)) return []
    seen.add(id)
    const { color } = text('color') as { color?: string }
    const hex = color && /^#?([0-9a-f]{6})$/i.exec(color)
    return [{ ...text('label'), ...text('kind'), ...text('icon'), ...text('command'), id, ...(hex && { color: `#${hex[1]!.toLowerCase()}` }), ...(one.enabled === false && { enabled: false }) }]
  })
}

/** `all`: also those that were taken out, for the settings. */
export function offered(host: Agent[], own: OwnAgent[], all = false): Agent[] {
  // A host may name a character of an icon font there, for its own menus; here it is the name of a logo or nothing
  const list = new Map(host.map((a) => [a.id, { ...a, icon: known(a.icon) }]))
  for (const { id, enabled, label, kind, icon, command, color } of own) {
    const there = list.get(id)
    if (enabled === false && !(all && there)) {
      list.delete(id)
      continue
    }
    const is = known(kind) ?? there?.kind ?? kindOf(id, command)
    const same = there?.kind === is
    const runs = command ?? (there ? undefined : id)
    const other = !!runs && runs !== there?.command
    list.set(id, {
      id, kind: is, label: label ?? there?.label ?? id, color: color ?? there?.color, command: runs ?? there?.command,
      icon: known(icon) ?? (same ? there.icon : undefined),
      models: same ? there.models : undefined,
      // Another command may name a model itself
      defaultModel: same && !other ? there.defaultModel : undefined,
      own: other || undefined,
    })
  }
  return [...list.values()]
}

/** The list once that agent is offered, or not any more. */
export function withAgent(own: OwnAgent[], id: string, on: boolean): OwnAgent[] {
  const { enabled: _, ...rest } = own.find((a) => a.id === id) ?? { id }
  const now = on ? rest : { ...rest, enabled: false }
  const others = own.filter((a) => a.id !== id)
  // One that says nothing is none
  if (Object.keys(now).length === 1) return others
  return own.length === others.length ? [...own, now] : own.map((a) => (a.id === id ? now : a))
}
