import type { AgentUsage, SavedReset, SavedResets } from './types'
import { meters } from './usage'

const day = (iso: string) => new Date(iso).toLocaleDateString([], { day: 'numeric', month: 'short' })

/** How many there are, and until when the first of them. */
export function savedText(r: SavedResets): string {
  const count = r.available === 1 ? '1 saved reset' : `${r.available} saved resets`
  const first = r.list?.find((k) => k.expiresAt)?.expiresAt
  return first ? `${count}, ${r.available === 1 ? 'expires' : 'first expires'} ${day(first)}` : count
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
    { what: 'Resets', value: kind?.refills?.join(', ') || kind?.description || kind?.title || 'Not specified by the agent' },
  ]
  if (kind?.keeps?.length) list.push({ what: 'Not affected', value: kind.keeps.join(', ') })
  if (kind?.expiresAt) list.push({ what: 'Expires', value: day(kind.expiresAt) })
  list.push({ what: 'Remaining', value: left ? String(left) : 'None' })
  return list
}

/** While there is room, using one would waste most of it. */
export function room(u: AgentUsage): string | undefined {
  const all = meters(u)
  if (!all.length || all.some((m) => m.percent >= 90)) return
  const most = all.reduce((a, b) => (b.percent > a.percent ? b : a))
  return `No limit reached yet. Highest: ${most.percent}% (${most.label.toLowerCase()}).`
}

/** The count is another than the one agreed to. `lost`: a try before got no answer. */
export const changedText = (lost: boolean) =>
  lost ? 'The number of saved resets has changed: one may already have been used. Check your limits first.' : 'Your saved resets have changed. None was used. Check them again.'

/** Says what became of it. */
export function outcomeText(outcome: string, label: string, left?: number): string {
  if (outcome === 'nothingToReset') return `${label}: nothing to reset. No reset was used`
  if (outcome === 'noneLeft') return `${label}: no saved resets left`
  return `${label}: limits reset${left === undefined ? '' : left ? `, ${left} saved ${left === 1 ? 'reset' : 'resets'} left` : ', no saved resets left'}`
}
