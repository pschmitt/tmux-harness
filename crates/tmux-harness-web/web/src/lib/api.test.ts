import { afterEach, expect, test, vi } from 'vitest'
import { ApiError, Down, Unreachable, away, call } from './api'
import { unwanted } from './attachment'

const PAGE = '<html>\r\n<head><title>502 Bad Gateway</title></head>\r\n<body>nginx</body></html>'
const answer = (status: number, body: string) => vi.stubGlobal('fetch', async () => new Response(body, { status }))
const failed = () => call('GET', '/x').then(() => undefined, (error) => error)
afterEach(() => vi.unstubAllGlobals())

test("a proxy's page is a server that is down, and is not shown", async () => {
  for (const [status, body] of [[502, PAGE], [503, ''], [504, `\n${PAGE}`]] as const) {
    answer(status, body)
    const error = await failed()
    expect(error).toBeInstanceOf(Down)
    expect(error.message).not.toContain('<')
    expect(away(error)).toBe(true)
  }
})

test("the daemon's own words are an answer", async () => {
  answer(502, 'could not start it')
  expect(await failed()).toMatchObject({ status: 502, message: 'could not start it' })
  answer(502, '{"code":"daemon_unreachable","message":"tmux-harnessd does not answer"}')
  const error = await failed()
  expect(error).toBeInstanceOf(ApiError)
  expect(away(error)).toBe(true)
  answer(404, '')
  expect(away(await failed())).toBe(false)
  expect(away(new Unreachable())).toBe(true)
})

test('only a refused file holds a prompt up', () => {
  expect([400, 413, 415].map(unwanted)).toEqual([true, true, true])
  expect([0, 401, 404, 408, 500, 502, 503, 504].some(unwanted)).toBe(false)
})
