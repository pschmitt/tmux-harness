// A swipe to the side: to the conversation before or after.

/** How far a finger goes for it, in px, unless it is quick. */
const FAR = 90
const QUICK = 0.45

/** What a finger that went `dx` to the side in `ms` asks for: 1 for the next, -1 for the one before. */
export function verdict(dx: number, ms: number): -1 | 0 | 1 {
  const far = Math.abs(dx) >= FAR || (Math.abs(dx) >= 35 && Math.abs(dx) / Math.max(1, ms) >= QUICK)
  return far ? (dx < 0 ? 1 : -1) : 0
}

/** Further than a swipe between conversations, as this one ends something: a good third of the row, or a real flick. */
export function away(dx: number, ms: number, width: number): -1 | 0 | 1 {
  const far = Math.abs(dx) >= Math.max(110, width * 0.36) || (Math.abs(dx) >= 80 && Math.abs(dx) / Math.max(1, ms) >= 0.7)
  return far ? (dx < 0 ? 1 : -1) : 0
}

/** Undecided near its start, then sideways only when that is clearly meant: scrolling goes first. */
export function direction(dx: number, dy: number): 'side' | 'other' | undefined {
  if (Math.hypot(dx, dy) < 12) return
  return Math.abs(dx) > 1.7 * Math.abs(dy) ? 'side' : 'other'
}

/** The system's own back gesture begins at the edges. */
const EDGE = 24

/** Something under the finger that scrolls to the side itself. */
function scrolls(from: Element | null, end: Element): boolean {
  for (let node = from; node && node !== end; node = node.parentElement) {
    if (node.scrollWidth > node.clientWidth + 1 && /auto|scroll/.test(getComputedStyle(node).overflowX)) return true
  }
  return false
}

export interface Swipe {
  /** The finger is this far, and would go there (0: nowhere yet). */
  move: (dx: number, by: -1 | 0 | 1) => void
  /** It is off the screen. */
  end: (by: -1 | 0 | 1) => void
  /** How far is far enough. */
  far?: typeof verdict
  /** It has to set off within this many ms: held longer, a finger means something else. */
  within?: number
}

export const swipe = ({ move, end, far = verdict, within = Infinity }: Swipe) => (node: HTMLElement) => {
  let from: { x: number; y: number; at: number } | undefined
  let side = false
  const off = (by: -1 | 0 | 1) => {
    if (side) end(by)
    from = undefined
    side = false
  }
  const start = (event: TouchEvent) => {
    off(0)
    const [touch] = event.touches
    if (!touch || event.touches.length > 1) return
    if (touch.clientX < EDGE || touch.clientX > innerWidth - EDGE) return
    if (scrolls(event.target as Element, node) || getSelection()?.isCollapsed === false) return
    from = { x: touch.clientX, y: touch.clientY, at: event.timeStamp }
  }
  const moved = (event: TouchEvent) => {
    const [touch] = event.touches
    if (!from || !touch) return
    if (event.touches.length > 1) return off(0)
    const dx = touch.clientX - from.x
    if (!side) {
      const where = direction(dx, touch.clientY - from.y)
      if (where === 'other' || event.timeStamp - from.at > within) return void (from = undefined)
      side = where === 'side'
      if (!side) return
    }
    if (event.cancelable) event.preventDefault()
    move(dx, far(dx, Infinity))
  }
  const up = (event: TouchEvent) => {
    const [touch] = event.changedTouches
    off(from && touch ? far(touch.clientX - from.x, event.timeStamp - from.at) : 0)
  }
  const cancel = () => off(0)
  node.addEventListener('touchstart', start, { passive: true })
  node.addEventListener('touchmove', moved, { passive: false })
  node.addEventListener('touchend', up)
  node.addEventListener('touchcancel', cancel)
  return () => {
    node.removeEventListener('touchstart', start)
    node.removeEventListener('touchmove', moved)
    node.removeEventListener('touchend', up)
    node.removeEventListener('touchcancel', cancel)
  }
}
