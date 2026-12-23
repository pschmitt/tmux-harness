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

export const level = (percent: number) => (percent >= 90 ? 'error' : percent >= 70 ? 'waiting' : 'done')

export function paceText(pace: number | null | undefined): string | undefined {
  if (pace == null) return
  const points = Math.round(Math.abs(pace))
  if (!points) return 'On pace for the week'
  return pace > 0 ? `${points} points ahead of an even week` : `${points} points to spare this week`
}
