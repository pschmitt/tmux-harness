import { afterEach, expect, test, vi } from 'vitest'
import { ahead, before, join, keep, latest, seen } from './subagents'
import { merge } from './timeline'
import type { Item, Task } from './types'

const item = (n: number, text = '') => ({ id: `m${n}`, kind: 'assistant', text }) as unknown as Item
const range = (from: number, to: number) => Array.from({ length: to - from }, (_, i) => item(from + i))
const ids = (items: Item[]) => items.map((i) => i.id)

const asked: string[] = []
function answers(reply: (path: string) => { status?: number; body: unknown }) {
  asked.length = 0
  vi.stubGlobal('fetch', async (path: string) => {
    asked.push(path)
    const { status = 200, body } = reply(path)
    return new Response(JSON.stringify(body), { status })
  })
}
afterEach(() => vi.unstubAllGlobals())

test('news that go on from what is there keep what was read before', () => {
  const had = { items: range(5, 30), earlier: 5 }
  const all = join(had, { items: [...range(28, 30), item(30)], earlier: 28 }, merge)
  expect([ids(all.items)[0], all.items.length, all.earlier]).toEqual(['m5', 26, 5])
  // A gap: what is shown must not hide it
  const gap = { items: range(40, 60), earlier: 40 }
  expect(join(had, gap, merge)).toBe(gap)
  // They reach further back
  const more = { items: range(0, 30), earlier: 0 }
  expect(join(had, more, merge)).toBe(more)
})

test('the end is kept, and how much is before it', () => {
  keep('c1', 'a', { items: range(10, 110), earlier: 10 })
  expect([seen('c1', 'a')!.items.length, seen('c1', 'a')!.earlier, seen('c1', 'a')!.items[0]!.id]).toEqual([60, 50, 'm50'])
})

test('one request for all who ask, by the transcript where the daemon is older', async () => {
  answers((path) => (path.includes('/tasks/call1/') ? { status: 404, body: {} } : { body: { items: range(3, 5), nextCursor: 3 } }))
  const [one, two] = await Promise.all([latest('c2', 'call1', 'tr1'), latest('c2', 'call1', 'tr1')])
  expect(one).toBe(two)
  expect(one.earlier).toBe(3)
  expect(asked.map((path) => path.split('/tasks/')[1]!.split('/')[0])).toEqual(['call1', 'tr1'])
  await before('c2', 'tr1', one)
  expect(asked[2]).toContain('before=3&beforeId=m3')
})

test('those that run are read ahead, then the latest that ended, each once', async () => {
  answers(() => ({ body: { items: range(0, 2) } }))
  const task = (id: string, status: string, more = {}) => ({ id, kind: 'agent', label: id, status, startedAt: 1, stream: true, ...more }) as unknown as Task
  const tasks = [task('old', 'completed', { endedAt: 5 }), task('new', 'completed', { endedAt: 9 }), task('live', 'running'), task('sh', 'running', { kind: 'shell' }), task('closed', 'running', { stream: false })]
  await ahead('c3', tasks, new AbortController().signal)
  await ahead('c3', tasks, new AbortController().signal)
  expect(asked.map((path) => path.split('/tasks/')[1]!.split('/')[0])).toEqual(['live', 'new', 'old'])
})
