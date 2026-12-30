import { describe, expect, it, vi } from 'vitest'
import { Native, type Line, type Shares } from './native.svelte'

vi.stubGlobal('document', {
  body: {},
  querySelectorAll: () => [
    { media: '(prefers-color-scheme: dark)', content: '#1b2029' },
    { media: '(prefers-color-scheme: light)', content: '#e6ebf3' },
  ],
  getElementsByTagName: () => [],
})
vi.stubGlobal('matchMedia', (query: string) => ({ matches: query.includes('light'), addEventListener: () => {} }))
vi.stubGlobal('MutationObserver', class { observe() {} })

function app() {
  const said: { type: string }[] = []
  const line: Line = { postMessage: (text) => void said.push(JSON.parse(text)), onmessage: null }
  const shares: Shares = { waiting: false, files: [], text: '', to: '', drop: vi.fn(() => { shares.waiting = false }) }
  const native = new Native(line)
  const tell = async (data: unknown) => {
    line.onmessage!({ data: data instanceof ArrayBuffer ? data : JSON.stringify(data) })
    await new Promise((done) => setTimeout(done))
  }
  return { native, said, shares, tell }
}

const ask = (...languages: string[]) => ({ languages, local: false, names: [], anywhere: false, own: true, quiet: true, headset: true })
const hearing = () => ({ ready: vi.fn(), words: vi.fn(), language: vi.fn(), level: vi.fn(), ended: vi.fn() })

