// Which way the page goes when another conversation is opened: as the two stand in the list.

/** `in` from the start page and `out` back to it; `flip` between a conversation and its terminal. */
export type Passage = 'in' | 'out' | 'up' | 'down' | 'flip'

/** From one view to another, each by what it shows: a conversation, a terminal, or '' for the start page. */
export function passage(from: string, to: string, order: readonly string[]): Passage {
  if (!from) return 'in'
  if (!to) return 'out'
  if (from === to) return 'flip'
  const [a, b] = [order.indexOf(from), order.indexOf(to)]
  // One that the list does not have is new, or a terminal, and those stand below
  return (b < 0 ? Infinity : b) < (a < 0 ? Infinity : a) ? 'up' : 'down'
}
