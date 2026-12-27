import { expect, it } from 'vitest'
import { passage } from './passage'

const order = ['a', 'b', 'c']

it('goes the way the list does', () => {
  expect(passage('a', 'c', order)).toBe('down')
  expect(passage('c', 'b', order)).toBe('up')
  expect(passage('a', '%7', order)).toBe('down')
  expect(passage('%7', 'c', order)).toBe('up')
})

it('knows the start page, and the two sides of one conversation', () => {
  expect(passage('', 'b', order)).toBe('in')
  expect(passage('b', '', order)).toBe('out')
  expect(passage('b', 'b', order)).toBe('flip')
})
