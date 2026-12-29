import { describe, expect, it } from 'vitest'
import type { ToolItem } from './types'
import { label, pictures, summary } from './work'

let n = 0
const call = (name: string, summary: string, input?: string, status: 'ok' | 'error' = 'ok'): ToolItem =>
  ({ kind: 'tool_call', id: `i${n++}`, name, summary: `${name}: ${summary}`, input, status })
const edit = (path: string, added = 0, removed = 0): ToolItem => ({ kind: 'diff', id: `i${n++}`, path, diff: '', status: 'ok', added, removed })
const thought: ToolItem = { kind: 'thinking', id: 't', text: 'Hm.\nSo.' }

describe('the line over the steps', () => {
  it('sums them up', () => {
    const ran = [call('Bash', 'List files'), call('Bash', 'Build', undefined, 'error'), thought]
    expect(summary(ran)).toEqual({ text: 'Ran 2 commands', sort: 'command', failed: 1, added: 0, removed: 0 })
    expect(summary([...ran, edit('/a/b.ts', 30, 4), edit('/a/b.ts', 7), edit('/a/c.ts')])).toMatchObject({
      text: 'Ran 2 commands, edited 2 files', sort: 'edit', added: 37, removed: 4,
    })
    expect(summary([call('Read', '/a/b'), call('Grep', 'x'), call('WebSearch', 'y')]).text).toBe('Read a file, searched once, looked on the web')
    expect(summary([call('mcp__plugin_hm_concord__start_work', 'x'), call('mcp__plugin_hm_concord__finish_work', 'y')]).text).toBe('Used Concord')
    expect(summary([call('Agent', 'a'), call('Agent', 'b')]).text).toBe('Started 2 agents')
  })

  it('tells a single step by what it was for', () => {
    expect(summary([thought, call('Bash', 'check the retries', '{"command": "tail log"}')]).text).toBe('Check the retries')
    expect(summary([call('Bash', 'tail log', '{"command": "tail log"}')]).text).toBe('Ran a command')
    expect(summary([edit('/a/b.ts')]).text).toBe('Edited a file')
    expect(summary([thought])).toMatchObject({ text: 'Thought', sort: 'thinking' })
  })
})

describe('a step', () => {
  it('has its purpose first and the command below', () => {
    expect(label(call('Bash', 'List files', '{"command": "ls -la\\npwd"}'))).toEqual({ title: 'List files', detail: 'ls -la' })
    // The stream cuts long inputs
    expect(label(call('Bash', 'List files', '{"command": "ls -la && echo \\"a'))).toEqual({ title: 'List files', detail: 'ls -la && echo "a' })
    expect(label(call('exec_command', 'ls -la', '{"cmd": "ls -la /tmp"}'))).toEqual({ title: 'ls -la /tmp', code: true })
    expect(label(call('Bash', 'List files'))).toEqual({ title: 'List files', detail: '' })
  })

  it('names files and tools', () => {
    expect(label(call('Read', '/home/me/src/app.ts'))).toEqual({ title: 'Read app.ts', detail: '~/src' })
    expect(label(call('Read', 'Cargo.toml'))).toEqual({ title: 'Read Cargo.toml', detail: '' })
    expect(label(edit('/home/me/src/app.ts'))).toEqual({ title: 'Edited app.ts', detail: '~/src' })
    expect(label({ kind: 'tool_call', id: 'x', name: 'mcp__plugin_hm_concord__start_work', summary: 'hm/concord/start_work', status: 'ok' })).toMatchObject({ title: 'Start work', detail: 'Concord' })
    expect(label(call('Grep', 'needle'))).toEqual({ title: 'Needle', detail: 'Grep' })
  })
})

describe('the images of the steps', () => {
  const having = (step: ToolItem, ...ids: string[]) => ({ ...step, images: ids.map((id) => ({ id, url: `/v1/images/${id}` })) }) as ToolItem

  it('are those the agent looked at or sent, each once', () => {
    const steps = [
      having(call('Bash', 'List files'), 'listed'), having(call('Read', '/a.png'), 'a'), thought, call('Read', '/b.txt'),
      having(call('SendUserFile', 'x', '{\n  "caption": "Two \\"new\\" ones",\n  "files": ["/a.png", "/c.p'), 'a', 'c'),
      having(call('AskUserQuestion', 'x'), 'c'), having(call('mcp__plugin_hm_browser-daemon__browser_take_screenshot', 'x'), 'd'),
    ]
    expect(pictures(steps).map((p) => [p.caption, p.images.map((i) => i.id)])).toEqual([['', ['a']], ['Two "new" ones', ['c']], ['', ['d']]])
  })
})
