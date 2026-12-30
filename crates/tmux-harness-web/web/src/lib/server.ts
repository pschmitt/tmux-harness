import type { Ask, Engine, Hearing } from './dictation.svelte'
import { EarLine } from './earline'

/** In ms: then nobody is speaking any more. */
const SILENCE = 20_000
/** Where something else can listen instead, that is not kept waiting for long. */
const SOON = 2500

/** Where this page may record at all: a browser only lets it over HTTPS. */
export const records = () => !!navigator.mediaDevices?.getUserMedia && typeof AudioWorkletNode !== 'undefined'

/** Our own server's recognizer (`docs/speech.md`), which one chooses in the settings: nothing goes there before. */
export class Server implements Engine {
  // It ends by itself, also when the server does not answer
  patience = 12_000
  #line = new EarLine()
  #silence?: ReturnType<typeof setTimeout>
  #said = false
  readonly #wait?: number

  constructor(wait?: number) { this.#wait = wait }

  start(ask: Ask, hearing: Hearing) {
    this.#quiet()
    document.addEventListener('visibilitychange', this.#away)
    this.#line.start({ languages: ask.languages, terms: ask.names }, {
      // It tells the languages apart by itself
      ready: () => hearing.ready(false, ask.languages),
      words: (all, kept) => {
        this.#quiet()
        this.#said ||= !!all
        hearing.words(all, kept)
      },
      level: (level) => hearing.level(level),
      ended: (error) => {
        this.#over()
        hearing.ended(error ?? (this.#said ? undefined : 'no-speech'))
      },
    }, this.#wait)
  }
  #quiet() {
    clearTimeout(this.#silence)
    this.#silence = setTimeout(() => this.finish(), SILENCE)
  }
  /** Nobody is heard while the page is not in front. */
  #away = () => { if (document.hidden) this.finish() }
  #over() {
    clearTimeout(this.#silence)
    document.removeEventListener('visibilitychange', this.#away)
  }
  finish() {
    this.#over()
    this.#line.finish()
  }
  drop() {
    this.#over()
    this.#line.drop()
  }
}

/** Our server's, and what this device has where that does not work out before the first word. */
export class Either implements Engine {
  patience?: number
  #engine: Engine
  readonly #other: () => Engine
  #over = false

  constructor(other: () => Engine, first: Engine = new Server(SOON)) {
    this.#other = other
    this.#engine = first
    this.patience = first.patience
  }

  start(ask: Ask, hearing: Hearing) {
    const first = this.#engine
    let said = false
    first.start(ask, {
      ...hearing,
      words: (all, kept) => {
        said ||= !!all
        hearing.words(all, kept)
      },
      ended: (error) => {
        if (!error || error === 'no-speech' || said || this.#over) return hearing.ended(error)
        this.#engine = this.#other()
        this.patience = this.#engine.patience
        hearing.level(0)
        this.#engine.start(ask, hearing)
      },
    })
  }
  finish() {
    this.#over = true
    this.#engine.finish()
  }
  drop() {
    this.#over = true
    this.#engine.drop()
  }
}
