import { tick } from 'svelte'

/**
 * The Android app around the page (`android/`), where there is one. It is known by the line that it gives to the
 * page of its own server only; a browser has none, and nothing here does anything then. Both ends name what they
 * say by `type`: Message.kt has the other end.
 */
export interface Line {
  postMessage: (text: string) => void
  onmessage: ((event: { data: unknown }) => void) | null
}

/** The words of an utterance, and its end; `error` as the browser's own speech recognition names it. */
interface Hearing { heard: (words: string) => void; ended: (error?: string) => void }
export interface Shares { waiting: boolean; files: File[]; text: string; drop: () => void }

export class Native {
  readonly #line?: Line
  #started = false
  /** The phone can write down what is said. */
  listens = $state(false)
  /** What Quote in the menu of selected text does, while there is something that can take it. */
  quote?: () => void
  #hearing?: Hearing
  /** A share whose files are still to come. */
  #share?: { text: string; files: { name: string; type: string }[]; got: File[] }
  #shares?: Shares
  #edge = false
  #dialogs = false

  constructor(line?: Line) {
    this.#line = line
  }
  get on() { return !!this.#line }

  /** The page is there: from now on it is told things. */
  start(shares: Shares) {
    if (!this.#line || this.#started) return
    this.#started = true
    this.#shares = shares
    this.#line.onmessage = ({ data }) => void this.#told(data)
    this.#say('ready')
    this.look()
    this.#sayEdge()
    const all = document.getElementsByTagName('dialog')
    new MutationObserver(() => {
      const open = [...all].some((box) => box.open)
      if (open === this.#dialogs) return
      this.#dialogs = open
      this.#sayEdge()
    }).observe(document.body, { subtree: true, childList: true, attributeFilter: ['open'] })
    matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => this.look())
  }

  /** Text is selected that can be quoted. */
  quotable(on: boolean) {
    this.#say('quotable', { on })
  }
  /** A finger from the left edge would open the sidebar. Android gives a part of the edge to the page then, except under a dialog. */
  edge(on: boolean) {
    this.#edge = on
    this.#sayEdge()
  }
  #sayEdge() {
    this.#say('edge', { on: this.#edge && !this.#dialogs })
  }
  /** The system's bars take the page's colour. */
  look() {
    if (!this.#started) return
    const bars = [...document.querySelectorAll<HTMLMetaElement>('meta[name=theme-color]')]
    const color = bars.find((meta) => !meta.media || matchMedia(meta.media).matches)?.content
    if (color) this.#say('look', { color })
  }
  listen(language: string, hearing: Hearing) {
    this.#hearing = hearing
    this.#say('listen', { language })
  }
  /** `drop`: what was said is not wanted any more. */
  hush(drop: boolean) {
    if (drop) this.#hearing = undefined
    this.#say('hush', { drop })
  }

  #say(type: string, more: object = {}) {
    if (this.#started) this.#line!.postMessage(JSON.stringify({ type, ...more }))
  }

  async #told(data: unknown) {
    if (data instanceof ArrayBuffer) return this.#file(data)
    if (typeof data !== 'string') return
    const said = JSON.parse(data)
    if (said.type === 'app') this.listens = said.listens
    else if (said.type === 'quote') this.quote?.()
    else if (said.type === 'back') this.#say('back', { taken: closeTop() })
    else if (said.type === 'heard') this.#hearing?.heard(said.words)
    else if (said.type === 'silence') {
      const hearing = this.#hearing
      this.#hearing = undefined
      hearing?.ended(said.error)
    } else if (said.type === 'shared') {
      this.#share = { text: said.text, files: said.files, got: [] }
      await this.#hand()
    }
  }
  async #file(bytes: ArrayBuffer) {
    const share = this.#share
    const next = share?.files[share.got.length]
    if (!share || !next) return
    share.got.push(new File([bytes], next.name, { type: next.type }))
    await this.#hand()
  }
  /** All of it is there: the page asks which conversation it is for. */
  async #hand() {
    const share = this.#share
    const shares = this.#shares
    if (!share || !shares || share.got.length < share.files.length) return
    this.#share = undefined
    if (shares.waiting) {
      // In place of the one before, whose dialog is still open
      shares.drop()
      await tick()
    }
    shares.files = share.got
    shares.text = share.text
  }
}

/**
 * Android's Back in the app: closes the dialog on top, as it does by itself in a browser. The dialog may refuse, and
 * do something else with it; either way it was for the dialog.
 */
export function closeTop(): boolean {
  const open = [...document.querySelectorAll<HTMLDialogElement>('dialog[open]')]
  // What is under a finger anywhere belongs to the one on top: it or its backdrop covers the page
  const top = document.elementFromPoint(innerWidth / 2, innerHeight / 2)?.closest<HTMLDialogElement>('dialog[open]') ?? open.at(-1)
  if (!top) return false
  if (top.dispatchEvent(new Event('cancel', { cancelable: true })) && top.open) top.close()
  return true
}

export const native = new Native((globalThis as { tmuxHarnessApp?: Line }).tmuxHarnessApp)
