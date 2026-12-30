import { native } from './native.svelte'
import { prefs } from './prefs.svelte'
import { Either, records, Server } from './server'
import { sessions } from './sessions.svelte'
import { languageBase, languagesOf, sameLanguage, withNames } from './speech'

export interface Ask {
  /** The first is spoken now, the others in turn where the engine can do that. */
  languages: string[]
  /** On the phone itself, wherever it can do that; the other one is never taken instead of it. */
  local: boolean
  /** That may be said; `anywhere`: also a recognizer that is not on the phone may know them. */
  names: string[]
  anywhere: boolean
}

export interface Hearing {
  /** It listens. `languages`: those that it goes between by itself, or the only one. */
  ready(local: boolean, languages: string[]): void
  /** All words so far; the first `kept` characters stay as they are. */
  words(all: string, kept: number): void
  /** This one is spoken; not `known`: it cannot write it down. */
  language(tag: string, known: boolean): void
  /** How loud it is, from 0 to 1. */
  level(level: number): void
  /** Nothing more comes; `error` as the browser's own speech recognition names it. */
  ended(error?: string): void
}

/** What turns speech into text: the phone's, the browser's, or our own server's (`server.ts`). */
export interface Engine {
  /** How long its last words may take, in ms, where that is longer than usual. */
  patience?: number
  start(ask: Ask, hearing: Hearing): void
  /** What was said so far still arrives, and then the end. */
  finish(): void
  /** Nothing arrives any more. */
  drop(): void
}

/** The phone's, through the Android app: its WebView has none that works. It ends by itself when nobody speaks. */
class Phone implements Engine {
  start(ask: Ask, hearing: Hearing) {
    native.listen({ ...ask, own: prefs.voiceOwn, quiet: prefs.voiceQuiet, headset: true }, hearing)
  }
  finish() { native.hush(false) }
  drop() { native.hush(true) }
}

interface Result extends ArrayLike<{ transcript: string }> { isFinal?: boolean }
interface Recognition {
  lang: string
  interimResults: boolean
  continuous: boolean
  onstart: (() => void) | null
  onspeechstart: (() => void) | null
  onspeechend: (() => void) | null
  onresult: ((event: { results: Iterable<Result> }) => void) | null
  onerror: ((event: { error: string }) => void) | null
  onend: (() => void) | null
  start(): void
  stop(): void
  abort(): void
}
const Recognizer: (new () => Recognition) | undefined = (window as any).SpeechRecognition ?? (window as any).webkitSpeechRecognition

/** In ms: then nobody is speaking any more. */
const SILENCE = 20_000

/** The browser's, which ends when it likes: then it is started again. It says how loud it is only as speech or none. */
class Browser implements Engine {
  #ear?: Recognition
  #kept = ''
  #finishing = false
  #silence?: ReturnType<typeof setTimeout>

