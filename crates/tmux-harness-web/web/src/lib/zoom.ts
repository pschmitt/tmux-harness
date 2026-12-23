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

/** Where and when a finger or the mouse was. */
export interface Tap { at: number; x: number; y: number }

const apart = (a: Tap, b: Tap) => Math.hypot(a.x - b.x, a.y - b.y)

/** Whether it went too far for a tap. */
export const strays = (from: Tap, now: Tap, touch: boolean) => apart(from, now) > (touch ? 12 : 4)

/** Whether two taps are one double tap. */
export const paired = (before: Tap | undefined, now: Tap) => !!before && now.at - before.at < 400 && apart(before, now) < 40

/** How much a double tap zooms in on an image that is shown at `base` of its size: to that, but on a touch screen by enough to be worth it. */
export const closer = (base: number, touch: boolean) => (touch ? Math.max(2.5, 1 / base) : base < 0.8 ? 1 / base : 2.5)
