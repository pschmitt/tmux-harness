import type { AgentUsage } from './types'

export interface Meter {
  label: string
  short: string
  percent: number
  /** Where an even burn over the week would be. */
  expected?: number
  reset?: string
}

/** The daemon's reset is an ISO time or what the agent's tool printed. */
export function resetText(value: string | undefined, now = Date.now()): string | undefined {
  if (!value) return
  if (!/^\d{4}-\d\d-\d\dT/.test(value)) return value
  const at = new Date(value)
  if (Number.isNaN(at.getTime())) return value
  const day = at.getTime() - now > 20 * 3600_000 ? { weekday: 'short' as const } : {}
  return at.toLocaleString([], { ...day, hour: '2-digit', minute: '2-digit' })
}

export function meters(u: AgentUsage, now = Date.now()): Meter[] {
  const all: Meter[] = []
  if (u.primaryPercent !== undefined)
    all.push({ label: '5 hours', short: '5h', percent: u.primaryPercent, reset: resetText(u.reset, now) })
  if (u.weeklyPercent !== undefined) {
    const percent = Math.round(u.weeklyPercent)
    const expected = u.pace == null ? undefined : Math.min(100, Math.max(0, u.weeklyPercent - u.pace))
    all.push({ label: 'Week', short: 'wk', percent, expected, reset: resetText(u.weeklyResetAt, now) })
  }
  // The second window is often the week again
  if (u.secondaryPercent !== undefined && (u.weeklyPercent === undefined || Math.abs(u.secondaryPercent - u.weeklyPercent) > 1))
    all.push({ label: 'Second window', short: '2nd', percent: u.secondaryPercent })
  return all
}

const HOUR = 3600_000
const WEEK = 168 * HOUR

/** The same account on two computers: its week ends at the same time. Where one does not tell that, by how much is used. */
function sameAccount(a: AgentUsage, b: AgentUsage) {
  if (a.agentId !== b.agentId) return false
  const apart = Math.abs(Date.parse(a.weeklyResetAt ?? '') - Date.parse(b.weeklyResetAt ?? '')) % WEEK
  // One may have been read before the week began anew
  if (!Number.isNaN(apart)) return Math.min(apart, WEEK - apart) < HOUR
  return Math.abs((a.weeklyPercent ?? a.primaryPercent ?? 0) - (b.weeklyPercent ?? b.primaryPercent ?? 0)) < 10
}
/** Told more, or later: within a week the use only grows. */
function newer(a: AgentUsage, b: AgentUsage) {
  const more = meters(a).length - meters(b).length
  if (more) return more > 0
  const later = Date.parse(a.weeklyResetAt ?? '') - Date.parse(b.weeklyResetAt ?? '')
  if (Math.abs(later) > HOUR) return later > 0
  return (a.weeklyPercent ?? 0) > (b.weeklyPercent ?? 0)
}

/** Each account once, with all computers that use it. */
export function accounts<T extends { usage: AgentUsage }>(all: T[]): { best: T; all: T[] }[] {
  const found: { best: T; all: T[] }[] = []
  for (const one of all) {
    const same = found.find((f) => sameAccount(f.best.usage, one.usage))
    if (!same) found.push({ best: one, all: [one] })
    else {
      same.all.push(one)
      if (newer(one.usage, same.best.usage)) same.best = one
    }
  }
  return found
}

export const level = (percent: number) => (percent >= 90 ? 'error' : percent >= 70 ? 'working' : 'done')

export function paceText(pace: number | null | undefined): string | undefined {
  if (pace == null) return
  const points = Math.round(Math.abs(pace))
  if (!points) return 'On pace for the week'
  return pace > 0 ? `${points} points ahead of an even week` : `${points} points to spare this week`
}

/** How an account's line shows its limits. */
export const usageStyles = ['text', 'session', 'week', 'both', 'pace'] as const
export type UsageStyle = (typeof usageStyles)[number]
export const usageNames: Record<UsageStyle, string> = { text: 'Text', session: '5 hours', week: 'Week', both: 'Both', pace: 'Pace' }

export interface Bar {
  label: string
  percent: number
  expected?: number
  state: string
  /** Beside the bar, and in words. */
  text: string
  says: string
}

/** The bars of a style. A window that the account does not have gives way to one it has. */
export function bars(u: AgentUsage, style: UsageStyle): Bar[] {
  const all = meters(u)
  const session = all.find((m) => m.short === '5h')
  const week = all.find((m) => m.short !== '5h')
  const plain = (m: Meter): Bar => ({ label: `${m.label} used`, percent: m.percent, state: level(m.percent), text: `${m.percent}%`, says: `${m.percent}%` })
  const some = (...ms: (Meter | undefined)[]) => ms.filter((m) => m !== undefined)
  if (style === 'both') return some(session, week).map(plain)
  if (style === 'session') return some(session ?? week).map(plain)
  if (style !== 'pace' || !week || week.expected === undefined || u.pace == null) return some(week ?? session).map(plain)
  const ahead = Math.round(u.pace)
  // By the pace, not by the level: a full bar at the end of the week is as it should be
  const state = ahead > 10 ? 'error' : ahead > 0 ? 'working' : 'done'
  return [{ label: 'Week used', percent: week.percent, expected: week.expected, state, text: ahead > 0 ? `+${ahead}` : ahead < 0 ? `−${-ahead}` : '±0', says: `${week.percent}%, ${paceText(u.pace)}` }]
}