  start(ask: Ask, hearing: Hearing) {
    this.#go(ask, hearing)
    this.#wait()
  }
  #wait() {
    clearTimeout(this.#silence)
    this.#silence = setTimeout(() => this.finish(), SILENCE)
  }
  #go(ask: Ask, hearing: Hearing) {
    const ear = new Recognizer!()
    this.#ear = ear
    let error: string | undefined
    let running = ''
    const began = performance.now()
    const current = () => this.#ear === ear
    const join = (more: string) => [this.#kept, more.trim()].filter(Boolean).join(' ')
    ear.lang = ask.languages[0]!
    ear.interimResults = true
    // Chrome on Android says everything twice then
    ear.continuous = !/Android/.test(navigator.userAgent)
    ear.onstart = () => { if (current()) hearing.ready(false, [ask.languages[0]!]) }
    ear.onspeechstart = () => { if (current()) hearing.level(0.6) }
    ear.onspeechend = () => { if (current()) hearing.level(0) }
    ear.onresult = ({ results }) => {
      if (!current()) return
      this.#wait()
      const all = [...results]
      const words = (final: boolean) => all.filter((r) => !!r.isFinal === final).map((r) => r[0]!.transcript.trim()).filter(Boolean).join(' ')
      const kept = join(words(true))
      running = [words(true), words(false)].filter(Boolean).join(' ')
      hearing.words(join(running), kept.length)
    }
    ear.onerror = (event) => { if (event.error !== 'no-speech' && event.error !== 'aborted') error = event.error }
    ear.onend = () => {
      if (!current()) return
      this.#kept = join(running)
      if (this.#kept) hearing.words(this.#kept, this.#kept.length)
      // One that ends at once would do so forever
      if (error || this.#finishing || performance.now() - began < 500) return this.#end(hearing, error)
      this.#go(ask, hearing)
    }
    ear.start()
  }
  #end(hearing: Hearing, error?: string) {
    clearTimeout(this.#silence)
    this.#ear = undefined
    hearing.ended(error ?? (this.#kept ? undefined : 'no-speech'))
  }
  finish() {
    this.#finishing = true
    this.#ear?.stop()
  }
  drop() {
    clearTimeout(this.#silence)
    const ear = this.#ear
    this.#ear = undefined
    ear?.abort()
  }
}

/** What this device has. Not every browser listens, and those that do may send the sound to their maker's servers. */
export const deviceHears = () => (native.on ? native.listens : !!Recognizer)
/** The page itself can record here, which an older app does not let it. */
const canRecord = () => records() && (!native.on || native.records)
/** Our server has a recognizer, and it can be used from here. */
export const serverHears = () => sessions.speech && canRecord()

export function canDictate() {
  if (!prefs.voice) return false
  return prefs.voiceWhere === 'server' ? canRecord() : deviceHears() || (prefs.voiceWhere === 'auto' && serverHears())
}

/** The only place that knows which engines there are. Whoever chose the server is not heard by anything else instead. */
function engineOf(): Engine {
  const device = () => (native.on ? new Phone() : new Browser())
  if (prefs.voiceWhere === 'server') return new Server()
  if (prefs.voiceWhere === 'here' || !serverHears()) return device()
  return deviceHears() ? new Either(device) : new Server()
}

/** Those that the user speaks, the one spoken last first. */
export function spoken(): string[] {
  const all = prefs.voiceLanguages.length ? prefs.voiceLanguages : languagesOf(navigator.languages)
  const last = localStorage.getItem('voice-last')
  const first = all.find((tag) => tag === last)
  return first ? [first, ...all.filter((tag) => tag !== first)] : all
}

const reasons: Record<string, () => string> = {
  'not-allowed': () => (native.on ? 'Microphone access is off. Allow it in Android settings.' : 'Microphone access is blocked. Allow it in the browser.'),
  'service-not-allowed': () => (native.on ? "Speech recognition isn't available on this phone." : reasons['not-allowed']!()),
  'audio-capture': () => "Microphone isn't available.",
  'no-speech': () => 'No speech detected.',
  'language-not-supported': () => 'Language not supported.',
  unavailable: () => "Speech recognition on your server isn't available.",
  busy: () => 'Speech recognition on your server is busy. Try again.',
  ...Object.fromEntries(['failed', 'gone', 'silent', 'bad_request'].map((code) => [code, () => 'Speech recognition on your server failed.'])),
}

/** What came of it, besides words. */
export interface Trouble {
  says: string
  /** The phone itself could not do it, but another recognizer can, which is only taken when it is wanted. */
  other: boolean
}

/** What is still under way when it ends, at most, in ms. */
const LAST_WORDS = 1500
/** With nothing under way: the time in which something could still show. */
const NO_WORDS = 450

/** One time of speaking, with its pauses. */
export class Dictation {
  on = $state(false)
  /** It ends; the last words may still come. */
  ending = $state(false)
  /** It really listens. */
  ready = $state(false)
  local = $state(false)
  kept = $state('')
  running = $state('')
  level = $state(0)
  /** When it began, as `performance.now()` has it. */
  since = $state(0)
  /** Those that can be chosen between, and the one that is spoken now. */
  languages = $state.raw<string[]>([])
  language = $state('')
  /** The engine goes between them by itself. */
  turns = $state(false)
  /** One is spoken that cannot be written down. */
  strange = $state('')
  #engine?: Engine
  #names: string[] = []
  /** Of the engines before this one: another language takes another one. */
  #before = ''
  #done?: (words: string, trouble?: Trouble) => void
  /** Only on the phone itself. */
  #stays = false
  #patience?: ReturnType<typeof setTimeout>

  get words() { return [this.kept, this.running].filter(Boolean).join(' ') }

  /** `done`: once, with all that was said. `anywhere`: this time not only on the phone. */
  start(names: string[], done: (words: string, trouble?: Trouble) => void, anywhere = false) {
    this.drop()
    this.#stays = native.on && prefs.voiceLocal && prefs.voiceWhere !== 'server' && !anywhere
    this.languages = spoken()
    this.kept = this.running = this.#before = ''
    this.#names = names
    this.#done = done
    this.on = true
    this.since = performance.now()
    this.#go()
  }

  #go() {
    const engine = engineOf()
    const mine = (run: () => void) => { if (this.#engine === engine) run() }
    this.ready = this.ending = this.turns = false
    this.strange = ''
    this.level = 0
    this.language = this.languages[0]!
    this.#engine = engine
    engine.start({ languages: this.languages, local: this.#stays, names: this.#names, anywhere: prefs.voiceNames }, {
      ready: (local, languages) => mine(() => {
        this.ready = true
        this.local = local
        // It has nothing of its own
        if (!local) this.#stays = false
        this.turns = languages.length > 1
      }),
      words: (all, kept) => mine(() => {
        this.ready = true
        const names = (words: string) => withNames(words.trim(), this.#names)
        this.kept = [this.#before, names(all.slice(0, kept))].filter(Boolean).join(' ')
        this.running = names(all.slice(kept))
        if (this.ending) this.#last()
      }),
      language: (tag, known) => mine(() => {
        const one = this.languages.find((l) => sameLanguage(l, tag))
        if (one && known) this.language = one
        this.strange = known ? '' : tag
      }),
      level: (level) => mine(() => { this.level = level }),
      ended: (error) => mine(() => this.#end(error)),
    })
  }

  /** The next language, from here on. */
  turn() {
    if (this.languages.length < 2 || this.ending) return
    const at = this.languages.findIndex((l) => l === this.language)
    this.languages = [...this.languages.slice(at + 1), ...this.languages.slice(0, at + 1)]
    localStorage.setItem('voice-last', this.languages[0]!)
    this.#before = this.words
    this.kept = this.#before
    this.running = ''
    this.#engine?.drop()
    this.#go()
  }

  /** No more is said; `done` comes with the last words. */
  finish() {
    if (!this.on || this.ending) return
    this.ending = true
    this.level = 0
    this.#engine?.finish()
    this.#last()
  }
  #last() {
    clearTimeout(this.#patience)
    this.#patience = setTimeout(() => {
      const engine = this.#engine
      this.#end(this.words ? undefined : 'no-speech')
      engine?.drop()
    }, this.#engine?.patience ?? (this.running ? LAST_WORDS : NO_WORDS))
  }
  #end(error?: string) {
    const done = this.#done
    const words = this.words
    const other = this.#stays && !!error && ['language-not-supported', 'network'].includes(error)
    const tag = this.language
    this.#clear()
    // With words there was no silence, whatever the engine says of its last go
    if (!error || (error === 'no-speech' && words)) return done?.(words)
    const says = other ? (error === 'language-not-supported' ? `${languageBase(tag)} isn't downloaded.` : 'On-device recognition failed.')
      : (reasons[error]?.() ?? "Couldn't recognize speech.")
    done?.(words, { says, other })
  }
  #clear() {
    clearTimeout(this.#patience)
    this.#engine = this.#done = undefined
    this.on = this.ending = this.ready = false
    this.level = 0
  }
  /** Nothing of it is wanted. */
  drop() {
    const engine = this.#engine
    this.#clear()
    engine?.drop()
  }
}
