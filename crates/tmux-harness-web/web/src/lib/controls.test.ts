import { describe, expect, it } from 'vitest'
import { busy, choices, contextPercent, effortName, effortNow, efforts, isCurrent, defaultOption, modelName, modelNow, modelOption, stageAfter, type Stage } from './controls'
import { accounts, bars, level, meters, paceText, resetText } from './usage'

describe('controls', () => {
  it('offers what the daemon switches for each agent', () => {
    expect(choices('claude').modes.map((m) => m.id)).toContain('auto')
    expect(choices('codex').modes.map((m) => m.id)).not.toContain('auto')
    for (const agent of ['claude', 'codex', 'opencode', 'agy']) expect(choices(agent)).toMatchObject({ model: true, effort: true })
    expect(choices('agy').modes).toEqual([])
    expect(choices('other')).toEqual({ model: false, effort: false, modes: [] })
  })
  it('holds a mode back while Claude works, not a model or effort', () => {
    expect(busy('claude', 'working', 'mode')).toBeTruthy()
    for (const what of ['model', 'effort']) {
      expect(busy('claude', 'working', what)).toBeUndefined()
      expect(busy('claude', 'waiting', what)).toBeTruthy()
      expect(busy('claude', 'error', what)).toBeTruthy()
    }
    expect(busy('claude', 'done', 'mode')).toBeUndefined()
    expect(busy('codex', 'working', 'mode')).toBeUndefined()
    expect(busy('agy', 'working', 'effort')).toBeUndefined()
    expect(busy('agy', 'waiting', 'effort')).toBeTruthy()
  })
  it('gives a switch a whole turn of its own to be reported', () => {
    const run = (...states: string[]) => states.reduce<Stage | undefined>(stageAfter, undefined)
    expect(run('done', 'done')).toBe('rest')
    expect(run('done', 'working', 'waiting', 'working')).toBe('turn')
    expect(run('done', 'working', 'done')).toBe('over')
    // The turn that it came in does not count
    expect(run('working', 'waiting', 'working')).toBe('busy')
    expect(run('working', 'done')).toBe('rest')
    expect(run('working', 'idle', 'working', 'idle')).toBe('over')
  })
  it('finds the efforts of the current model', () => {
    const list = [
      { id: 'opus', label: '', resolved: 'claude-opus-9', efforts: ['low', 'max'] },
      { id: 'claude-opus-8', label: '', efforts: ['high'] },
      { id: 'haiku', label: '' },
      { id: 'p/some-model', label: '', efforts: ['default', 'low'] },
      { id: 'g-neon-low', label: '', efforts: ['low', 'high'] },
    ]
    expect(efforts(list, 'claude-opus-9[1m]')).toEqual(['low', 'max'])
    expect(efforts(list, 'claude-opus-8')).toEqual(['high'])
    expect(efforts(list, 'claude-opus-7')).toEqual(['low', 'max'])
    expect(efforts(list, 'claude-haiku-9')).toEqual([])
    expect(efforts(list, 'p/some-model#low')).toEqual(['default', 'low'])
    expect(efforts(list, 'some-model')).toEqual(['default', 'low'])
    expect(efforts(list, 'g-neon-low')).toEqual(['low', 'high'])
    expect(efforts(list, 'unknown')).toEqual([])
    expect(efforts(list, undefined)).toEqual([])
    expect(effortNow({ agent: 'opencode' })).toBe('default')
    expect(effortNow({ agent: 'claude' })).toBeUndefined()
  })
  it('names models as people do', () => {
    const named = {
      'claude-opus-5-5-20260101': 'Opus 5.5', 'claude-opus-5-6[1m]': 'Opus 5.6 (1M)', 'claude-sonnet-5': 'Sonnet 5', opus: 'Opus',
      'gpt-6.3-astra': 'GPT-6.3 Astra', 'provider/some-model#high': 'Some Model', 'qwen3.8-27b': 'Qwen3.8 27B', 'gemini-4-neon': 'Gemini 4 Neon',
    }
    for (const [id, name] of Object.entries(named)) expect(modelName(id)).toBe(name)
    expect(modelName('gemini-4-neon-xhigh', 'xhigh')).toBe('Gemini 4 Neon')
    expect(modelName('some-max', 'high')).toBe('Some Max')
    expect(effortName('xhigh')).toBe('Extra high')
    expect(modelOption({ id: 'gemini-4-neon-xhigh', label: 'Gemini Neon (XHigh)' })).toBe('Gemini 4 Neon (extra high)')
    expect(modelOption({ id: 'opus', label: 'Opus 5.6' })).toBe('Opus 5.6')
  })
  it('names the default model', () => {
    const models = [{ id: 'opus', label: 'Opus 5.6', resolved: 'claude-opus-5-6' }, { id: 'gemini-4-hydrogen-medium', label: 'Gemini Hydrogen (Medium)' }, { id: 'subscriptions/gpt-6.1-terra', label: 'subscriptions/gpt-6.1-terra' }]
    const says = (defaultModel?: string) => defaultOption({ models, defaultModel })
    expect(says('opus')).toBe('Default (Opus 5.6)')
    expect(says('claude-opus-5-6')).toBe('Default (Opus 5.6)')
    expect(says('claude-sonnet-5-6')).toBe('Default (Sonnet 5.6)')
    expect(says('gemini-4-hydrogen-medium')).toBe('Default (Gemini 4 Hydrogen, medium)')
    expect(says('subscriptions/gpt-6.1-terra')).toBe('Default (GPT-6.1 Terra)')
    expect(says()).toBe('Default')
  })
  it('knows aliases', () => {
    expect(isCurrent('claude-opus-5-5', 'opus')).toBe(true)
    expect(isCurrent('claude-opus-5-5', 'sonnet')).toBe(false)
    expect(isCurrent(undefined, 'opus')).toBe(false)
  })
  it('has one model in use, and an alias only where it stands for that', () => {
    const list = [
      { id: 'opus', label: 'Opus 5.6', resolved: 'claude-opus-5-6' },
      { id: 'opus[1m]', label: 'Opus 5.6 (1M)', resolved: 'claude-opus-5-6[1m]' },
      { id: 'claude-opus-5-5', label: 'Opus 5.5', resolved: 'claude-opus-5-5' },
    ]
    expect(modelNow(list, 'claude-opus-5-5')?.id).toBe('claude-opus-5-5')
    expect(modelNow(list, 'claude-opus-5-6')?.id).toBe('opus')
    expect(modelNow(list, 'claude-opus-5-6[1m]')?.id).toBe('opus[1m]')
    expect(modelNow(list, 'claude-opus-4-1')).toBeUndefined()
    expect(modelNow([{ id: 'opus', label: 'Opus' }], 'claude-opus-4-1')?.id).toBe('opus')
    expect(modelNow(list, undefined)).toBeUndefined()
  })
  it('works out the context fill', () => {
    expect(contextPercent({ context: 50, window: 200 })).toBe(25)
    expect(contextPercent({ contextPercent: 61, context: 1, window: 200 })).toBe(61)
    expect(contextPercent({ context: 50 })).toBeUndefined()
  })
})

