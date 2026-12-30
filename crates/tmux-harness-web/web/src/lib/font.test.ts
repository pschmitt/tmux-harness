import { afterEach, beforeEach, expect, test, vi } from 'vitest'

const faces = ['bold 700 normal', 'regular 400 normal', 'italic 400 italic'].map((f) => {
  const [name, weight, style] = f.split(' ')
  return { url: `/fonts/${name}`, weight, style }
})
let arrive: Record<string, () => void>
const added: string[] = []

beforeEach(() => {
  vi.resetModules()
  arrive = {}
  added.length = 0
  vi.stubGlobal('document', { fonts: { add: (f: { url: string }) => added.push(f.url) } })
  vi.stubGlobal('FontFace', class {
    constructor(_: string, readonly url: string) {}
    load() { return new Promise((done) => (arrive[this.url.slice(11, -1)] = () => done(this))) }
  })
})
afterEach(() => vi.unstubAllGlobals())
const turn = () => new Promise((done) => setTimeout(done))

test('the regular face is enough, the others follow', async () => {
  vi.stubGlobal('fetch', async () => new Response(JSON.stringify(faces)))
  const { allFaces, ownFont } = await import('./font')
  const font = ownFont()
  await turn()
  expect(Object.keys(arrive)).toEqual(['regular'])
  arrive.regular!()
  expect(await font).toBe('Own Terminal Font')
  await turn()
  expect(Object.keys(arrive)).toEqual(['regular'])
  let all = false
  void allFaces().then(() => (all = true))
  await turn()
  expect([Object.keys(arrive).length, all]).toEqual([3, false])
  arrive.bold!()
  arrive.italic!()
  await turn()
  expect([all, added.length]).toEqual([true, 3])
})

test('without an answer there is none, and it is asked again', async () => {
  const asked = vi.fn(async () => { throw new Error('no network') })
  vi.stubGlobal('fetch', asked)
  const { ownFont } = await import('./font')
  expect(await ownFont()).toBe('')
  expect(await ownFont()).toBe('')
  expect(asked).toHaveBeenCalledTimes(2)
})
