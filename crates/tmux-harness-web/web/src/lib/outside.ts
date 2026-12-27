// A dialog closes when what is around it is pressed, and one can type on after it. Set up once, for every dialog there is.

import { tick } from 'svelte'

/** What asks for a press of its own, or covers everything. */
const OWN = '.context'

const around = (event: MouseEvent) => {
  const box = event.target
  if (!(box instanceof HTMLDialogElement) || !box.open || box.matches(OWN)) return
  // Its own padding is not outside
  const { left, top, right, bottom } = box.getBoundingClientRect()
  const { clientX: x, clientY: y } = event
  return x < left || x > right || y < top || y > bottom ? box : undefined
}

export function closeOutside(signal: AbortSignal) {
  /** Where the press began: text selected from within may end outside. */
  let pressed: HTMLDialogElement | undefined
  document.addEventListener('pointerdown', (event) => { pressed = around(event) }, { capture: true, signal })
  document.addEventListener('click', (event) => {
    const box = around(event)
    if (box && box === pressed) box.close()
    pressed = undefined
  }, { signal })
  // The focus goes back to the field it came from while the dialog is still there. Once that is gone,
  // Chromium sometimes has no caret in the field: it looks ready and takes no key
  document.addEventListener('close', () => queueMicrotask(async () => {
    await tick()
    const field = document.activeElement
    if (!(field instanceof HTMLTextAreaElement || field instanceof HTMLInputElement) || field.closest('dialog')) return
    field.blur()
    field.focus({ preventScroll: true })
  }), { capture: true, signal })
}
