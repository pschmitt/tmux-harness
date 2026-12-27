// The user's own order of the conversations: a number for each, kept by its daemon, so that all browsers have it.

import type { Session } from './types'

const STEP = 1024
type Ranked = Pick<Session, 'id' | 'rank'>

/** By the user's order. One that has no place in it comes after the others when the newest is at the end anyway, else before them. */
export function byRank(a: Pick<Session, 'rank'>, b: Pick<Session, 'rank'>, newestLast: boolean): number {
  if (a.rank !== undefined && b.rank !== undefined) return a.rank - b.rank
  if (a.rank === b.rank) return 0
  return (a.rank === undefined) === newestLast ? 1 : -1
}

/** The new ranks that make them stand in this order; `moved` alone gets one when that is enough. */
export function ranks(order: Ranked[], moved: string): Map<string, number> {
  const at = order.findIndex((s) => s.id === moved)
  const others = order.filter((s) => s.id !== moved)
  if (others.length && others.every((s, n) => s.rank !== undefined && (!n || s.rank > others[n - 1]!.rank!))) {
    const [low, high] = [order[at - 1]?.rank, order[at + 1]?.rank]
    let rank = low === undefined ? high! - STEP : high === undefined ? low + STEP : Math.floor((low + high) / 2)
    // To the daemon 0 is none
    if (rank === 0) rank = low === undefined ? -1 : 1
    if ((low === undefined || rank > low) && (high === undefined || rank < high)) return new Map([[moved, rank]])
  }
  return new Map(order.map((s, n) => [s.id, (n + 1) * STEP]))
}

export function moved<T>(list: T[], from: number, to: number): T[] {
  const left = list.filter((_, n) => n !== from)
  left.splice(to, 0, list[from]!)
  return left
}

export interface Row { top: number; height: number }
/** Where the row `from` lands when it is `by` px from its place: past the middle of another one it takes that one's. */
export function landing(rows: Row[], from: number, by: number): number {
  const { top, height } = rows[from]!
  let to = from
  rows.forEach((r, n) => {
    const middle = r.top + r.height / 2
    if (n > from && top + height + by > middle) to = Math.max(to, n)
    if (n < from && top + by < middle) to = Math.min(to, n)
  })
  return to
}
