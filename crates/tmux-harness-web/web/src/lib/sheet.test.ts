import { describe, expect, it } from 'vitest'
import { released } from './sheet'

const half = { height: 400, half: 400, full: 680 }
const full = { ...half, height: 680 }

describe('a sheet let go', () => {
  it('closes at a flick down from half', () => {
    expect(released({ ...half, dy: 60, speed: 0.8 })).toBe('close')
  })
  it('springs back from a short slow pull, closes after a long one', () => {
    expect(released({ ...half, dy: 60, speed: 0.1 })).toBe('half')
    expect(released({ ...half, dy: 230, speed: 0 })).toBe('close')
  })
  it('goes to full height at a flick or a long pull up', () => {
    expect(released({ ...half, dy: -50, speed: -0.8 })).toBe('full')
    expect(released({ ...half, dy: -200, speed: 0 })).toBe('full')
    expect(released({ ...half, dy: -40, speed: 0 })).toBe('half')
  })
  it('stops at half on the way down, unless the flick is a hard one', () => {
    expect(released({ ...full, dy: 100, speed: 1 })).toBe('half')
    expect(released({ ...full, dy: 200, speed: 2 })).toBe('close')
    expect(released({ ...full, dy: 30, speed: 0 })).toBe('full')
  })
})
