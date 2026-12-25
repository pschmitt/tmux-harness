// A sheet at the bottom that a finger moves: away, to its half height or to its full one.

export interface Pull {
  /** How far down from where it was, in px; negative: up. */
  dy: number
  /** Downwards when it was let go, in px per ms. */
  speed: number
  /** Of the sheet before the pull, and what it may have. */
  height: number
  half: number
  full: number
}

/** The swipe goes on for this long in thought, ms. As in TermuxPP. */
const COAST = 200

/** Where the sheet goes when it is let go: to what is nearest to where the swipe was heading. */
export function released({ dy, speed, height, half, full }: Pull): 'close' | 'half' | 'full' {
  const end = height - dy - speed * COAST
  if (end < half / 2) return 'close'
  return end < (half + full) / 2 ? 'half' : 'full'
}
