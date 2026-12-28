// Notices stand above what is at the bottom of the page (a prompt box, the keys of a terminal), not on it, and in the
// middle of its column. App.svelte places them by --below and --middle.

/** What is there now, the one that came last at the end: two views meet for a moment when one gives way to the other. */
const docks = new Map<HTMLElement, number>()

function place() {
  const { style, clientHeight } = document.documentElement
  // One in a view that is hidden has no size
  const [dock, room] = [...docks].findLast(([node]) => node.offsetHeight) ?? []
  if (!dock) {
    style.removeProperty('--below')
    style.removeProperty('--middle')
    return
  }
  const box = dock.getBoundingClientRect()
  style.setProperty('--below', `${Math.round(clientHeight - box.top + room!)}px`)
  // Not its own place while the view is pulled aside
  const { left, width } = (dock.closest('main') ?? dock).getBoundingClientRect()
  style.setProperty('--middle', `${Math.round(left + width / 2)}px`)
}

/** For `{@attach below()}`. `room`: what is kept free above it. */
export const below = (room = 8) => (dock: HTMLElement) => {
  docks.set(dock, room)
  const watch = new ResizeObserver(place)
  for (const node of [dock, dock.closest('main'), document.documentElement]) if (node) watch.observe(node)
  return () => {
    watch.disconnect()
    docks.delete(dock)
    place()
  }
}
