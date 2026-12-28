import { beforeEach, expect, test, vi } from 'vitest'
import type { Session } from './types'

vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {}, removeItem: () => {} })
vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: () => {} }))
const { sessions } = await import('./sessions.svelte')

const of = (host: string) => ({ id: `${host}/x`, host }) as Session

beforeEach(() => {
  // As the second server sees it while the unnamed host is off
  sessions.here = 'build'
  sessions.hosts = [{ name: '', label: 'desk', link: 'lost', asOf: 5 }, { name: 'build', label: 'build', link: 'live' }]
})

test('the unnamed host can be away while the server is there', () => {
  expect([sessions.link, sessions.host, sessions.asOf]).toEqual(['live', 'build', undefined])
  expect(sessions.away.map((h) => h.label)).toEqual(['desk'])
  expect([sessions.stale(of('')), sessions.stale(of('build'))]).toEqual([5, undefined])
  // What is about to start goes where it can
  expect([sessions.near(''), sessions.near('build')]).toEqual(['build', 'build'])
})

test('without any host it is the connection that is gone', () => {
  sessions.hosts[1]!.link = 'lost'
  expect([sessions.link, sessions.asOf, sessions.near('')]).toEqual(['lost', 5, ''])
  expect(sessions.away.map((h) => h.label)).toEqual(['build'])
  expect(sessions.stale(of(''))).toBeUndefined()
  // It was there while the page was open, so nothing is from before
  sessions.hosts[1]!.left = 9
  expect(sessions.asOf).toBeUndefined()
})