describe('the line to the Android app', () => {
  it('is silent in a browser', () => {
    const native = new Native()
    expect(native.on).toBe(false)
    native.start({ waiting: false, files: [], text: '', to: '', drop: () => {} })
    native.edge(true)
    native.quotable(true)
    native.look()
  })
  it('says that the page is there before all else', () => {
    const { native, said, shares } = app()
    native.edge(true)
    expect(said).toEqual([])
    native.start(shares)
    expect(said).toEqual([{ type: 'ready', draws: true }, { type: 'look', color: '#e6ebf3' }, { type: 'edge', on: true }, { type: 'waiting', prompts: 0 }])
    native.accent = () => '#1f62a8'
    native.look()
    expect(said.at(-1)).toEqual({ type: 'look', color: '#e6ebf3', act: '#1f62a8' })
  })
  it('says once that there is something to look at, after it is painted', () => {
    const frames: (() => void)[] = []
    vi.stubGlobal('requestAnimationFrame', (frame: () => void) => frames.push(frame))
    const { native, said, shares } = app()
    // The views are there before the page has started
    native.drawn()
    native.start(shares)
    native.drawn()
    frames.shift()!()
    expect(said.some((s) => s.type === 'drawn')).toBe(false)
    frames.shift()!()
    expect(said.filter((s) => s.type === 'drawn')).toHaveLength(1)
    expect(frames).toEqual([])
  })
  it('says whether something would be lost with it', async () => {
    const { native, said, shares, tell } = app()
    native.start(shares)
    await tell({ type: 'busy' })
    expect(said.at(-1)).toEqual({ type: 'busy', on: false })
    native.busy = () => true
    await tell({ type: 'busy' })
    expect(said.at(-1)).toEqual({ type: 'busy', on: true })
    native.busy = () => false
    native.listen(ask('en'), hearing())
    await tell({ type: 'busy' })
    expect(said.at(-1)).toEqual({ type: 'busy', on: true })
  })
  it('gives images to the prompt that has the focus, without a word to the dialog for shares', async () => {
    const { native, said, shares, tell } = app()
    native.takes('claude:1')
    expect(said).toEqual([])
    native.start(shares)
    expect(said).toContainEqual({ type: 'takes', to: 'claude:1' })
    const got: [string, string[]][] = []
    native.pasted = (to, files) => got.push([to, files.map((f) => `${f.name} ${f.type} ${f.size}`)])
    await tell({ type: 'pasted', to: 'claude:1', files: [{ name: 'pasted.gif', type: 'image/gif' }, { name: 'pasted.png', type: 'image/png' }] })
    await tell(new ArrayBuffer(3))
    expect(got).toEqual([])
    await tell(new ArrayBuffer(4))
    expect(got).toEqual([['claude:1', ['pasted.gif image/gif 3', 'pasted.png image/png 4']]])
    expect(shares.files).toEqual([])
    native.takes('')
    expect(said.at(-1)).toEqual({ type: 'takes', to: '' })
  })
  it('quotes when the menu says so', async () => {
    const { native, shares, tell } = app()
    native.start(shares)
    await tell({ type: 'quote' })
    native.quote = vi.fn()
    await tell({ type: 'quote' })
    expect(native.quote).toHaveBeenCalledOnce()
  })
  it('asks for the files of fonts one after the other', async () => {
    const { native, said, shares, tell } = app()
    native.start(shares)
    const got: unknown[] = []
    for (const of of ['chat', 'panels', 'chat']) void native.font(of).then((file) => got.push(file && [of, file.name, file.bytes.byteLength]))
    await new Promise((done) => setTimeout(done))
    const asked = () => said.filter((one) => one.type === 'font').length
    expect(asked()).toBe(1)
    await tell({ type: 'font', of: 'chat', name: 'One.ttf' })
    await tell(new ArrayBuffer(3))
    expect([asked(), got]).toEqual([2, [['chat', 'One.ttf', 3]]])
    await tell({ type: 'font', of: 'panels' })
    expect([asked(), got.length, got[1]]).toEqual([3, 2, undefined])
    await tell({ type: 'font', of: 'chat', name: 'Two.ttf' })
    await tell(new ArrayBuffer(4))
    expect(got[2]).toEqual(['chat', 'Two.ttf', 4])
  })
  it('passes on what is heard until it ends', async () => {
    const { native, said, shares, tell } = app()
    native.start(shares)
    await tell({ type: 'app', listens: true })
    expect(native.listens).toBe(true)
    const to = hearing()
    native.listen(ask('de-DE', 'en-US'), to)
    // An app from before there was more to it reads the first language only
    expect(said.at(-1)).toMatchObject({ type: 'listen', language: 'de-DE', languages: ['de-DE', 'en-US'], quiet: true })
    await tell({ type: 'heard', words: 'hallo' })
    await tell({ type: 'listening', local: true, languages: ['de-DE'] })
    await tell({ type: 'level', level: 40 })
    await tell({ type: 'language', language: 'en-US', known: false })
    await tell({ type: 'heard', words: 'hallo du', kept: 5 })
    await tell({ type: 'silence', error: 'no-speech' })
    await tell({ type: 'heard', words: 'late' })
    expect(to.words.mock.calls).toEqual([['hallo', 0], ['hallo du', 5]])
    expect(to.ready.mock.calls).toEqual([[true, ['de-DE']]])
    expect(to.level.mock.calls).toEqual([[0.4]])
    expect(to.language.mock.calls).toEqual([['en-US', false]])
    expect(to.ended.mock.calls).toEqual([['no-speech']])
  })
  it('knows the languages of the phone once it asked', async () => {
    const { native, said, shares, tell } = app()
    native.start(shares)
    native.askTongues(['de-DE'])
    expect(said.at(-1)?.type).not.toBe('languages')
    await tell({ type: 'app', listens: true })
    native.askTongues(['de-DE'])
    expect(said.at(-1)).toEqual({ type: 'languages', wanted: ['de-DE'] })
    await tell({ type: 'languages', works: true, there: ['en-US'], coming: [], can: ['de-DE'] })
    expect(native.tongues).toEqual({ works: true, there: ['en-US'], coming: [], can: ['de-DE'] })
    native.fetchTongue('de-DE', false)
    expect(said.at(-1)).toEqual({ type: 'fetch', language: 'de-DE', own: false })
  })
  it('has one bell with the app', async () => {
    const { native, said, shares, tell } = app()
    native.belled = vi.fn()
    native.start(shares)
    await tell({ type: 'app', listens: false, options: true, bell: false })
    expect([native.options, native.notes]).toEqual([true, false])
    expect(native.belled).not.toHaveBeenCalled()
    const first = native.bell(true)
    expect(said.at(-1)).toEqual({ type: 'bell', on: true })
    await tell({ type: 'bell', on: false, problem: 'Not allowed.' })
    expect(await first).toMatchObject({ on: false, problem: 'Not allowed.' })
    const second = native.bell(true)
    await tell({ type: 'bell', on: true })
    expect((await second).on).toBe(true)
    // Switched off in the app's own settings
    await tell({ type: 'bell', on: false })
    expect((native.belled as ReturnType<typeof vi.fn>).mock.calls).toEqual([[true], [false]])
  })
  it('opens what the phone says, and tells it the latest conversations once', async () => {
    const { native, said, shares, tell } = app()
    native.opens = vi.fn()
    native.start(shares)
    native.talks([{ id: 'a', title: 'A' }])
    expect(said.some((s) => s.type === 'talks')).toBe(false)
    await tell({ type: 'app', options: true })
    native.talks([{ id: 'a', title: 'A' }])
    native.talks([{ id: 'a', title: 'A' }])
    expect(said.filter((s) => s.type === 'talks')).toEqual([{ type: 'talks', all: [{ id: 'a', title: 'A' }] }])
    await tell({ type: 'open', id: 'lap/claude:1' })
    await tell({ type: 'open', id: null })
    expect((native.opens as ReturnType<typeof vi.fn>).mock.calls).toEqual([['lap/claude:1'], [undefined]])
  })
  it('knows with which conversation something was shared', async () => {
    const { native, shares, tell } = app()
    native.start(shares)
    await tell({ type: 'shared', text: 'a passage', to: 'claude:1', files: [] })
    expect(shares.to).toBe('claude:1')
  })
  it('takes shared text at once, and files when all are there', async () => {
    const { native, shares, tell } = app()
    native.start(shares)
    await tell({ type: 'shared', text: 'a passage', files: [] })
    expect(shares.text).toBe('a passage')
    shares.waiting = true
    const bytes = (text: string) => new TextEncoder().encode(text).buffer
    await tell({ type: 'shared', text: '', files: [{ name: 'a.txt', type: 'text/plain' }, { name: 'b.png', type: 'image/png' }] })
    await tell(bytes('one'))
    expect(shares.files).toEqual([])
    await tell(bytes('two'))
    expect(shares.drop).toHaveBeenCalledOnce()
    expect(shares.files.map((f) => [f.name, f.type, f.size])).toEqual([['a.txt', 'text/plain', 3], ['b.png', 'image/png', 3]])
    // One too many belongs to nothing
    await tell(bytes('three'))
    expect(shares.files).toHaveLength(2)
  })
})

describe('an app that has terminals and settings of its own', () => {
  it('shows its terminal of a window, or says that it has none', async () => {
    const { native, said, shares, tell } = app()
    native.start(shares)
    expect(await native.terminal('@3')).toBe(false)
    await tell({ type: 'app', terminals: true, rings: true })
    expect(native.rings).toBe(true)
    const taken = native.terminal('lap/@3')
    expect(said.at(-1)).toEqual({ type: 'terminal', host: 'lap', window: '@3' })
    await tell({ type: 'terminal', taken: true })
    expect(await taken).toBe(true)
  })
  it('opens the list and tells what waits', async () => {
    const { native, said, shares, tell } = app()
    native.menu = vi.fn()
    native.start(shares)
    expect(said.at(-1)).toEqual({ type: 'waiting', prompts: 0 })
    await tell({ type: 'menu' })
    expect(native.menu).toHaveBeenCalledOnce()
    native.waiting(2)
    native.waiting(2)
    expect(said.filter((s) => s.type === 'waiting')).toHaveLength(2)
  })
})
