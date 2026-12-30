/** What a recognizer takes: samples a second, of one channel. */
export const RATE = 16_000

/** How far a sound reaches to both sides, in samples of the slower rate. */
const REACH = 12

/**
 * Turns a microphone's sound into one of `RATE`, piece by piece. Not all browsers do that by themselves, and
 * leaving samples out would turn what is too high for the slower rate into noise.
 */
export class Resampler {
  /** Samples of the old rate for one of the new. */
  #step: number
  #reach: number
  /** What was before the next sample and still counts. */
  #before: Float32Array
  /** Where the next sample is, from the beginning of `#before`. */
  #at: number

  constructor(rate: number) {
    this.#step = rate / RATE
    this.#reach = Math.ceil(REACH * Math.max(1, this.#step))
    this.#before = new Float32Array(this.#reach)
    this.#at = this.#reach
  }

  add(piece: Float32Array): Float32Array {
    const all = new Float32Array(this.#before.length + piece.length)
    all.set(this.#before)
    all.set(piece, this.#before.length)
    const ready = Math.max(0, Math.ceil((all.length - this.#reach - this.#at) / this.#step))
    const out = new Float32Array(ready)
    // Nothing above half of the slower of both rates
    const cut = Math.min(1, 1 / this.#step) * 0.92
    for (let n = 0; n < ready; n++) {
      const at = this.#at + n * this.#step
      let sum = 0
      let weights = 0
      for (let i = Math.ceil(at - this.#reach); i < at + this.#reach; i++) {
        const x = (i - at) * cut
        const sinc = x === 0 ? 1 : Math.sin(Math.PI * x) / (Math.PI * x)
        const weight = sinc * (0.5 + 0.5 * Math.cos((Math.PI * (i - at)) / this.#reach))
        sum += (all[i] ?? 0) * weight
        weights += weight
      }
      out[n] = sum / weights
    }
    this.#at += ready * this.#step
    const drop = Math.max(0, Math.floor(this.#at) - this.#reach)
    this.#before = all.slice(drop)
    this.#at -= drop
    return out
  }
}

/** 16 bits a sample, little-endian on every machine that has a browser. */
export function pcm(sound: Float32Array): Int16Array<ArrayBuffer> {
  const out = new Int16Array(sound.length)
  for (let i = 0; i < sound.length; i++) out[i] = Math.max(-1, Math.min(1, sound[i]!)) * 32767
  return out
}

/** From 0 to 1, as loud as it seems: a whisper is not nothing, and a shout not ten times as much as talking. */
export function loudness(sound: Float32Array): number {
  let power = 0
  for (const s of sound) power += s * s
  const db = 10 * Math.log10(power / (sound.length || 1) + 1e-9)
  return Math.max(0, Math.min(1, (db + 55) / 45))
}
