import { expect, test } from 'vitest'
import { grouped, headline, verdicts } from './sessions.svelte'
import type { Dialog, Session, State } from './types'

const session = (id: string, state?: State, since = 0) => ({ id, state, since }) as Session
test('a pinned one leads its group', () => {
  const pinned = { ...session('p', 'done', 1), pinned: true }
  expect(grouped([session('new', 'done', 9), pinned])[0]!.sessions.map((s) => s.id)).toEqual(['p', 'new'])
})

test('what comes with a warning is not answered from the list', () => {
  expect(verdicts(dialog())).toHaveLength(2)
  expect(verdicts(dialog({ warning: 'Look twice.' }))).toEqual([])
})

const dialog = (more: Partial<Dialog> = {}): Dialog => ({
  id: 'd', question: 'Do you want to proceed?', detail: ['touch hello.txt'],
  options: [{ key: '1', label: 'Yes', selected: true }, { key: '2', label: "Yes, and don't ask again", selected: false }, { key: '3', label: 'No', selected: false }],
  ...more,
})

test('groups by state, what needs the user first', () => {
  const all = [session('a', 'idle'), session('b', 'error'), session('c'), session('d', 'done'), session('e', 'working'), session('f', 'waiting')]
  expect(grouped(all).map((g) => [g.state, g.sessions.map((s) => s.id).join('')])).toEqual([['waiting', 'f'], ['error', 'b'], ['working', 'e'], ['done', 'd'], ['idle', 'ac']])
})
test('the headline is what matters most, the rest is below', () => {
  const says = (...states: State[]) => { const { title, rest } = headline(states.map((s, n) => session(`${n}`, s))); return [title, rest] }
  expect(says('idle', 'waiting', 'working', 'waiting', 'idle')).toEqual(['2 need you', '1 working, 2 idle'])
  expect(says('waiting', 'error')).toEqual(['1 needs you', '1 failed'])
  expect(says('working')).toEqual(['1 working', ''])
  expect(says('done', 'idle')).toEqual(['All quiet', '1 done, 1 idle'])
  expect(says()).toEqual(['No agents', ''])
})
test('a new question goes below those that wait already, a finished one on top', () => {
  expect(grouped([session('new', 'waiting', 9), session('old', 'waiting', 5)])[0]!.sessions.map((s) => s.id)).toEqual(['old', 'new'])
  expect(grouped([session('old', 'done', 5), session('new', 'done', 9)])[0]!.sessions.map((s) => s.id)).toEqual(['new', 'old'])
})
test('allow and deny are the plain yes and no of the dialog', () => {
  expect(verdicts(dialog())).toEqual([{ label: 'Allow', action: 'option:1' }, { label: 'Deny', action: 'option:3' }])
})
test('no verdict on what the list does not show in full, or that is no yes or no', () => {
  expect(verdicts(undefined)).toEqual([])
  expect(verdicts(dialog({ detail: ['x'.repeat(241)] }))).toEqual([])
  expect(verdicts(dialog({ detail: [] }))).toEqual([])
  expect(verdicts(dialog({ detail: ['rm -rf …'] }))).toEqual([])
  expect(verdicts(dialog({ detail: Array(6).fill('x') }))).toEqual([])
  expect(verdicts(dialog({ questions: [{ question: 'Which?', multiSelect: false, options: [] }] }))).toEqual([])
  expect(verdicts(dialog({ options: [{ key: '1', label: 'Stop and wait', selected: true }, { key: '2', label: 'Switch to credits', selected: false }] }))).toEqual([])
})
