// Runs beside the page, in the thread that has the sound: passes it on in pieces of a tenth of a second.
registerProcessor('ear', class extends AudioWorkletProcessor {
  constructor() {
    super()
    this.piece = new Float32Array(Math.round(sampleRate / 10))
    this.at = 0
  }
  process([channels]) {
    const sound = channels[0]
    // Without one there is no microphone any more
    if (!sound) return true
    for (let from = 0; from < sound.length;) {
      const some = sound.subarray(from, from + this.piece.length - this.at)
      this.piece.set(some, this.at)
      from += some.length
      this.at += some.length
      if (this.at === this.piece.length) {
        this.port.postMessage(this.piece)
        this.at = 0
      }
    }
    return true
  }
})
