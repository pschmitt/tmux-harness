import { describe, expect, it } from 'vitest'
import { FREE, keyBytes, macroBytes, prefixBytes, typed } from './keys'

const ctrl = { ...FREE, ctrl: true }
const shift = { ...FREE, shift: true }

describe('keys', () => {
  it('maps the prefix, or nothing', () => {
    expect(['C-a', 'C-b', 'C-z', 'C-Space', 'C-\\', 'M-x', '`'].map(prefixBytes)).toEqual(['\x01', '\x02', '\x1a', '\x00', '\x1c', '\x1bx', '`'])
    expect(['None', 'F12', 'C-F1', 'C-M-a', 'C-/', ''].map(prefixBytes)).toEqual(Array(6).fill(undefined))
  })
  it('holds modifiers', () => {
    expect(typed('c', ctrl)).toBe('\x03')
    expect(typed('f', { ...FREE, alt: true })).toBe('\x1bf')
    expect(typed('a', shift)).toBe('A')
    expect(typed('\x1b[I', { ctrl: true, alt: true, shift: true })).toBe('\x1b[I')
    expect(keyBytes('UP', FREE, true)).toBe('\x1bOA')
    expect(keyBytes('LEFT', { ...ctrl, alt: true }, true)).toBe('\x1b[1;7D')
    expect(keyBytes('/', ctrl, false)).toBe('\x1f')
    expect(keyBytes('TAB', shift, false)).toBe('\x1b[Z')
  })
  it('knows the keys of a keyboard', () => {
    expect(['PGUP', 'END', 'DEL', 'F1', 'F12', 'BKSP', 'ENTER', '~', 'ls'].map((k) => keyBytes(k, FREE, false)))
      .toEqual(['\x1b[5~', '\x1b[F', '\x1b[3~', '\x1bOP', '\x1b[24~', '\x7f', '\r', '~', 'ls'])
    expect(keyBytes('PGDN', ctrl, false)).toBe('\x1b[6;5~')
  })
  it('sends macros', () => {
    expect(macroBytes(['CTRL', 'a', 'c'], FREE, false)).toBe('\x01c')
    expect(macroBytes(['CTRL', 'ALT', 'LEFT', 'ENTER'], FREE, false)).toBe('\x1b[1;7D\r')
  })
})
