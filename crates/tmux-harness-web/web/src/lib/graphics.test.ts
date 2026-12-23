import { expect, test } from 'vitest'
import { Concealer, kept, markCount, number, parse, Splitter, tile, withoutTiles } from './graphics'

const encode = (text: string) => new TextEncoder().encode(text)
const marks = (...of: number[]) => of.map((n) => String.fromCodePoint(kept(n))).join('')
const shown = (pieces: (Uint8Array | string)[]) => pieces.map((p) => (typeof p === 'string' ? `<${p}>` : new TextDecoder().decode(p))).join('')

test('commands leave the output, wherever it is cut', () => {
  const all = encode('a\x1b[1mb\x1b_Ga=T,i=1;QUJD\x1b\\c\x1b_X\x1b\\\x1b_Ga=d\x1b\\\x1b_Gm=0;\x1b\\d')
  const whole = 'a\x1b[1mb<a=T,i=1;QUJD>c\x1b_X\x1b\\<a=d><m=0;>d'
  expect(shown(new Splitter().feed(all))).toBe(whole)
  for (let size = 1; size < 12; size++) {
    const splitter = new Splitter()
    let out = ''
    for (let i = 0; i < all.length; i += size) out += shown(splitter.feed(all.slice(i, i + size)))
    expect(out, `in pieces of ${size}`).toBe(whole)
  }
})

test('a command has keys and data', () => {
  expect(parse('a=T,i=7,q=2;QUJD==')).toEqual({ keys: { a: 'T', i: '7', q: '2' }, data: 'QUJD==' })
  // Ids go back to the pane as if typed
  expect(number({ i: '7' }, 'i')).toBe(7)
  expect(number({ i: '7\nrm' }, 'i')).toBe(0)
  expect(parse('a=d')).toEqual({ keys: { a: 'd' }, data: '' })
})

test('placeholders are hidden text, and nothing else is', () => {
  const at = '\u{10eeee}'
  const all = encode(`a\u00e4${at}\b${at}\u0305\u082c${at}\u2502b\x1b[1m${at}\r\n${at}`)
  const whole = `a\u00e4\x1b[8m${at}\b${at}${marks(0, 127)}${at}\x1b[28m\u2502b\x1b[1m\x1b[8m${at}\x1b[28m\r\n\x1b[8m${at}`
  for (let size = 1; size <= all.length; size++) {
    const concealer = new Concealer()
    const out: number[] = []
    for (let i = 0; i < all.length; i += size) out.push(...concealer.feed(all.slice(i, i + size)))
    expect(new TextDecoder().decode(Uint8Array.from(out)), `in pieces of ${size}`).toBe(whole)
  }
})

test('a placeholder says which cell of which picture it is', () => {
  expect(markCount).toBe(297)
  const at = '\u{10eeee}'
  // As kitten and timg send them: row, column, and the first byte of the id
  expect(tile(`${at}${marks(0, 1, 0x32)}`, 0xbd2f50)).toEqual({ id: 0x32bd2f50, row: 0, col: 1 })
  const first = tile(`${at}${marks(1, 0)}`, 42)!
  expect(first).toEqual({ id: 42, row: 1, col: 0 })
  expect(tile(at, 42, first)).toEqual({ id: 42, row: 1, col: 1 })
  expect(tile(`${at}${marks(1)}`, 42, first)).toEqual({ id: 42, row: 1, col: 1 })
  expect(tile(at, 43, first)).toEqual({ id: 43, row: 0, col: 0 })
  expect(tile(`${at}${marks(296, 239, 240)}`, 42)).toEqual({ id: 0xf000002a, row: 296, col: 239 })
  expect(tile('x', 42, first)).toBeUndefined()
  expect(withoutTiles(`a${at}${marks(0, 1, 250)}${at}b`)).toBe('ab')
})
