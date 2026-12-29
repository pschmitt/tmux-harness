import { describe, expect, it } from 'vitest'
import { BOLD, INVERSE, LogBuffer, UNDERLINE, diffFiles, eta, fileLine, parseAnsi, setting, status } from './panels'
import type { Panel } from './types'

describe('parseAnsi', () => {
  it('reads colours and styles, and drops other escapes', () => {
    expect(parseAnsi('\x1b[31m\x1b[44mred\x1b[39m\x1b[49m plain')).toEqual([
      { text: 'red', fg: 1, bg: 4, style: 0 },
      { text: ' plain', fg: undefined, bg: undefined, style: 0 },
    ])
    expect(parseAnsi('\x1b]8;;https://example.org\x1b\\link\x1b]8;;\x07 \x1b[2Kx\r')).toEqual([{ text: 'link x', style: 0 }])
    expect(parseAnsi('\x1b[1;4;7;92;103mx\x1b[0my')).toEqual([
      { text: 'x', fg: 10, bg: 11, style: BOLD | UNDERLINE | INVERSE },
      { text: 'y', fg: undefined, bg: undefined, style: 0 },
    ])
  })
  it('reads 256 and true colours in both spellings', () => {
    const fg = (s: string) => parseAnsi(`${s}x`)[0]!.fg
    expect(fg('\x1b[38;5;3m')).toBe(3)
    expect(fg('\x1b[38;5;208m')).toBe('#ff8700')
    expect(fg('\x1b[38:5:244m')).toBe('#808080')
    expect(fg('\x1b[38;2;1;2;3m')).toBe('#010203')
    expect(fg('\x1b[38:2::1:2:3m')).toBe('#010203')
    expect(parseAnsi('\x1b[38;2;1;2;3;1mx')[0]!.style).toBe(BOLD)
  })
  it('keeps markup as text', () => {
    expect(parseAnsi('<img src=x onerror=alert(1)>')[0]!.text).toBe('<img src=x onerror=alert(1)>')
    expect(parseAnsi('')).toEqual([])
  })
})

describe('LogBuffer', () => {
  const snapshot = (lines: string[]) => ({ type: 'snapshot' as const, lines, running: true, exitStatus: null })
  it('takes updates and status', () => {
    const log = new LogBuffer()
    expect(log.apply(snapshot(['a', 'b']))).toEqual({ drop: 0, changed: [0, 1], length: 2 })
    expect(log.apply({ type: 'update', count: 4, changes: [[1, 'B'], [3, 'd']] })).toEqual({ drop: 0, changed: [1, 3], length: 4 })
    expect(log.lines).toEqual(['a', 'B', '', 'd'])
    log.apply({ type: 'update', count: 1, changes: [] })
    expect(log.lines).toEqual(['a'])
    expect(log.apply({ type: 'status', running: false, exitStatus: 2 })).toBeUndefined()
    expect([log.running, log.exitStatus]).toEqual([false, 2])
  })
  it('sees a new snapshot that lost its front as lines dropped', () => {
    const log = new LogBuffer()
    const old = Array.from({ length: 100 }, (_, i) => `line ${i}`)
    log.apply(snapshot(old))
    const next = [...old.slice(30), 'new']
    expect(log.apply(snapshot(next))).toEqual({ drop: 30, changed: [70], length: 71 })
    expect(log.apply(snapshot(['other']))).toEqual({ drop: 0, changed: [0], length: 1 })
  })
})

describe('panels', () => {
  const panel = (more: Partial<Panel>): Panel => ({ paneId: '%1', title: 't', running: true, exitStatus: null, kind: 'log', ...more })
  it('knows how far one is', () => {
    expect(status(panel({}))).toBe('running')
    expect(status(panel({ running: false, exitStatus: 0 }))).toBe('done')
    expect(status(panel({ running: false }))).toBe('failed')
    expect(status(panel({ kind: 'diff' }))).toBe('none')
    expect(status(panel({ kind: 'progress', progress: { steps: [], current: null } }))).toBe('done')
    const progress = { current: 2, steps: [{ label: 'a', startedAt: 0, endedAt: 10 }, { label: 'b', startedAt: 10, endedAt: 30 }, { label: 'c', startedAt: 30 }, { label: 'd' }] }
    expect(eta(progress, 35)).toBe(25)
    expect(eta({ current: 0, steps: [{ label: 'a', startedAt: 0 }] }, 5)).toBeUndefined()
  })
  it('splits a diff into files', () => {
    const files = diffFiles('diff --git a/x b/x\nindex 1..2\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n--- not a header\ndiff --git a/n b/n\nnew file mode 100644\n@@ -0,0 +1 @@\n+n\n')
    expect(files.map((f) => [f.name, f.added, f.removed])).toEqual([['x', 1, 2], ['n', 1, 0]])
    expect(files[1]!.lines[0]).toBe('new file mode 100644')
    expect(diffFiles('(no changes)')).toEqual([])
  })
  it('takes the line off a path', () => {
    expect(fileLine('/a/x.rs:12', '/a/x.rs')).toBe(12)
    expect(fileLine('/a/x.rs:12:3', '/a/x.rs')).toBe(12)
    expect(fileLine('/a/x:12', '/a/x:12')).toBeUndefined()
  })
})

describe('setting', () => {
  const at = (columns: number, drawn = false) => setting(columns, drawn, 360, 13, 9.6, 0.6)
  it('keeps the size when the pane is narrow, and makes it smaller until it fits', () => {
    expect(at(0)).toEqual({ size: 13, wrap: false })
    expect(at(40)).toEqual({ size: 13, wrap: false })
    expect(at(53)).toEqual({ size: 11.3, wrap: false })
  })
  it('wraps what is too wide, but never what is drawn with lines', () => {
    expect(at(160)).toEqual({ size: 13, wrap: true })
    expect(at(160, true)).toEqual({ size: 9.6, wrap: false })
  })
})
