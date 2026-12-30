// A finger that pulls something up from below, or back down again.

import { scroller, verdict } from './swipe'

/** Undecided near its start, then up or down only when that is clearly meant: a swipe to the side goes first. */
export function upright(dx: number, dy: number, way: 'up' | 'down'): boolean | undefined {
  if (Math.hypot(dx, dy) < 12) return
  return Math.abs(dy) > 1.5 * Math.abs(dx) && (way === 'up' ? dy < 0 : dy > 0)
}

export interface Lift {
  way: 'up' | 'down'
  /** How far the finger is from where it came down, that way, in px. */
  move: (far: number) => void
  /** It is off the screen: far or quick enough, or not. */
  end: (done: boolean) => void
  /** Whether a finger that comes down there is meant at all. */
  on?: (target: Element) => boolean
}

export const lift = ({ way, move, end, on }: Lift) => (node: HTMLElement) => {
  let from: { x: number; y: number; at: number } | undefined
  let held = false
  const sign = way === 'up' ? -1 : 1
  const off = (done: boolean) => {
    if (held) end(done)
    from = undefined
    held = false
  }
  const start = (event: TouchEvent) => {
    off(false)
    const [touch] = event.touches
    const target = event.target as Element
    if (!touch || event.touches.length > 1 || on?.(target) === false || getSelection()?.isCollapsed === false) return
    // What scrolls there goes first; pulled down from its top it has nowhere to go
    const under = scroller(target)
    if (under && node.contains(under) && (way === 'up' || under.scrollTop > 0)) return
    from = { x: touch.clientX, y: touch.clientY, at: event.timeStamp }
  }
  const moved = (event: TouchEvent) => {
    const [touch] = event.touches
    if (!from || !touch) return
    if (event.touches.length > 1) return off(false)
    const dy = touch.clientY - from.y
    if (!held) {
      const meant = upright(touch.clientX - from.x, dy, way)
      if (meant === false) from = undefined
      if (!meant) return
      held = true
    }
    if (event.cancelable) event.preventDefault()
    move(Math.max(0, dy * sign))
  }
  const up = (event: TouchEvent) => {
    const [touch] = event.changedTouches
    // `verdict` says 1 for a way that goes below zero, as a swipe to the left does
    off(!!from && !!touch && verdict((touch.clientY - from.y) * -sign, event.timeStamp - from.at) === 1)
  }
  const cancel = () => off(false)
  node.addEventListener('touchstart', start, { passive: true })
  node.addEventListener('touchmove', moved, { passive: false })
  node.addEventListener('touchend', up)
  node.addEventListener('touchcancel', cancel)
  return () => {
    off(false)
    node.removeEventListener('touchstart', start)
    node.removeEventListener('touchmove', moved)
    node.removeEventListener('touchend', up)
    node.removeEventListener('touchcancel', cancel)
  }
}
