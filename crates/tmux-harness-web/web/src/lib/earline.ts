import { loudness, pcm, RATE, Resampler } from './sound'

/** What is wanted of the server's recognizer: see `docs/speech.md`. */
export interface Wanted { languages: string[]; terms: string[] }

export interface Heard {
  /** The server listens. */
  ready(): void
  /** All so far; the first `kept` characters stay as they are. */
  words(all: string, kept: number): void
  level(level: number): void
  /** Nothing more comes. `error`: the server's code, or the browser's name for what is wrong with the microphone. */
  ended(error?: string): void
}

/** In ms. The server says at once that it is there, but the host behind it may have to be reached first. */
const PATIENCE = 8000
/** After the last sound. The first dictation in a while waits for the model. */
const LAST = 10_000
/** What a microphone's error means, in the words of the browsers' own recognition. */
const errors: Record<string, string> = { NotAllowedError: 'not-allowed', SecurityError: 'not-allowed', NotFoundError: 'audio-capture', NotReadableError: 'audio-capture', AbortError: 'audio-capture' }

/** One dictation with the recognizer of our own server. Nothing said is lost while it is being reached. */
export class EarLine {
  #heard?: Heard
  #socket?: WebSocket
  #context?: AudioContext
  #stream?: MediaStream
  #resampler?: Resampler
  #waiting: Int16Array<ArrayBuffer>[] = []
  #open = false
  #stopped = false
  #finals: string[] = []
  #timer?: ReturnType<typeof setTimeout>

  /** `patience`: how long the server may take to say that it listens, in ms. */
  start(wanted: Wanted, heard: Heard, patience = PATIENCE) {
    this.#heard = heard
    const socket = new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/speech/ws`)
    this.#socket = socket
    socket.onopen = () => socket.send(JSON.stringify(wanted))
    socket.onmessage = ({ data }) => this.#hear(data)
    socket.onclose = () => this.#end('unavailable')
    this.#limit(patience)
    void this.#record()
  }

  async #record() {
    try {
      // Now, while the press of the button counts: later a browser may not let it run
      const context = new AudioContext()
      this.#context = context
      context.resume().catch(() => {})
      const [stream] = await Promise.all([
        navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true } }).then((stream) => {
          // The answer to the browser's question may come after the end
          if (this.#context === context) this.#stream = stream
          else for (const track of stream.getTracks()) track.stop()
          return stream
        }),
        context.audioWorklet.addModule('/ear.js'),
      ])
      if (this.#context !== context) return
      this.#resampler = new Resampler(context.sampleRate)
      const ear = new AudioWorkletNode(context, 'ear', { numberOfOutputs: 0 })
      ear.port.onmessage = ({ data }: MessageEvent<Float32Array>) => { if (this.#context === context) this.#sound(data) }
      context.createMediaStreamSource(stream).connect(ear)
      // Unplugged, or taken away
      stream.getTracks()[0]!.onended = () => this.finish()
    } catch (error) {
      // What was closed meanwhile complains as well
      if (!this.#stopped) this.#end(errors[(error as DOMException).name] ?? 'audio-capture')
    }
  }

  #sound(piece: Float32Array) {
    this.#heard?.level(loudness(piece))
    this.#send(pcm(this.#resampler!.add(piece)))
  }
  #send(sound: Int16Array<ArrayBuffer>) {
    if (this.#open) this.#socket!.send(sound)
    else this.#waiting.push(sound)
  }

  #hear(data: unknown) {
    let line: { type?: string; text?: string; code?: string }
    try { line = JSON.parse(String(data)) } catch { return }
    if (line.type === 'ready') {
      clearTimeout(this.#timer)
      this.#open = true
      for (const sound of this.#waiting.splice(0)) this.#send(sound)
      if (this.#stopped) this.#stop()
      else this.#heard?.ready()
    } else if (line.type === 'partial' || line.type === 'final') {
      const text = line.text ?? ''
      if (line.type === 'final' && text) this.#finals.push(text)
      const kept = this.#finals.join(' ')
      const running = line.type === 'partial' ? text : ''
      this.#heard?.words([kept, running].filter(Boolean).join(' '), kept.length)
    } else if (line.type === 'end') this.#end()
    else if (line.type === 'error') this.#end(line.code ?? 'failed')
  }

  /** Nothing more is said; the last words still arrive. */
  finish() {
    if (this.#stopped || !this.#heard) return
    this.#stopped = true
    this.#release()
    if (this.#open) this.#stop()
  }
  #stop() {
    // A last word that is cut off sharply is not understood
    this.#send(new Int16Array(RATE / 5))
    this.#socket!.send('stop')
    this.#limit(LAST)
  }
  #limit(ms: number) {
    clearTimeout(this.#timer)
    this.#timer = setTimeout(() => this.#end('unavailable'), ms)
  }

  #end(error?: string) {
    const heard = this.#heard
    this.drop()
    heard?.ended(error)
  }
  /** Nothing arrives any more, and nothing is recorded. */
  drop() {
    this.#heard = undefined
    clearTimeout(this.#timer)
    this.#release()
    this.#waiting = []
    this.#socket?.close()
    this.#socket = undefined
  }
  #release() {
    for (const track of this.#stream?.getTracks() ?? []) track.stop()
    void this.#context?.close().catch(() => {})
    this.#stream = this.#context = undefined
  }
}
