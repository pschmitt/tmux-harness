import { describe, expect, it } from 'vitest'
import { parse, USUAL, way } from './extrakeys'

const one = (key: unknown) => parse([[key]]).rows[0]![0]!

describe('the keys below a terminal', () => {
  it('reads what TermuxPP reads', () => {
    expect(parse(USUAL).rows.map((r) => r.map((k) => k!.label))).toEqual([['Esc', '/', '-', 'Home', 'Up', 'End', 'PgUp'], ['Tab', 'Ctrl', 'Alt', 'Left', 'Down', 'Right', 'PgDn']])
    const pipe = one({ key: '|', 'double-tap': '/', menu: ['~', { key: 'BACKSLASH', default: true }] })
    expect(pipe).toMatchObject({ label: '|', keys: ['|'], doubleTap: { keys: ['/'] }, menu: [{ keys: ['~'] }, { keys: ['\\'] }], first: 1 })
    expect(one({ key: 'CTRL', hold: 'SHIFT', 'hold-display': '⇧' }).hold).toEqual({ label: '⇧', keys: ['SHIFT'] })
    expect(one({ key: 'HOME', hold: { action: 'open-palette' } }).hold!.action).toBe('open-palette')
    expect(one({ macro: 'CTRL c', display: '^C' })).toMatchObject({ label: '^C', keys: ['CTRL', 'c'] })
    expect(one('PASTE').action).toBe('paste')
    expect(one({ key: 'UP', popup: 'PGUP', 'hint-mode': 'auto' }).hint).toBe('PgUp')
  })
  it('leaves out what the page cannot do', () => {
    const { rows, skipped } = parse({ keys: [['ESC', '', { command: 'ls' }, { key: 'TAB', hold: { action: 'open-shortcuts' } }]] })
    expect(rows[0]!.map((k) => k?.label)).toEqual(['Esc', undefined, undefined, 'Tab'])
    expect(rows[0]![3]!.hold).toBeUndefined()
    expect(skipped).toEqual(['command', 'open-shortcuts'])
  })
  it('says what is wrong', () => {
    expect(() => parse('ESC')).toThrow('a list of rows')
    expect(() => parse([['ESC'], 'TAB'])).toThrow('Row 2')
    expect(() => parse([['ESC', { display: 'x' }]])).toThrow('Row 1, key 2')
    expect(() => parse([[]])).toThrow('no keys')
  })
  it('tells flings of a key from swipes along the row', () => {
    const layout = parse({ keys: [[{ key: 'LEFT', 'fling-left': 'HOME', popup: 'PGUP' }]], swipe: { left: { action: 'next-tmux-window' }, right: { action: 'previous-tmux-window' } } })
    const key = layout.rows[0]![0]!
    const label = (dx: number, dy: number) => { const w = way(dx, dy, key, layout); return typeof w === 'object' ? w.label : w }
    expect([label(5, -9), label(-30, 4), label(3, -25), label(0, 30), label(30, 0), label(80, 5)]).toEqual([undefined, 'Home', 'PgUp', 'none', 'none', 'Previous window'])
  })
})
