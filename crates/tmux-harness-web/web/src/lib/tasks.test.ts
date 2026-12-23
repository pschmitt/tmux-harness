import { describe, expect, it } from 'vitest'
import { duration, openable, ordered, recent, running, taskOf, taskPath } from './tasks'
import type { Session, Task, ToolItem } from './types'

const task = (id: string, more: Partial<Task> = {}): Task => ({ id, kind: 'shell', label: id, status: 'running', startedAt: 1000, ...more })
const step = (id: string, name: string, status: 'ok' | 'error' = 'ok') => ({ kind: 'tool_call', id, name, summary: '', status }) as ToolItem

describe('tasks', () => {
  it('puts what runs first and then the latest that ended', () => {
    const list = [task('old', { status: 'failed', endedAt: 2000 }), task('b', { startedAt: 3000 }), task('new', { status: 'completed', endedAt: 9000 }), task('a')]
    expect(ordered(list).map((t) => t.id)).toEqual(['a', 'b', 'new', 'old'])
    expect(running({ tasks: list })).toBe(2)
    expect(running({})).toBe(0)
    expect(recent(list, 9000 + 60_000)).toBe(true)
    expect(recent(list, 9000 + 600_000)).toBe(false)
  })
  it('says how long', () => {
    expect(duration(task('a'), 66_000)).toBe('1 min 5 s')
    expect(duration(task('a', { endedAt: 3000 }), 66_000)).toBe('2 s')
    expect(duration(task('a', { startedAt: 0 }), 66_000)).toBe('')
  })
  it('opens what a step started', () => {
    const session = { agent: 'claude', tasks: [task('t1', { stream: true }), task('t2'), task('t3', { kind: 'agent', transcript: 'x' })] } as Session
    expect(session.tasks!.map(openable)).toEqual([true, false, true])
    expect(taskOf(step('t1', 'Bash'), session)).toBe('t1')
    expect(taskOf(step('t2', 'Bash'), session)).toBeUndefined()
    expect(taskOf(step('t9', 'Bash'), session)).toBeUndefined()
    // Forgotten by the list, still found by the call
    expect(taskOf(step('t9', 'Agent'), session)).toBe('t9')
    expect(taskOf(step('t9', 'Agent', 'error'), session)).toBeUndefined()
    expect(taskOf(step('t9', 'Agent'), { ...session, agent: 'codex' })).toBeUndefined()
  })
  it('asks the host of the conversation', () => {
    expect(taskPath('build/claude:1', 'a/b', 'stream')).toBe('/h/build/v1/sessions/claude%3A1/tasks/a%2Fb/stream')
    expect(taskPath('claude:1', 't', 'items')).toBe('/v1/sessions/claude%3A1/tasks/t/items')
  })
})
