// A dialog closes when what is around it is pressed. Set up once, for every dialog there is.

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
}
