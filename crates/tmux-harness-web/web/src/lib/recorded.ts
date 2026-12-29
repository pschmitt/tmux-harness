import type { Recorded } from './types'

export const keyOf = (item: Recorded) => `${item.host ?? ''} ${item.agent} ${item.id}`

/** Both lists as one, the latest first. What was found in a message replaces the same one without it. */
export function merge(have: Recorded[], more: Recorded[]): Recorded[] {
  const all = new Map(have.map((item) => [keyOf(item), item]))
  for (const item of more) all.set(keyOf(item), { ...all.get(keyOf(item)), ...item })
  return [...all.values()].sort((a, b) => b.updatedAt - a.updatedAt)
}

/**
 * What of a list a new search can find: by the words of title and folder, as the daemon looks, or by the message
 * that was found before.
 */
export function narrowed(items: Recorded[], query: string, agent = '', folder = ''): Recorded[] {
  const phrase = query.trim().toLowerCase().split(/\s+/).join(' ')
  const words = phrase.split(' ')
  return items.flatMap((item) => {
    if ((agent && item.agent !== agent) || (folder && item.cwd !== folder)) return []
    const { match, ...rest } = item
    if (phrase && match?.text.toLowerCase().includes(phrase)) return [item]
    const text = `${item.title ?? ''} ${item.cwd ?? ''}`.toLowerCase()
    return words.every((word) => text.includes(word)) ? [rest] : []
  })
}

/**
 * How far down a list of several hosts is complete. Each has told of its own down to its `next`; below the latest of
 * these something may be missing.
 */
export const complete = (items: Recorded[], next: Map<string, number>) => {
  const edge = Math.max(...next.values())
  return next.size ? items.filter((item) => item.updatedAt >= edge) : items
}

/** Each once: not the copy that stayed where one was moved away from, nor what a host knows of another's, when the thing itself is there. */
export function distinct(items: Recorded[]): Recorded[] {
  const one = (item: Recorded) => `${item.kind ?? item.agent} ${item.id}`
  const second = (item: Recorded) => !item.session && (item.remote || !!item.movedTo)
  const there = new Set(items.filter((item) => !second(item)).map(one))
  const seen = new Set<string>()
  return items.filter((item) => {
    if (!second(item)) return true
    const key = one(item)
    if (there.has(key) || seen.has(key)) return false
    seen.add(key)
    return true
  })
}

/** The text in pieces, every second one being what was searched for. */
export function pieces(text: string, query: string): string[] {
  const words = query.trim().split(/\s+/).filter(Boolean).map((w) => w.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'))
  if (!words.length) return [text]
  // The whole text first: with a phrase, its single words are noise
  const whole = new RegExp(`(${words.join('\\s+')})`, 'gi')
  return text.split(whole.test(text) ? new RegExp(whole.source, 'gi') : new RegExp(`(${words.join('|')})`, 'gi'))
}

/** What to call the days of a list, by the calendar and not by hours. */
export function day(seconds: number, now = new Date()): string {
  const midnight = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime()
  // Rounded, as a day may have 23 or 25 hours
  const days = Math.round((midnight(now) - midnight(new Date(seconds * 1000))) / 86_400_000)
  if (days <= 0) return 'Today'
  if (days === 1) return 'Yesterday'
  if (days < 7) return 'The last seven days'
  return days < 31 ? 'The last month' : 'Older'
}
