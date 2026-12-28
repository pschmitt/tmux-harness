import { expect, test, vi } from 'vitest'

vi.stubGlobal('location', { hash: '' })
vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {}, removeItem: () => {} })
vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: () => {} }))
const { hops } = await import('./hop.svelte')

const one = { id: 1, from: '', to: 'build', session: 'claude:a', title: 'A', phase: 'copying' as const, bytes: 10 }

test('one without a window has its progress from the gateway', () => {
  hops.all = [{ ...one, copied: { bytes: 50, total: 200, rate: 5 } }]
  expect(hops.moving({ id: 'claude:a', host: '' })).toEqual({ to: 'build', phase: 'copying', bytes: 50, total: 200, rate: 5, arrived: undefined })
  expect(hops.moving({ id: 'claude:b', host: '' })).toBeUndefined()
  // What its own daemon says goes first
  const told = { to: 'there', phase: 'closing' as const, bytes: 1 }
  expect(hops.moving({ id: 'claude:a', host: '', moving: told })).toBe(told)
})

test('it is known where it went, until it is asked for anew', () => {
  hops.all = [{ ...one, phase: 'done', arrived: 'claude:a' }]
  expect(hops.moving({ id: 'claude:a', host: '' })).toBeUndefined()
  expect(hops.went({ id: 'claude:a', host: '' })).toBe('build')
  expect(hops.went({ id: 'build/claude:a', host: 'build' })).toBeUndefined()
})
