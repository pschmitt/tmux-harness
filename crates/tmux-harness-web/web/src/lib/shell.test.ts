import { expect, it } from 'vitest'
import { assetsOf, firstOf } from './shell'

it('finds what the page names', () => {
  expect(assetsOf('<script src="/assets/look-1f.js"></script><link href="/assets/index-B_a-9.css"><link href="/assets/index-B_a-9.css"><link href="/favicon.svg?3">')).toEqual(['/assets/look-1f.js', '/assets/index-B_a-9.css'])
})
it('waits no longer than it is told to', async () => {
  expect(await firstOf(Promise.resolve(1), 1000)).toBe(1)
  expect(await firstOf(new Promise(() => {}), 5)).toBeUndefined()
})
