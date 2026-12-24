interface Heard { results: Iterable<ArrayLike<{ transcript: string }>> }
interface Recognition {
  lang: string
  interimResults: boolean
  onresult: ((event: Heard) => void) | null
  onerror: ((event: { error: string }) => void) | null
  onend: (() => void) | null
  start(): void
  stop(): void
  abort(): void
}
const Browser = (window as any).SpeechRecognition ?? (window as any).webkitSpeechRecognition

/** Not every browser listens. Those that do may send the sound to their maker's servers. */
export const canDictate = !!Browser

/** One utterance at a time, as the phone's own voice input. */
export class Dictation {
  on = $state(false)
  #ear?: Recognition

  start(heard: (words: string) => void, failed: (reason: string) => void) {
    const ear: Recognition = new Browser()
    ear.lang = navigator.language
    ear.interimResults = true
    ear.onresult = ({ results }) => heard([...results].map((r) => r[0]!.transcript).join(''))
    ear.onerror = ({ error }) => {
      if (error === 'not-allowed' || error === 'service-not-allowed') failed('The browser did not let this page listen. Allow the microphone for it.')
      else if (error === 'audio-capture') failed('There is no microphone.')
      else if (error !== 'no-speech' && error !== 'aborted') failed('The browser could not turn speech into text.')
    }
    ear.onend = () => { if (this.#ear === ear) this.on = false }
    this.#ear = ear
    this.on = true
    ear.start()
  }
  /** What was heard so far still arrives. */
  stop() {
    this.#ear?.stop()
  }
  /** Nothing more arrives. */
  drop() {
    if (!this.#ear) return
    this.#ear.onresult = null
    this.#ear.abort()
    this.#ear = undefined
    this.on = false
  }
}
