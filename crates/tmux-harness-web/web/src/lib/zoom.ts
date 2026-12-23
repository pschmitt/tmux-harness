/** How an image lies in its room: moved from the middle by x, y, then scaled. */
export interface View { scale: number; x: number; y: number }

/** All of it. */
export const fit: View = { scale: 1, x: 0, y: 0 }

/** Zooms so that what is at px, py (from the middle of the room) stays there. */
export function zoomed(view: View, by: number, px: number, py: number, most: number): View {
  const scale = Math.min(most, Math.max(1, view.scale * by))
  const change = scale / view.scale
  return { scale, x: px - (px - view.x) * change, y: py - (py - view.y) * change }
}

/** Keeps the image from leaving the room: no gap at an edge that it could fill. */
export function held(view: View, size: readonly number[], room: readonly number[]): View {
  const hold = (at: number, i: number) => {
    const slack = Math.max(0, (size[i]! * view.scale - room[i]!) / 2)
    return slack && Math.min(slack, Math.max(-slack, at))
  }
  return { scale: view.scale, x: hold(view.x, 0), y: hold(view.y, 1) }
}
