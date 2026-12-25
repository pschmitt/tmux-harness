import type { Session } from './types'

const STORE = 'seen'
const KEEP = 300

interface Kept { from: number; at: Record<string, number> }

function read(): Kept {
  try {
    const kept = JSON.parse(localStorage.getItem(STORE) ?? '') as Kept
    if (typeof kept.from === 'number' && kept.at) return kept
  } catch {
    // Nothing kept yet
  }
  // What was there before this browser first looked is not news
  const kept = { from: Date.now() / 1000, at: {} }
  localStorage.setItem(STORE, JSON.stringify(kept))
  return kept
}

/** Which conversations came to an end that this browser has not shown yet. */
class Seen {
  #kept = $state.raw(read())

  /** By the host's own time of the last change, so that its clock need not agree with this one. */
  isNew(s: Session): boolean {
    return (s.state === 'done' || s.state === 'error') && (s.since ?? 0) > (this.#kept.at[s.id] ?? this.#kept.from)
  }

  look(s: Session) {
    const since = s.since ?? 0
    if (this.#kept.at[s.id] === since) return
    const rest = Object.entries(this.#kept.at).filter(([id]) => id !== s.id).slice(1 - KEEP)
    this.#kept = { ...this.#kept, at: { ...Object.fromEntries(rest), [s.id]: since } }
    localStorage.setItem(STORE, JSON.stringify(this.#kept))
  }
}
export const seen = new Seen()
