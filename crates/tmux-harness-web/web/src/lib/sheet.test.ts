import { describe, expect, it } from 'vitest'
import { released } from './sheet'

const sheet = { height: 330, least: 210 }

describe('a drawer pulled down', () => {
  it('closes at a flick, by the bar or the title', () => {
    for (const bar of [true, false]) expect(released({ ...sheet, dy: 60, speed: 0.8 }, bar)).toBe('close')
  })
  it('springs back from a short slow pull at the title', () => {
    expect(released({ ...sheet, dy: 60, speed: 0.1 }, false)).toBe('back')
    expect(released({ ...sheet, dy: 120, speed: 0 }, false)).toBe('close')
  })
  it('is sized by a slow pull at the bar, until little is left', () => {
    expect(released({ ...sheet, dy: 100, speed: 0.1 }, true)).toBe('size')
    expect(released({ ...sheet, dy: 200, speed: 0 }, true)).toBe('close')
  })
  it('stays at a tap', () => {
    expect(released({ ...sheet, dy: 2, speed: 2 }, false)).toBe('back')
  })
})
