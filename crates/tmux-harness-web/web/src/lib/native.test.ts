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
  const shares: Shares = { waiting: false, files: [], text: '', drop: vi.fn(() => { shares.waiting = false }) }
  const native = new Native(line)
  const tell = async (data: unknown) => {
    line.onmessage!({ data: data instanceof ArrayBuffer ? data : JSON.stringify(data) })
    await new Promise((done) => setTimeout(done))
  }
  return { native, said, shares, tell }
}

describe('the line to the Android app', () => {
  it('is silent in a browser', () => {
    const native = new Native()
    expect(native.on).toBe(false)
    native.start({ waiting: false, files: [], text: '', drop: () => {} })
    native.edge(true)
    native.quotable(true)
    native.look()
  })
  it('says that the page is there before all else', () => {
    const { native, said, shares } = app()
    native.edge(true)
    expect(said).toEqual([])
    native.start(shares)
    expect(said).toEqual([{ type: 'ready' }, { type: 'look', color: '#e6ebf3' }, { type: 'edge', on: true }])
  })
  it('quotes when the menu says so', async () => {
    const { native, shares, tell } = app()
    native.start(shares)
    await tell({ type: 'quote' })
    native.quote = vi.fn()
    await tell({ type: 'quote' })
    expect(native.quote).toHaveBeenCalledOnce()
  })
  it('passes on what is heard until it ends', async () => {
    const { native, said, shares, tell } = app()
    native.start(shares)
    await tell({ type: 'app', listens: true })
    expect(native.listens).toBe(true)
    const hearing = { heard: vi.fn(), ended: vi.fn() }
    native.listen('de-DE', hearing)
    expect(said.at(-1)).toEqual({ type: 'listen', language: 'de-DE' })
    await tell({ type: 'heard', words: 'hallo' })
    await tell({ type: 'silence', error: 'no-speech' })
    await tell({ type: 'heard', words: 'late' })
    expect(hearing.heard.mock.calls).toEqual([['hallo']])
    expect(hearing.ended.mock.calls).toEqual([['no-speech']])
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
