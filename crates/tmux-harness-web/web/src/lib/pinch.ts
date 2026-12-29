// Two fingers change the size of the text, not the page: that would only show a part of it.

/** In percent of the usual size. */
export const SMALLEST = 75
export const LARGEST = 150
export const STEP = 5

/** Whole steps: each one lays out the whole page again. */
export const textSizeOf = (percent: number) => Math.min(LARGEST, Math.max(SMALLEST, Math.round(percent / STEP) * STEP)) || 100

/** A scroller, something in it, and where of that the fingers are: from 0, its top, to 1. */
interface Anchor { scroller: Element; node: Element; part: number; y: number }

function anchorAt(x: number, y: number): Anchor | undefined {
  const node = document.elementFromPoint(x, y)
  for (let scroller = node; node && scroller; scroller = scroller.parentElement) {
    if (scroller === node || scroller.scrollHeight <= scroller.clientHeight + 1 || !/auto|scroll/.test(getComputedStyle(scroller).overflowY)) continue
    const { top, height } = node.getBoundingClientRect()
    return { scroller, node, part: (y - top) / Math.max(1, height), y }
  }
}

/** What was between the fingers goes back there. */
function hold({ scroller, node, part, y }: Anchor) {
  if (!node.isConnected) return
  const { top, height } = node.getBoundingClientRect()
  scroller.scrollTop += top + part * height - y
}

/** For a change that is not made by fingers: what is in the middle stays there. */
export function keeping(change: () => void) {
  const at = anchorAt(innerWidth / 2, innerHeight / 2)
  change()
  const settle = (frames: number) => {
    if (!at) return
    hold(at)
    if (frames) requestAnimationFrame(() => settle(frames - 1))
  }
  settle(3)
}

/** `size` is the one there is, `resize` sets another, `asked` is told of each try, also past the ends. What has `data-pinch` zooms by itself. */
export function pinching(size: () => number, resize: (percent: number) => void, asked = () => {}): () => void {
  const over = new AbortController()
  const { signal } = over
  let pinch: { apart: number; size: number; anchor: Anchor | undefined } | undefined
  /** The size a touchpad asks for, between the steps. */
  let wheel = { size: 0, at: -1e4 }
  let anchor: Anchor | undefined
  let wanted = 0
  let frame = 0
  let rest = 0
  const own = (target: EventTarget | null) => target instanceof Element && !!target.closest('[data-pinch]')
  const apart = ({ touches: [a, b] }: TouchEvent) => Math.max(1, Math.hypot(a!.clientX - b!.clientX, a!.clientY - b!.clientY))
  const ask = (percent: number, at: Anchor | undefined) => {
    wanted = textSizeOf(percent)
    anchor = at
    frame ||= requestAnimationFrame(() => {
      frame = 0
      if (wanted !== size()) {
        resize(wanted)
        settle(anchor, 3)
      }
      asked()
    })
  }
  /** At once, and in the next frames: fields and bars around it take their new height only then. */
  const settle = (at: Anchor | undefined, frames: number) => {
    cancelAnimationFrame(rest)
    if (!at) return
    hold(at)
    if (frames) rest = requestAnimationFrame(() => settle(at, frames - 1))
  }
  addEventListener('touchstart', (event) => {
    pinch = undefined
    if (event.touches.length !== 2 || [...event.touches].some((t) => own(t.target))) return
    const [a, b] = event.touches
    pinch = { apart: apart(event), size: size(), anchor: anchorAt((a!.clientX + b!.clientX) / 2, (a!.clientY + b!.clientY) / 2) }
  }, { signal, passive: true })
  addEventListener('touchmove', (event) => {
    if (!pinch || event.touches.length !== 2) return
    // Or the two fingers would scroll
    if (event.cancelable) event.preventDefault()
    ask((pinch.size * apart(event)) / pinch.apart, pinch.anchor)
  }, { signal, passive: false })
  for (const type of ['touchend', 'touchcancel'] as const) addEventListener(type, () => (pinch = undefined), { signal, passive: true })
  // A touchpad's pinch comes as a wheel with Ctrl, in small steps; one of a mouse is a big one
  addEventListener('wheel', (event) => {
    if (!event.ctrlKey || event.defaultPrevented || own(event.target)) return
    event.preventDefault()
    if (event.timeStamp - wheel.at > 400) {
      wheel.size = size()
      anchor = anchorAt(event.clientX, event.clientY)
    }
    wheel.at = event.timeStamp
    const step = event.deltaY * (event.deltaMode ? 16 : 1)
    wheel.size = Math.min(LARGEST, Math.max(SMALLEST, wheel.size * Math.exp(-Math.max(-8, Math.min(8, step)) * 0.01)))
    ask(wheel.size, anchor)
  }, { signal, passive: false })
  return () => {
    over.abort()
    cancelAnimationFrame(frame)
    cancelAnimationFrame(rest)
  }
}
