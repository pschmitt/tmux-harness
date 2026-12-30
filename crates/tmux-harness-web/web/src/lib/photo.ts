// A photo says where and when it was taken, and with what. None of that is for the agent, nor for the host it runs on.

const SEGMENT = 0xff
/** Exif and XMP, and Photoshop's own. */
const TELLING = new Set([0xe1, 0xed])

/** An Exif block with nothing but which way is up. */
const upright = (turn: number) => new Uint8Array([
  SEGMENT, 0xe1, 0, 34, 0x45, 0x78, 0x69, 0x66, 0, 0,
  0x4d, 0x4d, 0, 42, 0, 0, 0, 8, 0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, turn, 0, 0, 0, 0, 0, 0,
])

/** Where in an Exif block the orientation is, if it has one. */
function turnAt(block: DataView): { at: number; small: boolean } | undefined {
  // "Exif", two zeros, then a TIFF header, from which its offsets count
  if (block.byteLength < 20 || block.getUint32(0) !== 0x45786966) return
  const small = block.getUint16(6) === 0x4949
  const list = 6 + block.getUint32(10, small)
  if (list + 2 > block.byteLength) return
  for (let i = 0, n = block.getUint16(list, small); i < n; i++) {
    const entry = list + 2 + i * 12
    if (entry + 12 > block.byteLength) return
    if (block.getUint16(entry, small) === 0x0112) return { at: entry + 8, small }
  }
}

/** The orientation in an Exif block, 1 where it has none. */
function turnOf(block: DataView): number {
  const it = turnAt(block)
  const turn = it ? block.getUint16(it.at, it.small) : 1
  return turn >= 1 && turn <= 8 ? turn : 1
}

/** What a JPEG says of itself, for its picture drawn anew, thus upright. */
export function sayings(bytes: Uint8Array<ArrayBuffer>): Uint8Array<ArrayBuffer>[] {
  const all = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  const found: Uint8Array<ArrayBuffer>[] = []
  if (bytes.length < 4 || all.getUint16(0) !== 0xffd8) return found
  for (let at = 2; at + 4 <= bytes.length && bytes[at] === SEGMENT && bytes[at + 1] !== 0xda; ) {
    const end = at + 2 + all.getUint16(at + 2)
    if (end > bytes.length || end < at + 4) break
    if (TELLING.has(bytes[at + 1]!)) {
      const part = bytes.slice(at, end)
      const block = new DataView(part.buffer, 4)
      const turn = turnAt(block)
      if (turn) block.setUint16(turn.at, 1, turn.small)
      found.push(part)
    }
    at = end
  }
  return found
}

/** A JPEG without what it says of itself, except for which way is up; its picture stays as it is, bit for bit. */
export function clean(bytes: Uint8Array<ArrayBuffer>): Uint8Array<ArrayBuffer>[] | undefined {
  const all = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  if (bytes.length < 4 || all.getUint16(0) !== 0xffd8) return
  const kept: Uint8Array<ArrayBuffer>[] = []
  let turn = 1
  let dropped = false
  let at = 2
  while (at + 4 <= bytes.length && bytes[at] === SEGMENT) {
    const kind = bytes[at + 1]!
    // From here on there is only the picture
    if (kind === 0xda) break
    const end = at + 2 + all.getUint16(at + 2)
    if (end > bytes.length || end < at + 4) return
    if (TELLING.has(kind)) {
      dropped = true
      if (kind === 0xe1 && turn === 1) turn = turnOf(new DataView(bytes.buffer, bytes.byteOffset + at + 4, end - at - 4))
    } else kept.push(bytes.subarray(at, end))
    at = end
  }
  if (!dropped || bytes[at] !== SEGMENT) return
  return [bytes.subarray(0, 2), ...(turn === 1 ? [] : [upright(turn)]), ...kept, bytes.subarray(at)]
}

/** The file to send for a chosen one. */
export async function cleaned(file: File): Promise<File> {
  if (file.type !== 'image/jpeg' && file.type !== 'image/jpg') return file
  const parts = clean(new Uint8Array(await file.arrayBuffer()))
  return parts ? new File(parts, file.name, { type: file.type, lastModified: Date.now() }) : file
}

/** The longest side of a photo that is sent; agents see no more of a larger one. */
export const LONGEST = 2048

/** Whether it is a photo rather than a drawing or a screen, whose letters a JPEG would blur. */
const photo = (file: File) => /^image\/(jpe?g|hei[cf]|webp|avif)$/.test(file.type)

/** The size to draw it at; none where it is small enough. */
export function fitted(width: number, height: number): [number, number] | undefined {
  const by = LONGEST / Math.max(width, height)
  return by < 1 ? [Math.max(1, Math.round(width * by)), Math.max(1, Math.round(height * by))] : undefined
}

/** A large photo as a smaller JPEG; any other file as it is. `telling` keeps what it says of itself. */
export async function shrunk(file: File, telling: boolean): Promise<File> {
  if (!photo(file)) return file
  // Upright: it turns the picture as the file says
  const bitmap = await createImageBitmap(file)
  try {
    const size = fitted(bitmap.width, bitmap.height)
    if (!size) return file
    const canvas = document.createElement('canvas')
    ;[canvas.width, canvas.height] = size
    const pen = canvas.getContext('2d')!
    // What is clear in it would be black in a JPEG
    pen.fillStyle = '#fff'
    pen.fillRect(0, 0, ...size)
    pen.imageSmoothingQuality = 'high'
    pen.drawImage(bitmap, 0, 0, ...size)
    const small = await new Promise<Blob | null>((done) => canvas.toBlob(done, 'image/jpeg', 0.85))
    if (!small || small.type !== 'image/jpeg' || small.size >= file.size) return file
    const says = telling ? sayings(new Uint8Array(await file.arrayBuffer())) : []
    const parts = says.length ? [small.slice(0, 2), ...says, small.slice(2)] : [small]
    return new File(parts, file.name.replace(/\.(hei[cf]|webp|avif)$/i, '.jpg'), { type: 'image/jpeg', lastModified: Date.now() })
  } finally {
    bitmap.close()
  }
}
