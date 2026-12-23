import { describe, expect, it } from 'vitest'
import { commandChoices, complete, detect, edit, fileChoices } from './completion'

/** `|` is the cursor. */
const at = (marked: string, agent = 'claude') => {
  const caret = marked.indexOf('|')
  const text = marked.slice(0, caret) + marked.slice(caret + 1)
  return { text, trigger: detect(text, caret, agent) }
}

describe('detect', () => {
  it('finds files at the start of a word only', () => {
    expect(at('see @src/lo|').trigger).toMatchObject({ kind: 'file', query: 'src/lo', start: 4 })
    expect(at('@|').trigger).toMatchObject({ kind: 'file', query: '' })
    expect(at('me@host|').trigger).toBeNull()
    expect(at('@src done|').trigger).toBeNull()
    expect(at('|@src').trigger).toBeNull()
  })
  it('offers commands at the start and skills further in', () => {
    expect(at('/com|').trigger).toMatchObject({ kind: 'command', query: 'com', skillsOnly: false })
    expect(at('  \n/|').trigger).toMatchObject({ skillsOnly: false })
    expect(at('please /rev|').trigger).toMatchObject({ kind: 'command', skillsOnly: true })
  })
  it('knows the dollar of Codex only', () => {
    expect(at('$ta|', 'codex').trigger).toMatchObject({ kind: 'command', query: 'ta', skillsOnly: true })
    expect(at('$HOME|').trigger).toBeNull()
  })
  it('takes the whole word as what is replaced', () => {
    expect(at('a @lo|gin.rs b').trigger).toMatchObject({ query: 'lo', start: 2, end: 11 })
  })
})

describe('edit', () => {
  const [file, dir] = fileChoices([{ path: 'src/login.rs', dir: false }, { path: 'src/', dir: true }])
  it('puts a file in with a blank after it', () => {
    const { text, trigger } = at('see @lo|')
    expect(edit(text, trigger!, file!)).toMatchObject({ text: 'see @src/login.rs ', caret: 18 })
  })
  it('reuses the blank that is there', () => {
    const { text, trigger } = at('@lo|x and more')
    expect(edit(text, trigger!, file!)).toMatchObject({ text: '@src/login.rs and more', caret: 14 })
  })
  it('keeps a directory open', () => {
    const { text, trigger } = at('@s|')
    const done = edit(text, trigger!, dir!)
    expect(done).toMatchObject({ text: '@src/', caret: 5 })
    expect(detect(done.text, done.caret, 'claude')).toMatchObject({ kind: 'file', query: 'src/' })
  })
  it('inserts what the agent understands', () => {
    const entries = [{ name: 'tidy', description: '', kind: 'skill' as const, insert: '$tidy' }]
    const { text, trigger } = at('/ti|', 'codex')
    expect(edit(text, trigger!, commandChoices(entries, false)[0]!).text).toBe('$tidy ')
  })
  it('tells a word that is complete', () => {
    const [compact] = commandChoices([{ name: 'compact', description: '', kind: 'builtin', insert: '/compact' }], false)
    const whole = at('/compact|')
    expect(complete(whole.text, whole.trigger!, compact!)).toBe(true)
    const part = at('/comp|')
    expect(complete(part.text, part.trigger!, compact!)).toBe(false)
  })
  it('leaves commands out where only skills can stand', () => {
    const entries = [
      { name: 'compact', description: '', kind: 'builtin' as const, insert: '/compact' },
      { name: 'tidy', description: '', kind: 'skill' as const, insert: '/tidy' },
    ]
    expect(commandChoices(entries, true).map((c) => c.label)).toEqual(['/tidy'])
  })
})
