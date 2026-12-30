import { describe, expect, it } from 'vitest'
import { upright } from './lift'

describe('upright', () => {
  it('waits until the finger has gone somewhere', () => {
    expect(upright(3, -8, 'up')).toBeUndefined()
  })
  it('takes only its own way', () => {
    expect(upright(4, -30, 'up')).toBe(true)
    expect(upright(4, 30, 'up')).toBe(false)
    expect(upright(4, 30, 'down')).toBe(true)
    expect(upright(4, -30, 'down')).toBe(false)
  })
  it('leaves a swipe to the side alone, also a slanted one', () => {
    expect(upright(40, -10, 'up')).toBe(false)
    expect(upright(30, -30, 'up')).toBe(false)
  })
})
