// @ts-expect-error Node's types are not installed; the page itself never uses them
import { constants, createDeflateRaw } from 'node:zlib'
import { expect, test, vi } from 'vitest'
import { inflater, inflates } from './inflate'

/** What the daemon sends: a message per frame, each flushed. */
async function packed(frames: string[]) {
  const deflate = createDeflateRaw()
  const messages: ArrayBuffer[] = []
  for (const frame of frames) {
    const parts: Uint8Array<ArrayBuffer>[] = []
    const take = (part: Uint8Array<ArrayBuffer>) => parts.push(part)
    deflate.on('data', take)
    deflate.write(`${frame}\n`)
    await new Promise<void>((done) => deflate.flush(constants.Z_SYNC_FLUSH, done))
    deflate.off('data', take)
    messages.push(await new Blob(parts).arrayBuffer())
  }
  return messages
}

test('every message is read as it comes, in order', async () => {
  expect(inflates).toBe(true)
  // Also one that is longer than what the browser hands out at once, and letters of several bytes
  const frames = ['{"a":1}', JSON.stringify({ text: 'Grüße 🎪\n'.repeat(40_000) }), '{"b":2}']
  const got: string[] = []
  const broken = vi.fn()
  const take = inflater((line) => got.push(line), broken)
  for (const [n, message] of (await packed(frames)).entries()) {
    take(message)
    // Without waiting for the next one
    await vi.waitFor(() => expect(got.length).toBe(n + 1))
  }
  expect(got).toEqual(frames)
  expect(broken).not.toHaveBeenCalled()
})

test('a stream that cannot be read is said to be broken, once', async () => {
  const broken = vi.fn()
  const take = inflater(() => {}, broken)
  take(new Uint8Array([0xff, 0xff, 0xff, 0xff]).buffer)
  take(new Uint8Array([0xff]).buffer)
  await vi.waitFor(() => expect(broken).toHaveBeenCalled())
  await new Promise((done) => setTimeout(done, 20))
  expect(broken).toHaveBeenCalledTimes(1)
})
