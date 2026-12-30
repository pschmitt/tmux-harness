import { afterEach, beforeEach, expect, test, vi } from 'vitest'

const dialled: string[] = []
let waiting = ''
vi.mock('./dial', () => ({
  dial: (window: string) => { dialled.push(window); waiting = window },
  dialled: (window: string) => waiting === window,
  hangUp: () => (waiting = ''),
}))
vi.mock('./ahead', () => ({ terminalCode: async () => ({}) }))
vi.mock('./font', () => ({ ownFont: async () => '', allFaces: async () => {} }))
const { getReady, use } = await import('./ready')

const page = new EventTarget()
beforeEach(() => {
  vi.useFakeTimers()
  dialled.length = 0
  waiting = ''
  const kept = new Map<string, string>()
  vi.stubGlobal('localStorage', { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => kept.set(k, v) })
  vi.stubGlobal('document', Object.assign(new EventTarget(), { hidden: false }))
  vi.stubGlobal('navigator', {})
  vi.stubGlobal('addEventListener', page.addEventListener.bind(page))
})
afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals() })

test('nothing is loaded for one who never opens a terminal', () => {
  getReady('1')
  vi.advanceTimersByTime(60_000)
  expect(dialled).toEqual([])
})

test('once the conversation has settled, and again only while something is done', () => {
  use()
  getReady('0')()
  const over = getReady('1')
  vi.advanceTimersByTime(900)
  expect(dialled).toEqual([])
  vi.advanceTimersByTime(200)
  expect(dialled).toEqual(['1'])
  // The server has ended it
  waiting = ''
  vi.advanceTimersByTime(60_000)
  expect(dialled).toEqual(['1'])
  page.dispatchEvent(new Event('pointermove'))
  expect(dialled).toEqual(['1', '1'])
  // One that fails is not tried with each move
  waiting = ''
  page.dispatchEvent(new Event('pointermove'))
  expect(dialled.length).toBe(2)
  vi.advanceTimersByTime(5000)
  page.dispatchEvent(new Event('keydown'))
  expect(dialled.length).toBe(3)
  // Left for something else than the terminal
  over()
  vi.advanceTimersByTime(3000)
  expect(waiting).toBe('')
  page.dispatchEvent(new Event('keydown'))
  expect(dialled.length).toBe(3)
})
