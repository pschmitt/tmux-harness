import { parse, USUAL, type Layout } from './extrakeys'

const STORE = 'terminal-keys'

/** The keys below a terminal: this browser's, else the server's, else TermuxPP's usual ones. */
class ExtraKeys {
  own = $state.raw<unknown>(kept())
  #served = $state.raw<unknown>()
  #asked = false
  config = $derived(this.own ?? this.#served ?? USUAL)
  layout = $derived.by((): Layout => {
    try {
      return parse(this.config)
    } catch {
      return parse(USUAL)
    }
  })

  async load() {
    if (this.#asked) return
    this.#asked = true
    try {
      const response = await fetch('/keys')
      if (!response.ok) throw new Error(response.statusText)
      this.#served = (await response.json()) ?? undefined
    } catch {
      this.#asked = false
    }
  }
  set(config: unknown) {
    this.own = config
    localStorage.setItem(STORE, JSON.stringify(config))
  }
  reset() {
    this.own = undefined
    localStorage.removeItem(STORE)
  }
}

function kept(): unknown {
  try {
    const config: unknown = JSON.parse(localStorage.getItem(STORE) ?? 'null') ?? undefined
    if (config !== undefined) parse(config)
    return config
  } catch {
    return undefined
  }
}

export const extraKeys = new ExtraKeys()
