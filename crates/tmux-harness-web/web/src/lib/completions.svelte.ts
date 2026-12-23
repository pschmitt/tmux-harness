// Asks the daemon for completions of the word at the cursor: debounced, late answers dropped.

import { ApiError, call, session } from './api'
import { commandChoices, detect, fileChoices, type Choice, type Trigger } from './completion'

const DEBOUNCE = 120

export class Completer {
  choices = $state.raw<Choice[]>([])
  active = $state(0)
  /** The word the choices are for; another one than the word at the cursor while an answer is awaited. */
  answered = $state.raw<Trigger | null>(null)
  #wanted = $state.raw<Trigger | null>(null)
  #asked = 0
  #timer = 0
  #dismissed = -1
  #unsupported = false

  constructor(
    readonly id: string,
    readonly agent: () => string,
  ) {}

  get open() {
    return this.choices.length > 0
  }
  get fresh() {
    return this.answered !== null && this.answered === this.#wanted
  }
  /** Where a choice goes. */
  get at() {
    return this.#wanted
  }

  update(text: string, caret: number) {
    const next = detect(text, caret, this.agent())
    if (next?.start !== this.#dismissed) this.#dismissed = -1
    if (!next || this.#dismissed >= 0 || this.#unsupported) return this.#close()
    const last = this.#wanted
    const same = last && last.kind === next.kind && last.start === next.start && last.query === next.query
    if (same && last.end === next.end && last.skillsOnly === next.skillsOnly) return
    // The list of another word would only mislead
    if (!last || last.start !== next.start || last.kind !== next.kind) this.choices = []
    this.#wanted = next
    clearTimeout(this.#timer)
    this.#asked++
    this.#timer = setTimeout(() => void this.#ask(next), DEBOUNCE) as unknown as number
  }

  async #ask(trigger: Trigger) {
    const mine = ++this.#asked
    // Commands left out here must not use up the answer
    const limit = trigger.skillsOnly ? 200 : 50
    const query = `kind=${trigger.kind}&q=${encodeURIComponent(trigger.query)}&limit=${limit}`
    let choices: Choice[] = []
    try {
      const found = await call<any[]>('GET', `${session(this.id)}/complete?${query}`)
      choices = trigger.kind === 'file' ? fileChoices(found) : commandChoices(found, trigger.skillsOnly)
    } catch (error) {
      // A daemon without completions answers so to every conversation
      if (mine === this.#asked && error instanceof ApiError && error.status === 404) this.#unsupported = true
    }
    if (mine !== this.#asked) return
    this.choices = choices
    this.answered = trigger
    this.active = 0
  }

  move(by: number) {
    this.active = (this.active + by + this.choices.length) % this.choices.length
  }

  /** Escape: not again for this word. */
  dismiss() {
    this.#dismissed = this.#wanted?.start ?? -1
    this.#close()
  }

  close() {
    this.#dismissed = -1
    this.#close()
  }

  #close() {
    clearTimeout(this.#timer)
    this.#asked++
    this.#wanted = this.answered = null
    this.choices = []
  }
}
