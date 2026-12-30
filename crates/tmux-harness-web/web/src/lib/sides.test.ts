import { describe, expect, it } from 'vitest'
import { sideOf, stepOf } from './sides'

describe('a swipe to the side', () => {
  it('does what was chosen, or both nothing where that was chosen before', () => {
    expect(sideOf(null, null, 'next')).toBe('next')
    expect(sideOf(null, 'off', 'next')).toBe('off')
    expect(sideOf('list', 'off', 'next')).toBe('list')
    expect(sideOf('fly', null, 'previous')).toBe('previous')
  })
  it('pulls a conversation in only when it goes to one', () => {
    expect((['next', 'previous', 'list', 'off'] as const).map(stepOf)).toEqual([1, -1, 0, 0])
  })
})
