import { expect, test } from 'vitest'
import { program } from './programs'

test('a program has its icon', () => {
  expect(program('claude').color).toBe('#d97757')
  expect(program('2.1.17')).toBe(program('claude'))
  expect(program('NVIM').color).toBe('#57a143')
  expect(program('codex').color).toBeUndefined()
  expect(program('something-new')).toEqual(program('sh'))
  expect(program('constructor')).toEqual(program('sh'))
})
