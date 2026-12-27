// Drawing on an image and cropping it, before it is sent. All in the image's own pixels.

export interface Box { x: number; y: number; w: number; h: number }
export type Point = readonly [number, number]
export interface Mark {
  kind: 'draw' | 'rect' | 'arrow'
  colour: string
  /** Of the line. */
  width: number
  /** All of a drawn line; of the others where they start and end. */
  points: Point[]
}
export const colours = { Red: '#ff3b30', Yellow: '#ffd60a', Green: '#30d158', Blue: '#2f8cff', White: '#ffffff', Black: '#000000' }

/** Which sides of the crop a finger has: -1 left or top, 1 right or bottom, 0 none. Both 0: all of it. */
export type Grip = readonly [number, number]

/** What is at x, y: a side or corner within `reach`, or the inside; undefined outside. */
export function gripAt({ x, y, w, h }: Box, [px, py]: Point, reach: number): Grip | undefined {
  if (px < x - reach || px > x + w + reach || py < y - reach || py > y + h + reach) return
  // Of a small one the nearer side
  const side = (at: number, from: number, long: number) => {
    const near = Math.abs(at - from) <= Math.abs(at - from - long) ? -1 : 1
    return Math.abs(at - (near < 0 ? from : from + long)) <= reach ? near : 0
  }
  return [side(px, x, w), side(py, y, h)]
}

/** The crop after its grip went dx, dy; within the image, and never smaller than `least`. */
export function cropped(from: Box, [gx, gy]: Grip, [dx, dy]: Point, [width, height]: Point, least: number): Box {
  const clamp = (v: number, low: number, high: number) => Math.max(low, Math.min(high, v))
  const along = (grip: number, at: number, long: number, by: number, all: number): [number, number] => {
    const small = Math.min(least, long)
    if (grip < 0) {
      const to = clamp(at + by, 0, at + long - small)
      return [to, long + at - to]
    }
    return [at, clamp(long + by, small, all - at)]
  }
  if (!gx && !gy) return { ...from, x: clamp(from.x + dx, 0, width - from.w), y: clamp(from.y + dy, 0, height - from.h) }
  const [x, w] = gx ? along(gx, from.x, from.w, dx, width) : [from.x, from.w]
  const [y, h] = gy ? along(gy, from.y, from.h, dy, height) : [from.y, from.h]
  return { x, y, w, h }
}

/** The two ends of an arrow's head; its tip is at `to`. */
export function head(from: Point, to: Point, width: number): [Point, Point] {
  const angle = Math.atan2(to[1] - from[1], to[0] - from[0])
  const long = Math.min(width * 5, Math.hypot(to[0] - from[0], to[1] - from[1]))
  const end = (by: number): Point => [to[0] - long * Math.cos(angle + by), to[1] - long * Math.sin(angle + by)]
  return [end(0.5), end(-0.5)]
}

/** A press that went nowhere leaves nothing but a dot of the pen. */
export const counts = ({ kind, points, width }: Mark) =>
  kind === 'draw' || Math.hypot(points.at(-1)![0] - points[0]![0], points.at(-1)![1] - points[0]![1]) > width

/** Shows `part` of the image with its marks; `scale`: canvas pixels for one of the image. */
export function paint(on: CanvasRenderingContext2D, image: CanvasImageSource, marks: Mark[], part: Box, scale: number) {
  on.setTransform(1, 0, 0, 1, 0, 0)
  on.clearRect(0, 0, on.canvas.width, on.canvas.height)
  on.setTransform(scale, 0, 0, scale, -part.x * scale, -part.y * scale)
  on.imageSmoothingQuality = 'high'
  on.drawImage(image, 0, 0)
  on.lineCap = on.lineJoin = 'round'
  for (const { kind, colour, width, points } of marks) {
    const [from, to] = [points[0]!, points.at(-1)!]
    on.strokeStyle = colour
    on.lineWidth = width
    on.beginPath()
    if (kind === 'rect') on.rect(Math.min(from[0], to[0]), Math.min(from[1], to[1]), Math.abs(to[0] - from[0]), Math.abs(to[1] - from[1]))
    else if (kind === 'arrow') {
      const [a, b] = head(from, to, width)
      on.moveTo(...from)
      on.lineTo(...to)
      on.moveTo(...a)
      on.lineTo(...to)
      on.lineTo(...b)
    } else {
      on.moveTo(...from)
      // A dot too
      if (points.length === 1) on.lineTo(...from)
      // Through the middle between two points, so that it has no corners
      for (let n = 1; n < points.length; n++) {
        const [p, q] = [points[n - 1]!, points[n]!]
        on.quadraticCurveTo(...p, (p[0] + q[0]) / 2, (p[1] + q[1]) / 2)
      }
      on.lineTo(...to)
    }
    on.stroke()
  }
}

/** What the browser can write; anything else becomes a PNG, also by its name. */
export function savedAs(name: string, type: string): { name: string; type: string } {
  if (['image/png', 'image/jpeg', 'image/webp'].includes(type)) return { name, type }
  return { name: `${name.replace(/\.[^.]*$/, '') || 'image'}.png`, type: 'image/png' }
}
