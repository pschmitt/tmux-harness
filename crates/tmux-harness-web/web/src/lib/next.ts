import type { Session } from './types'

/** The other conversations that wait for an answer, the longest waiting first. */
export const othersAsking = (all: Session[], current: string) => asking(all).filter((s) => s.id !== current)

const asking = (all: Session[]) =>
  all.filter((s) => s.state === 'waiting').sort((a, b) => (a.since ?? 0) - (b.since ?? 0) || a.id.localeCompare(b.id))

/** The one after the open one if that waits as well, so that going on reaches each of them. */
export function nextAsking(all: Session[], current: string): Session | undefined {
  const waiting = asking(all)
  const next = waiting[(waiting.findIndex((s) => s.id === current) + 1) % waiting.length]
  return next?.id === current ? undefined : next
}
