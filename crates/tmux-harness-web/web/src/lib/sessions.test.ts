import { expect, test } from 'vitest'
import { answers, grouped, verdicts } from './sessions.svelte'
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
  expect(grouped(all).map((g) => [g.part, g.sessions.map((s) => s.id).join('')])).toEqual([['waiting', 'f'], ['error', 'b'], ['working', 'e'], ['done', 'd'], ['idle', 'ac']])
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
test('the start page answers one question with one choice, and names the choice', () => {
  const question = (more = {}) => ({ question: 'Which one?', multiSelect: false, options: [{ key: 'a', label: 'SQLite', recommended: true, description: 'One file' }, { key: 'b', label: 'Postgres' }], ...more })
  const ask = (more: Partial<Dialog> = {}) => dialog({ detail: undefined, options: [], questions: [question()], ...more })
  expect(answers(ask())).toEqual([
    { key: 'a', label: 'SQLite', hint: 'Recommended. One file', action: 'answers', answers: [{ question: 0, options: ['a'] }] },
    { key: 'b', label: 'Postgres', hint: undefined, action: 'answers', answers: [{ question: 0, options: ['b'] }] },
  ])
  expect(answers(dialog()).map((a) => [a.label, a.action, a.sure])).toEqual([['Allow', 'option:1', true], ['Deny', 'option:3', false]])
  // The rest is answered in the conversation
  expect(answers(ask({ questions: [question(), question()] }))).toEqual([])
  expect(answers(ask({ questions: [question({ multiSelect: true })] }))).toEqual([])
  expect(answers(ask({ questions: [question({ options: [] })] }))).toEqual([])
  expect(answers(ask({ warning: 'Look twice.' }))).toEqual([])
  expect(answers(ask({ detail: ['More to read'] }))).toEqual([])
  expect(answers(dialog({ detail: ['rm -rf …'] }))).toEqual([])
  expect(answers(undefined)).toEqual([])
})

test('quick chats have a group of their own, unless they need you', () => {
  const quick = (id: string, state: State) => ({ ...session(id, state, 5), quick: true })
  const all = [quick('a', 'waiting'), quick('b', 'working'), quick('c', 'done'), session('d', 'working', 5), session('e', 'idle', 5)]
  expect(grouped(all).map((g) => [g.part, g.sessions.map((s) => s.id).join('')])).toEqual([['waiting', 'a'], ['working', 'd'], ['quick', 'bc'], ['idle', 'e']])
})
