import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import { LOST, deliver, type Entry } from './deliver'

const entry = (more: Partial<Entry> = {}): Entry => ({ id: 'op', to: 'box/claude:1', text: 'hi', files: [], at: 0, state: 'waiting', ...more })
const reply = (status: number, body: unknown = {}) => () => new Response(typeof body === 'string' ? body : JSON.stringify(body), { status })
const lost = () => { throw new TypeError('Failed to fetch') }
let calls: string[]
/** Answers one request after the other, and notes them. */
function net(...answers: (() => Response)[]) {
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    calls.push(`${init.method ?? 'GET'} ${url.split('/').at(-1)}`)
    return answers.shift()!()
  })
}
const keep = vi.fn(async () => {})
beforeEach(() => { calls = []; keep.mockClear() })
afterEach(() => vi.unstubAllGlobals())

test('a new one is sent without asking first, and noted as tried before', async () => {
  net(reply(200, { delivered: true }))
  const e = entry()
  expect(await deliver(e, keep, true)).toEqual({ sent: { delivered: true } })
  expect(calls).toEqual(['POST send'])
  expect(e.tried).toBeGreaterThan(0)
  expect(keep).toHaveBeenCalledOnce()
})

test('no connection: later, and still known as tried', async () => {
  net(lost)
  const e = entry()
  expect(await deliver(e, keep, true)).toEqual({ later: 'No connection.' })
  expect(e.tried).toBeGreaterThan(0)
})

test('a lost answer is asked about, not sent twice', async () => {
  net(reply(200, { state: 'sent', result: { delivered: true } }))
  expect(await deliver(entry({ tried: Date.now() }), keep)).toEqual({ sent: { delivered: true } })
  expect(calls).toEqual(['GET op'])
})

test('one that never arrived is sent again with its id', async () => {
  net(reply(404, { code: 'operation_unknown' }), reply(200, { delivered: true }))
  expect(await deliver(entry({ tried: Date.now() - 60_000 }), keep)).toHaveProperty('sent')
  expect(calls).toEqual(['GET op', 'POST send'])
})

test('after an hour, or with a daemon that knows no ids, the user decides', async () => {
  net(reply(404, { code: 'operation_unknown' }))
  expect(await deliver(entry({ tried: Date.now() - 55 * 60_000 }), keep)).toHaveProperty('unsure')
  net(reply(404, 'Not Found'))
  expect(await deliver(entry({ tried: Date.now() }), keep)).toHaveProperty('unsure')
  expect(calls).toEqual(['GET op', 'GET op'])
})

test('one that was never tried has no such limit', async () => {
  net(reply(404, { code: 'operation_unknown' }), reply(200))
  expect(await deliver(entry({ at: 1 }), keep)).toHaveProperty('sent')
})

test('the gateway without its daemon is not an answer of the daemon', async () => {
  net(reply(502, { code: 'daemon_unreachable', message: 'No daemon.' }))
  expect(await deliver(entry(), keep, true)).toEqual({ later: 'No daemon.' })
  net(reply(502, { code: 'tmux', message: 'Half way.', phase: 'after_write', duplicateRisk: true }))
  expect(await deliver(entry(), keep, true)).toEqual({ unsure: 'Half way.' })
})

test("a proxy's page is no connection, for the upload and the send", async () => {
  const page = '<html><h1>502 Bad Gateway</h1></html>'
  net(reply(502, page))
  expect(await deliver(entry(), keep, true)).toEqual({ later: LOST })
  net(reply(502, page))
  expect(await deliver(entry({ files: [{ name: 'a.png', type: 'image/png', data: new ArrayBuffer(1), thumb: '' }] }), keep, true)).toEqual({ later: LOST })
})

test('a refusal says whether it can be tried again', async () => {
  const e = entry()
  net(reply(409, { code: 'modal_open', message: 'It asks.' }))
  expect(await deliver(e, keep, true)).toEqual({ later: 'It asks.', busy: true })
  expect(e.tried).toBeUndefined()
  net(reply(409, { code: 'foreign_draft', message: 'Other text.' }))
  expect(await deliver(entry(), keep, true)).toEqual({ failed: 'There is an unsent draft in the terminal.', code: 'foreign_draft' })
  net(reply(409, { code: 'clear_failed', message: 'It stays.', erased: 'Half a' }))
  expect(await deliver(entry({ force: true }), keep, true)).toEqual({ failed: 'It stays.', code: 'clear_failed', erased: 'Half a' })
  net(reply(410, { replacedBy: 'claude:2' }))
  expect(await deliver(entry(), keep, true)).toEqual({ moved: 'claude:2' })
})

test('files go up first, and only once', async () => {
  const data = new Uint8Array([1, 2]).buffer
  const e = entry({ files: [{ name: 'a.png', type: 'image/png', data, thumb: '' }] })
  net(reply(200, { id: 'u1', path: '/tmp/a.png' }), lost)
  expect(await deliver(e, keep, true)).toHaveProperty('later')
  expect(e.files[0]?.id).toBe('u1')
  net(reply(404, { code: 'operation_unknown' }), reply(200))
  expect(await deliver(e, keep)).toHaveProperty('sent')
  expect(calls).toEqual(['POST upload', 'POST send', 'GET op', 'POST send'])
})
