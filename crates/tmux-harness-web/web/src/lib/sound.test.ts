import { expect, test } from 'vitest'
import { loudness, pcm, RATE, Resampler } from './sound'

const tone = (hz: number, rate: number, seconds: number) => Float32Array.from({ length: rate * seconds }, (_, i) => 0.5 * Math.sin((2 * Math.PI * hz * i) / rate))

/** In pieces of different sizes, as they come. */
function through(sound: Float32Array, rate: number): Float32Array {
  const resampler = new Resampler(rate)
  const out: number[] = []
  for (let at = 0, n = 0; at < sound.length; n++) {
    const size = [4800, 128, 1, 4410][n % 4]!
    out.push(...resampler.add(sound.subarray(at, at + size)))
    at += size
  }
  return Float32Array.from(out)
}

test.each([48_000, 44_100, 16_000, 8_000])('a voice stays as it is, from %i', (rate) => {
  const out = through(tone(440, rate, 1), rate)
  expect(Math.abs(out.length - RATE)).toBeLessThan(40)
  const wanted = tone(440, RATE, 1)
  let worst = 0
  // Not where it begins out of nothing
  for (let i = 100; i < out.length - 100; i++) worst = Math.max(worst, Math.abs(out[i]! - wanted[i]!))
  expect(worst).toBeLessThan(0.01)
})

test('what is too high is gone, and does not come back as another sound', () => {
  const out = through(tone(11_000, 48_000, 1), 48_000)
  expect(Math.max(...out.slice(100, -100).map(Math.abs))).toBeLessThan(0.02)
})

test('samples and loudness', () => {
  expect([...pcm(Float32Array.of(0, 1, -1, 2, 0.5))]).toEqual([0, 32767, -32767, 32767, 16383])
  expect(loudness(new Float32Array(100))).toBe(0)
  expect(loudness(tone(440, RATE, 1))).toBeGreaterThan(0.8)
  expect(loudness(tone(440, RATE, 1).map((s) => s / 50))).toBeGreaterThan(0.2)
})
