import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import { launch, type Start } from './launch'

const start = (more: Partial<Start> = {}): Start => ({ id: 'op', host: 'box', agentId: 'claude', agent: 'claude', label: 'Claude', cwd: '/src/app', text: 'hi', at: 0, state: 'waiting', ...more })
const reply = (status: number, body: unknown = {}) => () => new Response(typeof body === 'string' ? body : JSON.stringify(body), { status })
const lost = () => { throw new TypeError('Failed to fetch') }
const there = reply(200, { current: '/disk/app', displayPath: '/disk/app' })
const session = { id: 'claude:1', paneId: '%1' }
let calls: string[]
let bodies: any[]
function net(...answers: (() => Response)[]) {
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    calls.push(`${init.method ?? 'GET'} ${url.split('/').at(-1)!.split('?')[0]}`)
    if (init.body) bodies.push(JSON.parse(init.body as string))
    return answers.shift()!()
  })
}
const keep = vi.fn()
beforeEach(() => { calls = []; bodies = []; keep.mockClear() })
afterEach(() => vi.unstubAllGlobals())

test('one whose folder is there is started with its id, and noted as tried before', async () => {
  net(there, reply(200, session))
  const s = start()
  expect(await launch(s, keep)).toEqual({ session })
  expect(calls).toEqual(['GET dirs', 'POST new'])
  expect(bodies[0]).toMatchObject({ operationId: 'op', agent: 'claude', cwd: '/src/app' })
  expect(keep).toHaveBeenCalledOnce()
  expect(s.tried).toBeGreaterThan(0)
})

test('not in another folder than the one that was chosen', async () => {
  net(reply(200, { current: '/home/me', displayPath: '~' }))
  expect(await launch(start(), keep)).toEqual({ failed: 'There is no folder /src/app any more.' })
  expect(calls).toEqual(['GET dirs'])
})

test('without a connection it waits', async () => {
  net(lost)
  expect(await launch(start(), keep)).toHaveProperty('later')
  net(reply(502, '<html>'))
  expect(await launch(start(), keep, true)).toHaveProperty('later')
})

test('a lost answer: the daemon knows the id, so the same start answers with what runs', async () => {
  net(reply(200, { state: 'sent' }), reply(200, session))
  expect(await launch(start({ tried: Date.now() }), keep)).toEqual({ session })
  expect(calls).toEqual(['GET op', 'POST new'])
  net(reply(404, { code: 'operation_unknown', message: '' }), reply(200, session))
  expect(await launch(start({ tried: Date.now() }), keep)).toEqual({ session })
})

test('never a second one when nobody knows what became of the first', async () => {
  // A daemon without ids, one that has forgotten it, one that was killed meanwhile
  net(reply(404, 'Not Found'))
  expect(await launch(start({ tried: Date.now() }), keep)).toHaveProperty('unsure')
  net(reply(404, { code: 'operation_unknown', message: '' }))
  expect(await launch(start({ tried: Date.now() - 3_600_000 }), keep)).toHaveProperty('unsure')
  net(reply(200, { state: 'failed', error: { duplicateRisk: true, message: 'cut off' } }))
  expect(await launch(start({ tried: Date.now() }), keep)).toEqual({ unsure: 'cut off' })
  expect(calls).toEqual(['GET op', 'GET op', 'GET op'])
})

test('a refusal is final, and may be tried again', async () => {
  net(reply(400, { code: 'not_started', message: 'no such agent', duplicateRisk: false }))
  const s = start()
  expect(await launch(s, keep, true)).toEqual({ failed: 'no such agent' })
  expect(s.tried).toBeUndefined()
})

test('a quick chat needs no folder, and takes its prompt along', async () => {
  net(reply(200, session))
  expect(await launch(start({ quick: true }), keep)).toEqual({ session })
  expect(calls).toEqual(['POST new'])
  expect(bodies[0]).toMatchObject({ quick: true, prompt: 'hi', operationId: 'op' })
  expect(bodies[0]).not.toHaveProperty('cwd')
})
