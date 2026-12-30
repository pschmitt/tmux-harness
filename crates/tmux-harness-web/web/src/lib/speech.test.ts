import { describe, expect, it } from 'vitest'
import { fit, gapAt, languagesOf, namesOf, onPhone, placeOf, typed, withNames } from './speech'

describe('voice input', () => {
  it('puts words at the caret, with the spaces they need', () => {
    const at = (text: string, from: number, to = from) => {
      const gap = gapAt(text, [from, to])
      return gap.before + fit(gap, ' run the tests ') + gap.after
    }
    expect(at('', 0)).toBe('run the tests')
    expect(at('Please', 6)).toBe('Please run the tests')
    expect(at('Please ', 7)).toBe('Please run the tests')
    expect(at('Please now', 7)).toBe('Please run the tests now')
    expect(at('Please.', 6)).toBe('Please run the tests.')
    expect(at('Please skip them', 7, 11)).toBe('Please run the tests them')
    expect(at('a\nb', 2)).toBe('a\nrun the tests b')
    expect(fit({ before: 'a', after: '' }, '  ')).toBe('')
  })
  it('knows what was typed meanwhile', () => {
    expect(typed('ab', 'axb')).toBe('x')
    expect(typed('aa', 'aaa')).toBe('a')
    expect(typed('', 'x')).toBe('x')
    expect(typed('abc', 'ac')).toBe('')
  })
  it('takes the languages of the browser and of the place', () => {
    expect(languagesOf(['en-DE'])).toEqual(['en-DE', 'de-DE'])
    expect(languagesOf(['en-US', 'de-DE', 'en'])).toEqual(['en-US', 'de-DE'])
    expect(languagesOf(['de-DE', 'de'])).toEqual(['de-DE'])
    expect(languagesOf(['en', '?'])).toEqual(['en'])
  })
  it('knows what is on the phone itself', () => {
    const android = { works: true, there: ['en-US'], coming: ['fr-FR'], can: ['de-DE', 'de-AT'] }
    const own = { name: 'Nano', there: ['de-DE'], coming: [], can: ['it-IT'] }
    expect(placeOf(android, 'en-DE', true)).toEqual({ state: 'there', by: 'Android', own: false, get: 'en-US' })
    expect(placeOf(android, 'de-AT', true)).toMatchObject({ state: 'can', get: 'de-AT' })
    expect(placeOf(android, 'fr-CA', true).state).toBe('coming')
    expect(placeOf(android, 'ja-JP', true).state).toBe('none')
    expect(placeOf({ ...android, own }, 'de-AT', true)).toEqual({ state: 'there', by: 'Nano', own: true, get: 'de-DE' })
    expect(placeOf({ ...android, own }, 'de-AT', false).state).toBe('can')
    expect(placeOf({ ...android, own }, 'it-IT', true)).toMatchObject({ state: 'can', own: true })
    const none = { works: false, there: [], coming: [], can: [] }
    expect([onPhone(none), onPhone(android), onPhone({ ...none, own }), onPhone({ ...none, own: { ...none, name: 'Nano' } })]).toEqual([false, true, true, false])
  })
  it('gives a recognizer short names, each once', () => {
    expect(namesOf(['login.rs', undefined, ' LOGIN.rs', 'x', '1234', 'a'.repeat(50), 'Kanidm'])).toEqual(['login.rs', 'Kanidm'])
    expect(namesOf(Array.from({ length: 99 }, (_, i) => `name-${i}`))).toHaveLength(40)
  })
  it('writes names as they are written', () => {
    const names = ['tmux-harness', 'HarnessShell.kt', 'login', 'web ui']
    expect(withNames('deploy tmux harness, then', names)).toBe('deploy tmux-harness, then')
    expect(withNames('Tmux  harness', names)).toBe('tmux-harness')
    expect(withNames('open harness shell dot kt.', names)).toBe('open HarnessShell.kt.')
    expect(withNames('in tmux, harness it', names)).toBe('in tmux, harness it')
    expect(withNames('log in to the web ui', names)).toBe('log in to the web ui')
    expect(withNames('nothing', [])).toBe('nothing')
  })
})
