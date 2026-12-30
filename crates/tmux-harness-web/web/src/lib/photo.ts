// A photo says where and when it was taken, and with what. None of that is for the agent, nor for the host it runs on.

const SEGMENT = 0xff
/** Exif and XMP, and Photoshop's own. */
const TELLING = new Set([0xe1, 0xed])

/** An Exif block with nothing but which way is up. */
const upright = (turn: number) => new Uint8Array([
  SEGMENT, 0xe1, 0, 34, 0x45, 0x78, 0x69, 0x66, 0, 0,
  0x4d, 0x4d, 0, 42, 0, 0, 0, 8, 0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, turn, 0, 0, 0, 0, 0, 0,
])

/** The orientation in an Exif block, 1 where it has none. */
function turnOf(block: DataView): number {
  // "Exif", two zeros, then a TIFF header, from which its offsets count
  if (block.byteLength < 20 || block.getUint32(0) !== 0x45786966) return 1
  const small = block.getUint16(6) === 0x4949
  const list = 6 + block.getUint32(10, small)
  if (list + 2 > block.byteLength) return 1
  for (let i = 0, n = block.getUint16(list, small); i < n; i++) {
    const entry = list + 2 + i * 12
    if (entry + 12 > block.byteLength) return 1
    if (block.getUint16(entry, small) !== 0x0112) continue
    const turn = block.getUint16(entry + 8, small)
    return turn >= 1 && turn <= 8 ? turn : 1
  }
  return 1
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
