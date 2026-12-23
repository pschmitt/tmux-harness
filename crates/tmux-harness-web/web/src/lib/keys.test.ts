import { describe, expect, it } from 'vitest'
import { keyBytes, prefixBytes, typed } from './keys'

const none = { ctrl: false, alt: false }

describe('keys', () => {
  it('maps the prefix, or nothing', () => {
    expect(['C-a', 'C-b', 'C-z', 'C-Space', 'C-\\', 'M-x', '`'].map(prefixBytes)).toEqual(['\x01', '\x02', '\x1a', '\x00', '\x1c', '\x1bx', '`'])
    expect(['None', 'F12', 'C-F1', 'C-M-a', 'C-/', ''].map(prefixBytes)).toEqual(Array(6).fill(undefined))
  })
  it('holds ctrl and alt', () => {
    expect(typed('c', { ctrl: true, alt: false })).toBe('\x03')
    expect(typed('f', { ctrl: false, alt: true })).toBe('\x1bf')
    expect(typed('\x1b[I', { ctrl: true, alt: true })).toBe('\x1b[I')
    expect(keyBytes('up', none, true)).toBe('\x1bOA')
    expect(keyBytes('left', { ctrl: true, alt: true }, true)).toBe('\x1b[1;7D')
    expect(keyBytes('pgup', none, false)).toBe('\x1b[5~')
    expect(keyBytes('/', { ctrl: true, alt: false }, false)).toBe('\x1f')
  })
})
