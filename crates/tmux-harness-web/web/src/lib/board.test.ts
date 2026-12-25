import { beforeEach, expect, test, vi } from 'vitest'
import { rowHeight, says } from './board'
import type { Session } from './types'

const session = (more: Partial<Session>) => ({ id: 'x:1', host: '', agent: 'claude', state: 'working', ...more }) as Session

test('an agent at work says its step as the conversation does', () => {
  expect(says(session({ step: { name: 'Bash', summary: 'Bash: Run the tests', startedAt: 5 }, lastSnippet: 'Bash: Run the tests' })))
    .toMatchObject({ lead: 'Run the tests', sort: 'command', since: 5 })
  expect(says(session({ step: { name: 'Read', summary: 'Read: /home/me/app/src/main.rs' } }))).toMatchObject({ lead: 'Read main.rs', text: '~/app/src' })
  expect(says(session({ step: { name: 'exec_command', summary: 'cargo test' } }))).toMatchObject({ lead: 'cargo test', text: undefined })
  // Between two steps, and from a daemon that sends none
  expect(says(session({ lastSnippet: 'You: Fix it' }))).toEqual({ text: 'On it: Fix it' })
  expect(says(session({ lastSnippet: 'Looking now.' }))).toEqual({ text: 'Looking now.' })
})

test('one that waits says the question and the command', () => {
  const dialog = { question: 'Proceed?', detail: ['cargo test', 'Run it'], options: [] }
  expect(says(session({ state: 'waiting', dialog, step: { name: 'Bash', summary: 'x' } }))).toEqual({ lead: 'Proceed?', code: 'cargo test\nRun it' })
})

test('one that is done says how its answer ends', () => {
  expect(says(session({ state: 'done', lastSnippet: 'The start', lastWords: 'The end.' }))).toEqual({ text: 'The end.' })
  expect(says(session({ state: 'error', lastSnippet: 'API Error' }))).toEqual({ text: 'API Error' })
})

test('rows share the room, within limits', () => {
  expect(rowHeight(600, 3, 18, 130, 230)).toBe(188)
  expect(rowHeight(600, 1, 18, 130, 230)).toBe(230)
  expect(rowHeight(600, 9, 18, 130, 230)).toBe(130)
})

beforeEach(() => {
  const kept = new Map<string, string>()
  vi.stubGlobal('localStorage', { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => kept.set(k, v) })
  vi.resetModules()
})

test('new is what ended since it was last looked at', async () => {
  const { seen } = await import('./seen.svelte')
  const now = Date.now() / 1000
  const old = session({ state: 'done', since: now - 100 })
  expect(seen.isNew(old)).toBe(false)
  const ended = session({ state: 'done', since: now + 10 })
  expect(seen.isNew(ended)).toBe(true)
  expect(seen.isNew(session({ state: 'working', since: now + 10 }))).toBe(false)
  seen.look(ended)
  expect(seen.isNew(ended)).toBe(false)
  expect(seen.isNew(session({ state: 'error', since: now + 20 }))).toBe(true)
  vi.resetModules()
  const { seen: again } = await import('./seen.svelte')
  expect(again.isNew(ended)).toBe(false)
})
