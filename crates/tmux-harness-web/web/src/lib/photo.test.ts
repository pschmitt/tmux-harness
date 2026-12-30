import { describe, expect, it } from 'vitest'
import { clean, cleaned } from './photo'

const text = (s: string) => [...s].map((c) => c.charCodeAt(0))
const segment = (kind: number, body: number[]) => [0xff, kind, (body.length + 2) >> 8, (body.length + 2) & 255, ...body]
/** Exif with the orientation `turn` and a place, as cameras write it: the least significant byte first. */
const exif = (turn: number) => segment(0xe1, [
  ...text('Exif'), 0, 0, 0x49, 0x49, 42, 0, 8, 0, 0, 0, 2, 0,
  0x0f, 0x01, 2, 0, 4, 0, 0, 0, ...text('Cam'), 0,
  0x12, 0x01, 3, 0, 1, 0, 0, 0, turn, 0, 0, 0,
  0, 0, 0, 0, ...text('N 48.1 E 11.5'),
])
const jfif = segment(0xe0, [...text('JFIF'), 0, 1, 1, 0, 0, 1, 0, 1, 0, 0])
const table = segment(0xdb, [0, 1, 2, 3])
const picture = [...segment(0xda, [1, 0, 0]), 9, 8, 0xff, 0, 7, 0xff, 0xd9]
const jpeg = (...segments: number[][]) => new Uint8Array([0xff, 0xd8, ...segments.flat(), ...picture])
const joined = (parts?: Uint8Array[]) => parts && parts.flatMap((p) => [...p])

describe('a photo', () => {
  it('says nothing of where it was taken', () => {
    expect(joined(clean(jpeg(jfif, exif(1), segment(0xe1, text('http://ns.adobe.com/xap')), segment(0xed, text('Photoshop')), table))))
      .toEqual([...jpeg(jfif, table)])
  })
  it('keeps which way is up', () => {
    const now = joined(clean(jpeg(exif(6), table)))!
    expect(now.length).toBe(jpeg(table).length + 36)
    // Once more: what is left is read as that turn
    expect(joined(clean(new Uint8Array(now)))).toEqual(now)
    expect(String.fromCharCode(...now)).not.toContain('48.1')
  })
  it('is left alone when it says nothing, or is no JPEG', async () => {
    expect(clean(jpeg(jfif, table))).toBeUndefined()
    expect(clean(new Uint8Array([1, 2, 3, 4, 5]))).toBeUndefined()
    // Cut off in the middle of a segment
    expect(clean(jpeg(exif(6)).subarray(0, 30))).toBeUndefined()
    const png = new File([new Uint8Array(3)], 'a.png', { type: 'image/png' })
    expect(await cleaned(png)).toBe(png)
  })
  it('keeps its name and type', async () => {
    const now = await cleaned(new File([jpeg(exif(3), table)], 'a.jpg', { type: 'image/jpeg' }))
    expect([now.name, now.type]).toEqual(['a.jpg', 'image/jpeg'])
    expect(now.size).toBe(jpeg(table).length + 36)
  })
})
