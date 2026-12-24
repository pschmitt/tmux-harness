// A drawer at the bottom that a finger pulls down.

export interface Pull {
  /** How far down, in px. */
  dy: number
  /** When it was let go, in px per ms. */
  speed: number
  /** Of the drawer, and the least it may have. */
  height: number
  least: number
}

/** What letting go means. The bar sizes the drawer as well; the title only closes it. */
export function released({ dy, speed, height, least }: Pull, bar: boolean): 'close' | 'size' | 'back' {
  if (dy >= 40 && speed >= 0.4) return 'close'
  if (!bar) return dy >= Math.max(90, height * 0.33) ? 'close' : 'back'
  return height - dy < least - 60 ? 'close' : 'size'
}
