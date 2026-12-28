import { expect, test } from 'vitest'
import { details, left, percent, rule, step, type Moving } from './moving'

const MB = 1024 * 1024
const copying: Moving = { to: 'build', phase: 'copying', bytes: 150 * MB, total: 600 * MB, rate: 15 * MB }

test('the copy is told in numbers', () => {
  expect(percent(copying)).toBe(25)
  expect(details(copying)).toBe('150 MB of 600 MB, 15 MB/s, 30 s left')
  expect(left({ ...copying, rate: MB })).toBe('8 min left')
  expect(left({ ...copying, rate: MB / 10 })).toBe('1 h 15 min left')
})

test('what is not known is not made up', () => {
  expect(percent({ ...copying, total: undefined })).toBeUndefined()
  expect(details({ ...copying, total: undefined, rate: undefined })).toBe('150 MB')
  expect(details({ ...copying, bytes: 0 })).toBe('')
  // Then there is nothing left to wait for
  expect(left({ ...copying, bytes: 600 * MB })).toBeUndefined()
  expect(percent({ ...copying, phase: 'starting' })).toBeUndefined()
  expect(step({ ...copying, phase: 'asking' })).toBe('Waiting for your answer on build')
})

test('why nothing can be done with it meanwhile', () => {
  expect(rule(copying)).toContain('Read-only here until it runs on build')
  expect(rule(copying, true)).toBe('It stays closed here until it is on build.')
})
