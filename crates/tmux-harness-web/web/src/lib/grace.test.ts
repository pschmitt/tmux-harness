import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import { grace } from './grace'

const page = Object.assign(new EventTarget(), { hidden: false })
const show = (yes: boolean) => {
  page.hidden = !yes
  page.dispatchEvent(new Event('visibilitychange'))
}
beforeEach(() => {
  vi.useFakeTimers()
  vi.stubGlobal('document', page)
  page.hidden = false
})
afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

test('speaks up once, after the time', () => {
  const then = vi.fn()
  grace(10_000, then)
  vi.advanceTimersByTime(9_900)
  expect(then).not.toHaveBeenCalled()
  vi.advanceTimersByTime(60_000)
  expect(then).toHaveBeenCalledTimes(1)
  show(false)
  show(true)
  vi.advanceTimersByTime(60_000)
  expect(then).toHaveBeenCalledTimes(1)
})
test('called off, it never does', () => {
  const then = vi.fn()
  const off = grace(10_000, then)
  vi.advanceTimersByTime(5_000)
  off()
  show(true)
  vi.advanceTimersByTime(60_000)
  expect(then).not.toHaveBeenCalled()
})
test('time in the background does not count', () => {
  const then = vi.fn()
  grace(10_000, then)
  show(false)
  vi.advanceTimersByTime(600_000)
  expect(then).not.toHaveBeenCalled()
  show(true)
  vi.advanceTimersByTime(9_900)
  expect(then).not.toHaveBeenCalled()
  vi.advanceTimersByTime(200)
  expect(then).toHaveBeenCalledTimes(1)
})
test('nor does time the page was frozen', () => {
  const then = vi.fn()
  grace(10_000, then)
  // The clock went on, the timers did not
  vi.setSystemTime(Date.now() + 600_000)
  vi.advanceTimersByTime(10_000)
  expect(then).not.toHaveBeenCalled()
  vi.advanceTimersByTime(10_000)
  expect(then).toHaveBeenCalledTimes(1)
})