describe('usage', () => {
  it('has an account once, however many computers use it', () => {
    const on = (host: string, agentId: string, more: object) => ({ host, usage: { agentId, ...more } })
    const found = accounts([
      on('a', 'claude', { primaryPercent: 4, weeklyPercent: 9, weeklyResetAt: '2027-01-01T13:00:00Z' }),
      on('a', 'agy', { primaryPercent: 0, weeklyPercent: 0, weeklyResetAt: '2026-12-29T09:54:30Z' }),
      on('b', 'claude', { primaryPercent: 5, weeklyPercent: 10, weeklyResetAt: '2027-01-01T13:00:40Z' }),
      on('b', 'agy', { weeklyPercent: 0 }),
      // Read before the week began anew, and somebody else's
      on('c', 'claude', { primaryPercent: 5, weeklyPercent: 80, weeklyResetAt: '2026-12-25T13:00:00Z' }),
      on('d', 'claude', { primaryPercent: 5, weeklyPercent: 10, weeklyResetAt: '2026-12-30T08:00:00Z' }),
    ])
    expect(found.map((f) => [f.best.host, f.best.usage.agentId, f.all.map((o) => o.host).join('')])).toEqual([['b', 'claude', 'abc'], ['a', 'agy', 'ab'], ['d', 'claude', 'd']])
  })

  it('has the week once', () => {
    const all = meters({ agentId: 'claude', primaryPercent: 12, secondaryPercent: 61, weeklyPercent: 61, pace: 11 })
    expect(all.map((m) => [m.short, m.percent, m.expected])).toEqual([['5h', 12, undefined], ['wk', 61, 50]])
  })
  it('keeps a second window that is no week', () => {
    expect(meters({ agentId: 'x', secondaryPercent: 3 }).map((m) => m.short)).toEqual(['2nd'])
  })
  it('draws the bars of a style, and those there are when one is missing', () => {
    const u = { agentId: 'claude', primaryPercent: 40, weeklyPercent: 95, pace: -4.4 }
    expect(bars(u, 'session').map((b) => b.text)).toEqual(['40%'])
    expect(bars(u, 'both').map((b) => [b.percent, b.state])).toEqual([[40, 'done'], [95, 'error']])
    expect(bars(u, 'pace')).toMatchObject([{ percent: 95, state: 'done', text: '−4', says: '95%, 4 points to spare this week' }])
    expect(bars({ ...u, pace: 12 }, 'pace')).toMatchObject([{ state: 'error', text: '+12' }])
    expect(bars({ ...u, pace: null }, 'pace')).toMatchObject([{ percent: 95, text: '95%' }])
    const week = { agentId: 'x', weeklyPercent: 20 }
    expect(bars(week, 'both').length).toBe(1)
    expect(bars(week, 'session')).toMatchObject([{ percent: 20 }])
    expect(bars({ agentId: 'x', primaryPercent: 7 }, 'pace')).toMatchObject([{ percent: 7 }])
  })

  it('reads resets and pace', () => {
    expect(resetText('7:53 PM')).toBe('7:53 PM')
    expect(resetText('2026-01-01T10:00:00Z', Date.parse('2026-01-01T09:00:00Z'))).toMatch(/\d\d/)
    expect(paceText(-10.2)).toBe('10 points to spare this week')
    expect(paceText(null)).toBeUndefined()
    expect([level(10), level(75), level(95)]).toEqual(['done', 'working', 'error'])
  })
})
