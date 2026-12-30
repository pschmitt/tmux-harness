import type { Attachment } from 'svelte/attachments'

/** Shorter is a tap, in ms. */
export const TAP = 350
/** So far up or to the left, in px, and what was begun is not wanted. */
const AWAY = 70

export interface Hold {
  /** At once, as who presses it speaks. */
  down: () => void
  /** Let go: after a tap, or held; `away`: only once the finger had left. */
  up: (tapped: boolean, away: boolean) => void
  move: (away: boolean) => void
}

/** After a tap comes a click, for whatever is under the finger by then. */
function noClick() {
  const eat = (event: Event) => { event.preventDefault(); event.stopPropagation() }
  addEventListener('click', eat, { capture: true, once: true })
  setTimeout(() => removeEventListener('click', eat, true), 400)
}

/** A button that works while it is held, and until it is pressed again after a tap or by the keyboard. */
export const hold = ({ down, up, move }: Hold): Attachment<HTMLElement> => (node) => {
  const off = new AbortController()
  const { signal } = off
  let from: { x: number; y: number; at: number; id: number } | undefined
  let away = false
  // Neither the menu nor the swipes over the prompt box are meant
  node.setAttribute('data-drags', '')
  node.style.touchAction = 'none'
  node.addEventListener('touchstart', (event) => event.stopPropagation(), { signal, passive: true })
  node.addEventListener('contextmenu', (event) => event.preventDefault(), { signal })
  node.addEventListener('pointerdown', (event) => {
    if (event.button || !event.isPrimary || (node as HTMLButtonElement).disabled) return
    from = { x: event.clientX, y: event.clientY, at: event.timeStamp, id: event.pointerId }
    away = false
    down()
  }, { signal })
  const end = (event: PointerEvent, tapped: boolean) => {
    if (event.pointerId !== from?.id) return
    from = undefined
    if (event.type === 'pointerup' && event.pointerType !== 'mouse') noClick()
    up(tapped, away)
  }
  // Of the window: the button may move or go meanwhile
  addEventListener('pointermove', (event) => {
    if (event.pointerId !== from?.id) return
    const now = Math.max(from.y - event.clientY, from.x - event.clientX) > AWAY
    if (now !== away) move((away = now))
  }, { signal })
  addEventListener('pointerup', (event) => end(event, !!from && event.timeStamp - from.at < TAP), { signal })
  // Android asked something, say: it was no letting go
  addEventListener('pointercancel', (event) => { away = false; end(event, true) }, { signal })
  node.addEventListener('click', (event) => {
    // By the keyboard
    if (event.detail || (event as PointerEvent).pointerType) return
    down()
    up(true, false)
  }, { signal })
  return () => {
    off.abort()
    node.removeAttribute('data-drags')
  }
}
