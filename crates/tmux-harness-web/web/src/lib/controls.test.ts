import { describe, expect, it } from 'vitest'
import { busy, choices, contextPercent, isCurrent, modelName } from './controls'
import { level, meters, paceText, resetText } from './usage'

describe('controls', () => {
  it('offers what the daemon switches for each agent', () => {
    expect(choices('claude').modes.map((m) => m.id)).toContain('auto')
    expect(choices('codex').modes.map((m) => m.id)).not.toContain('auto')
    expect(choices('opencode')).toEqual({ model: true, modes: [] })
    expect(choices('agy')).toEqual({ model: false, modes: [] })
  })
  it('holds Claude back while it is busy, not Codex', () => {
    expect(busy('claude', 'working')).toBeTruthy()
    expect(busy('claude', 'done')).toBeUndefined()
    expect(busy('codex', 'working')).toBeUndefined()
  })
  it('names models shortly and knows aliases', () => {
    expect(modelName('claude-opus-5-5-20260101')).toBe('opus-5-5')
    expect(modelName('provider/some-model#high')).toBe('some-model')
    expect(isCurrent('claude-opus-5-5', 'opus')).toBe(true)
    expect(isCurrent('claude-opus-5-5', 'sonnet')).toBe(false)
    expect(isCurrent(undefined, 'opus')).toBe(false)
  })
  it('works out the context fill', () => {
    expect(contextPercent({ context: 50, window: 200 })).toBe(25)
    expect(contextPercent({ contextPercent: 61, context: 1, window: 200 })).toBe(61)
    expect(contextPercent({ context: 50 })).toBeUndefined()
  })
})

describe('usage', () => {
  it('has the week once', () => {
    const all = meters({ agentId: 'claude', primaryPercent: 12, secondaryPercent: 61, weeklyPercent: 61, pace: 11 })
    expect(all.map((m) => [m.short, m.percent, m.expected])).toEqual([['5h', 12, undefined], ['wk', 61, 50]])
  })
  it('keeps a second window that is no week', () => {
    expect(meters({ agentId: 'x', secondaryPercent: 3 }).map((m) => m.short)).toEqual(['2nd'])
  })
  it('reads resets and pace', () => {
    expect(resetText('7:53 PM')).toBe('7:53 PM')
    expect(resetText('2026-01-01T10:00:00Z', Date.parse('2026-01-01T09:00:00Z'))).toMatch(/\d\d/)
    expect(paceText(-10.2)).toBe('10 points to spare this week')
    expect(paceText(null)).toBeUndefined()
    expect([level(10), level(75), level(95)]).toEqual(['done', 'waiting', 'error'])
  })
})
