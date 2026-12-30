// A swipe to the side: to the conversation before or after, on a phone to the sidebar and back.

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
const EDGE = 32

export interface Point { x: number; y: number }

/**
 * From the left edge Android takes a swipe to the side as Back, but not one that goes up or down
 * first: an L. The corner is where the finger turned, and moves along until it has. `side` once
 * it goes to the right from there.
 */
export function cornered(corner: Point, now: Point): { corner: Point; side: boolean } {
  const dx = now.x - corner.x
  const dy = Math.abs(now.y - corner.y)
  if (dx >= 12 && dx > 1.2 * dy) return { corner, side: true }
  return { corner: dy >= 12 || dx < 0 ? now : corner, side: false }
}

/** What scrolls up and down under the finger. */
export function scroller(from: Element | null): Element | undefined {
  for (let node = from; node; node = node.parentElement) {
    if (node.scrollHeight > node.clientHeight + 1 && /auto|scroll/.test(getComputedStyle(node).overflowY)) return node
  }
}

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
  /** Whether a finger that comes down there is meant at all. */
  on?: (target: Element) => boolean
  /** Only from the left edge, and also as an L; see `cornered`. All others leave the edges alone. */
  corner?: boolean
}

export const swipe = ({ move, end, far = verdict, within = Infinity, on, corner = false }: Swipe) => (node: HTMLElement) => {
  let from: { x: number; y: number; at: number } | undefined
  let side = false
  let target: EventTarget | null = null
  /** What the way down of an L scrolled, and where it was. */
  let scrolled: { node: Element; top: number } | undefined
  const off = (by: -1 | 0 | 1) => {
    target?.removeEventListener('touchmove', orphan)
    target?.removeEventListener('touchend', orphan)
    target?.removeEventListener('touchcancel', orphan)
    target = null
    if (side) {
      end(by)
      if (scrolled) scrolled.node.scrollTop = scrolled.top
    }
    from = scrolled = undefined
    side = false
  }
  const start = (event: TouchEvent) => {
    off(0)
    const [touch] = event.touches
    if (!touch || event.touches.length > 1) return
    const inside = touch.clientX >= EDGE && touch.clientX <= innerWidth - EDGE
    if (corner ? touch.clientX >= EDGE : !inside) return
    if (on?.(event.target as Element) === false) return
    if ((!corner && scrolls(event.target as Element, node)) || getSelection()?.isCollapsed === false) return
    from = { x: touch.clientX, y: touch.clientY, at: event.timeStamp }
    const under = corner ? scroller(event.target as Element) : undefined
    if (under) scrolled = { node: under, top: under.scrollTop }
    target = event.target
    target?.addEventListener('touchmove', orphan)
    target?.addEventListener('touchend', orphan)
    target?.addEventListener('touchcancel', orphan)
  }
  const moved = (event: TouchEvent) => {
    const [touch] = event.touches
    if (!from || !touch) return
    if (event.touches.length > 1) return off(0)
    if (corner && !side) {
      const turn = cornered(from, { x: touch.clientX, y: touch.clientY })
      if (turn.corner !== from) from = { ...turn.corner, at: event.timeStamp }
      if (!turn.side) return
      side = true
    }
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
  // What the finger came down on may go while it moves, as when a conversation has loaded.
  // Its events then still go there, but no longer come up to `node`
  const orphan = (event: Event) => {
    if (node.contains(event.target as Node)) return
    if (event.type === 'touchmove') moved(event as TouchEvent)
    else if (event.type === 'touchend') up(event as TouchEvent)
    else cancel()
  }
  node.addEventListener('touchstart', start, { passive: true })
  node.addEventListener('touchmove', moved, { passive: false })
  node.addEventListener('touchend', up)
  node.addEventListener('touchcancel', cancel)
  return () => {
    off(0)
    node.removeEventListener('touchstart', start)
    node.removeEventListener('touchmove', moved)
    node.removeEventListener('touchend', up)
    node.removeEventListener('touchcancel', cancel)
  }
}
