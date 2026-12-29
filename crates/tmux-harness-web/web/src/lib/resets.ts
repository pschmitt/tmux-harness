import type { AgentUsage, SavedReset, SavedResets } from './types'
import { meters } from './usage'

const day = (iso: string) => new Date(iso).toLocaleDateString([], { day: 'numeric', month: 'short' })

/** How many there are, and until when the first of them. */
export function savedText(r: SavedResets): string {
  const count = r.available === 1 ? '1 saved reset' : `${r.available} saved resets`
  const first = r.list?.find((k) => k.expiresAt)?.expiresAt
  return first ? `${count}, ${r.available === 1 ? 'until' : 'the first until'} ${day(first)}` : count
}

export const canUse = (kind: SavedReset) => kind.usable !== false

/** Alike but for their end: they are one choice, and the one that ends first goes first. */
export function kinds(r: SavedResets): SavedReset[] {
  const found: SavedReset[] = []
  for (const kind of r.list ?? []) {
    const what = (k: SavedReset) => JSON.stringify([k.title, k.description, k.refills, k.usable])
    const same = found.find((f) => what(f) === what(kind))
    if (same) same.left += kind.left
    else found.push({ ...kind })
  }
  return found
}

/** The lines the question has: what it does, what it leaves alone, and what is left afterwards. */
export function facts(r: SavedResets, kind: SavedReset | undefined): { what: string; value: string }[] {
  const left = r.available - 1
  const list: { what: string; value: string }[] = [
    { what: 'Refills', value: kind?.refills?.join(', ') || kind?.description || kind?.title || 'The usage limits it applies to; the agent does not say which' },
  ]
  if (kind?.keeps?.length) list.push({ what: 'Stays as it is', value: kind.keeps.join(', ') })
  if (kind?.expiresAt) list.push({ what: 'Usable until', value: day(kind.expiresAt) })
  list.push({ what: 'Left after it', value: left ? String(left) : 'None' })
  return list
}

/** While there is room, using one would waste most of it. */
export function room(u: AgentUsage): string | undefined {
  const all = meters(u)
  if (!all.length || all.some((m) => m.percent >= 90)) return
  const most = all.reduce((a, b) => (b.percent > a.percent ? b : a))
  return `No limit is reached yet: at most ${most.percent}% is used (${most.label.toLowerCase()}).`
}

/** The count is another than the one agreed to. `lost`: a try before got no answer. */
export const changedText = (lost: boolean) =>
  lost ? 'The number of saved resets has changed, so the first try may have used one. Look at the limits before you use another.' : 'The saved resets have changed since. None was used; look at them again.'

/** Says what became of it. */
export function outcomeText(outcome: string, label: string, left?: number): string {
  if (outcome === 'nothingToReset') return `${label} has no limit to reset now. No reset was used`
  if (outcome === 'noneLeft') return `${label} has no saved reset left`
  return `${label}’s limits were reset${left === undefined ? '' : left ? `, ${left} saved ${left === 1 ? 'reset' : 'resets'} left` : '. That was the last saved reset'}`
}
