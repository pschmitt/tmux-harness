import { describe, expect, it } from 'vitest'
import { answerStart, compaction, ago, blocks, brief, command, outcome, merge, samePrompt, shortPath, lasting, matches, sender } from './timeline'
import type { Item } from './types'

const user = (id: string, text = id): Item => ({ kind: 'user', id, text })
const tool = (id: string, status: 'running' | 'ok' | 'error' = 'ok'): Item =>
  ({ kind: 'tool_call', id, name: 'Bash', summary: 'ls', status })

describe('timeline', () => {
  it('changes items in place and appends new ones', () => {
    const before = [user('a'), tool('b', 'running')]
    const after = merge(before, [tool('b'), user('c')])
    expect(after.map((i) => i.id)).toEqual(['a', 'b', 'c'])
    expect(after[1]).toMatchObject({ status: 'ok' })
    expect(before[1]).toMatchObject({ status: 'running' })
  })

  it('groups the work between messages and drops empty thoughts', () => {
    const items = [user('a'), tool('b'), { kind: 'thinking', id: 't', text: ' ' } as Item, tool('c', 'error'), user('d')]
    const list = blocks(items)
    expect(list.map((b) => b.type)).toEqual(['item', 'work', 'item'])
    const work = list[1]!
    expect(work.type === 'work' && work.items.map((i) => i.id)).toEqual(['b', 'c'])
  })

  it('keeps notices together and trouble apart', () => {
    const note = (id: string, status?: string): Item => ({ kind: 'system', id, text: id, status })
    const list = blocks([note('a'), note('b', 'completed'), note('c', 'failed'), note('d', 'compacted'), user('u')])
    expect(list.map((b) => [b.type, b.id])).toEqual([['notes', 'a'], ['item', 'c'], ['notes', 'd'], ['item', 'u']])
  })

  it('says what a background task was, and how it ended unless well', () => {
    const task = (text: string, status?: string) => outcome({ kind: 'system', id: 'a', text, status })
    expect(task('Background command "Run the tests" completed (exit code 0)', 'ok')).toEqual({ title: 'Run the tests', how: '' })
    expect(task('Background command "echo "a" b" failed with exit code 1', 'failed')).toEqual({ title: 'echo "a" b', how: 'failed with exit code 1' })
    expect(task('Background task stopped', 'stopped')).toEqual({ title: 'Background task stopped', how: '' })
    expect(task('Agent "Survey" is working again: another agent (a1) sent it a message', 'running')).toEqual({ title: 'Survey', how: 'working again' })
    expect(task('Conversation compacted', 'compacted')).toBeUndefined()
    expect(task('Overloaded', 'error')).toBeUndefined()
  })

  it('finds where the last answer begins that nobody has seen the end of', () => {
    const says = (id: string): Item => ({ kind: 'assistant', id, markdown: id })
    const list = blocks([user('u'), says('a'), user('v'), says('b'), says('c')])
    expect(answerStart(list)).toBe('b')
    expect(answerStart(list, 'b')).toBe('c')
    expect(answerStart(list, 'c')).toBeUndefined()
    expect(answerStart(blocks([says('a'), user('u')]))).toBeUndefined()
  })

  it('says what a compaction was', () => {
    const said = (text: string, status = 'compacted') => compaction({ kind: 'system', id: 'a', text, status })
    expect(said('Conversation compacted · auto · 444k tokens')).toEqual({ title: 'Conversation compacted', how: 'from 444k tokens' })
    expect(said('Conversation compacted · manual · 90k tokens')?.how).toBe('manual, from 90k tokens')
    expect(said('Conversation compacted')).toEqual({ title: 'Conversation compacted', how: '' })
    expect(said('Conversation compacted', 'notice')).toBeUndefined()
  })

  it('says a tool and its command once', () => {
    expect(brief('Bash', 'Bash: List files')).toBe('List files')
    expect(brief('mcp__plugin_hm_search__web__query', 'search/web/query: tempfile')).toBe('tempfile')
    expect(brief('view_file', 'view_file')).toBe('')
    expect(brief('Read', 'note: not the tool')).toBe('note: not the tool')
    expect(command('Bash', '{"command": "ls\\necho", "description": "List"}')).toBe('ls\necho')
    expect(command('exec_command', '{"cmd": "ls"}')).toBe('ls')
    expect(command('shell', '{"command": ["bash", "-lc", "ls -a"]}')).toBe('ls -a')
    expect(command('run_command', '{"CommandLine": "ls"}')).toBe('ls')
    expect(command('Bash', '{"command": "cut')).toBe('{"command": "cut')
    expect(command('Read', '{"command": "x"}')).toBe('{"command": "x"}')
  })

  it('formats', () => {
    expect(samePrompt('a  b\n', 'a b')).toBe(true)
    expect(ago(0, 7200)).toBe('2 h')
    expect(shortPath('/home/me/src')).toBe('~/src')
    expect(shortPath('/homework/x')).toBe('/homework/x')
  })
})

it('the palette finds words in any order and prefers their starts', () => {
  expect(matches('Fix login test', 'test fix')).toBeDefined()
  expect(matches('Fix login test', 'deploy')).toBeUndefined()
  expect(matches('New conversation', 'new')!).toBeLessThan(matches('Renew certificate', 'new')!)
})

it('a running time reads naturally', () => {
  expect([5, 134, 3720].map(lasting)).toEqual(['5 s', '2 min 14 s', '1 h 2 min'])
})

it('a message of another session names who sent it', () => {
  expect(sender({ status: 'peer', text: 'Message from helper: Is it free?\nI wait: now.' })).toEqual({ name: 'helper', text: 'Is it free?\nI wait: now.' })
  expect(sender({ status: 'notice', text: 'Message from helper: x' })).toBeUndefined()
})
