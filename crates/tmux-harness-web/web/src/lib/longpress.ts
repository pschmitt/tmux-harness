import type { Attachment } from 'svelte/attachments'

/** A little sooner than the system's own long press. */
const HOLD = 450
/** A finger is never quite still. */
const SLACK = 10

/** `{@attach longPress(run)}`: held instead of pressed, a button does something else. */
export const longPress = (run: () => void): Attachment<HTMLElement> => (node) => {
  let timer = 0
  let from = { x: 0, y: 0 }
  let held = false
  // So that the menu's own long press leaves it alone
  node.setAttribute('data-drags', '')
  const off = new AbortController()
  const { signal } = off
  const stop = () => clearTimeout(timer)
  node.addEventListener('pointerdown', (event) => {
    stop()
    held = false
    if (event.button || !event.isPrimary) return
    from = { x: event.clientX, y: event.clientY }
    timer = setTimeout(() => {
      held = true
      navigator.vibrate?.(15)
      run()
    }, HOLD) as unknown as number
  }, { signal })
  node.addEventListener('pointermove', (event) => {
    if (Math.hypot(event.clientX - from.x, event.clientY - from.y) > SLACK) stop()
  }, { signal })
  for (const type of ['pointerup', 'pointercancel', 'pointerleave'] as const) node.addEventListener(type, stop, { signal })
  // The release of a long press is no press
  node.addEventListener('click', (event) => {
    if (!held) return
    held = false
    event.preventDefault()
    event.stopImmediatePropagation()
  }, { capture: true, signal })
  // The system's long press asks for a menu; a mouse still gets one
  node.addEventListener('contextmenu', (event) => {
    if ((event as PointerEvent).pointerType === 'mouse') return
    event.preventDefault()
    event.stopPropagation()
  }, { signal })
  return () => {
    stop()
    off.abort()
    node.removeAttribute('data-drags')
  }
}
