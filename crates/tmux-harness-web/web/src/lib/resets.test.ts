import { describe, expect, it } from 'vitest'
import { changedText, facts, kinds, outcomeText, room, savedText } from './resets'
import type { SavedResets } from './types'

const end = '2027-01-10T12:00:00Z'
const codex: SavedResets = {
  available: 3,
  list: [
    { id: 'a', title: 'Usage reset', left: 1, expiresAt: end },
    { id: 'b', title: 'Usage reset', left: 1, expiresAt: '2027-02-01T12:00:00Z' },
    { id: 'c', title: 'Weekly reset', left: 1, usable: false, whyNot: 'Not yet' },
  ],
}

describe('saved resets', () => {
  it('says how many and until when, as far as it is known', () => {
    expect(savedText({ available: 2 })).toBe('2 saved resets')
    expect(savedText(codex)).toMatch(/^3 saved resets, the first until .*10/)
    expect(savedText({ available: 1, list: codex.list!.slice(0, 1) })).toMatch(/^1 saved reset, until /)
  })
  it('puts those together that differ only in their end', () => {
    expect(kinds(codex).map((k) => [k.id, k.left])).toEqual([['a', 2], ['c', 1]])
    expect(kinds({ available: 2 })).toEqual([])
  })
  it('does not guess what one refills', () => {
    const of = (what: string, ...given: Parameters<typeof facts>) => facts(...given).find((f) => f.what === what)?.value
    expect(of('Refills', { available: 1 }, undefined)).toContain('does not say')
    expect(of('Left after it', { available: 1 }, undefined)).toBe('None')
    const kind = { id: 'x', left: 1, refills: ['5 hours'], keeps: ['week'] }
    expect(of('Refills', codex, kind)).toBe('5 hours')
    expect(of('Stays as it is', codex, kind)).toBe('week')
    expect(of('Left after it', codex, kind)).toBe('2')
  })
  it('warns while there is room', () => {
    expect(room({ agentId: 'codex', primaryPercent: 40, weeklyPercent: 61 })).toContain('61%')
    expect(room({ agentId: 'codex', primaryPercent: 100, weeklyPercent: 61 })).toBeUndefined()
    expect(room({ agentId: 'codex' })).toBeUndefined()
  })
  it('says what became of it', () => {
    expect(outcomeText('reset', 'Codex', 1)).toBe('Codex’s limits were reset, 1 saved reset left')
    expect(outcomeText('reset', 'Codex', 0)).toContain('the last saved reset')
    expect(outcomeText('nothingToReset', 'Codex')).toContain('No reset was used')
  })

  it('claims that none was used only when every try was answered', () => {
    expect(changedText(false)).toContain('None was used')
    expect(changedText(true)).not.toContain('None was used')
  })
})
