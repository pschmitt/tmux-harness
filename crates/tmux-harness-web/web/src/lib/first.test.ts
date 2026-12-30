import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import { ApiError, Unreachable } from './api'
import type { Session } from './types'

const store = new Map<string, string>()
vi.stubGlobal('localStorage', { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v), removeItem: (k: string) => void store.delete(k) })
const { afterDelivery, afterFailure, callOff, firstOf, sendFirst, taken } = await import('./first.svelte')
const { sessions } = await import('./sessions.svelte')

const one = { id: 'claude:pane-1', host: '', paneId: '%1', agent: 'claude', windowName: 'app' } as Session
const ok = { delivered: true, queued: false, verified: true }
const answers = (...list: [number, object][]) => {
  const bodies: any[] = []
  vi.stubGlobal('fetch', async (_: string, init: RequestInit) => {
    bodies.push(JSON.parse(init.body as string))
    const [status, body] = list[Math.min(bodies.length, list.length) - 1]!
    return new Response(JSON.stringify(body), { status })
  })
  return bodies
}
const starting: [number, object] = [409, { code: 'not_ready', message: 'the agent is still starting' }]

beforeEach(() => { vi.useFakeTimers(); store.clear(); sessions.all = [one] })
afterEach(() => { taken('%1'); vi.useRealTimers() })

test('waits for the agent, then sends it once', async () => {
  const bodies = answers(starting, starting, [200, ok])
  const run = sendFirst(one, 'fix it')
  expect(firstOf('%1')).toMatchObject({ text: 'fix it', waiting: true })
  // It gets its own id meanwhile
  sessions.all = [{ ...one, id: 'claude:abc' }]
  await vi.runAllTimersAsync()
  await run
  expect(bodies).toHaveLength(3)
  expect(bodies.every((b) => b.whenReady && b.text === 'fix it')).toBe(true)
  expect(new Set(bodies.map((b) => b.operationId)).size).toBe(3)
  expect(firstOf('%1')).toBeUndefined()
  expect(store.size).toBe(0)
})

test('gives it back when the agent asks something first', async () => {
  const bodies = answers([200, ok])
  sessions.all = [{ ...one, dialog: { question: 'Trust this folder?', options: [] } }]
  await sendFirst(one, 'fix it')
  expect(bodies).toHaveLength(0)
  expect(firstOf('%1')).toEqual({ text: 'fix it', waiting: false, note: 'Not sent yet: answer the question first.' })
})

test('gives it back when it takes too long, has ended, or one wants it back', async () => {
  answers(starting)
  let run = sendFirst(one, 'a', 3000)
  await vi.advanceTimersByTimeAsync(5000)
  await run
  expect(firstOf('%1')).toMatchObject({ waiting: false, note: "Couldn't send: the agent wasn't ready in time." })
  run = sendFirst(one, 'b')
  callOff('%1')
  await vi.advanceTimersByTimeAsync(2000)
  await run
  expect(firstOf('%1')).toMatchObject({ text: 'b', waiting: false, note: 'Not sent.' })
  sessions.all = []
  run = sendFirst(one, 'c')
  await vi.advanceTimersByTimeAsync(20_000)
  await run
  expect(firstOf('%1')).toMatchObject({ waiting: false, note: "Couldn't send: the agent has ended." })
})

test('never sends again what may have arrived', () => {
  expect(afterFailure(new ApiError(502, 'lost', 'delivery_unconfirmed', true))).toEqual({ sent: false, note: 'May already have been sent: lost' })
  expect(afterFailure(new ApiError(409, '', 'modal_open'))).toMatchObject({ sent: false })
  expect(afterFailure(new ApiError(400, 'bad', 'invalid_prompt'))).toEqual({ sent: false, note: "Couldn't send: bad" })
  expect(afterFailure(new Unreachable())).toMatchObject({ sent: false })
  expect(afterFailure(new ApiError(409, '', 'not_ready'))).toEqual({ again: true })
})

test('a daemon that typed without looking is not taken at its word', () => {
  const blind = { delivered: false, queued: false, verified: false }
  expect(afterDelivery(blind, 'codex')).toMatchObject({ sent: false })
  // Its prompt cannot be read from the screen
  expect(afterDelivery(blind, 'opencode')).toEqual({ sent: true })
  expect(afterDelivery({ ...blind, verified: true }, 'codex')).toEqual({ sent: true })
})

test('survives a reload', () => {
  store.set('first:%1', 'kept')
  expect(firstOf('%1')).toMatchObject({ text: 'kept', waiting: false })
})

test('a draft follows the conversation to its new id', async () => {
  const { keepDraft } = await import('./drafts')
  store.set('draft:claude:pane-1', 'mine')
  keepDraft('claude:pane-1', 'claude:abc')
  keepDraft('claude:abc', 'claude:abc')
  expect([...store]).toEqual([['draft:claude:abc', 'mine']])
})
