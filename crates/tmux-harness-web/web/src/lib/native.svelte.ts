import { tick } from 'svelte'
import { split } from './hosts'
import type { Ask, Hearing } from './dictation.svelte'
import type { Side } from './sides'
import type { Tongues } from './speech'

/**
 * The Android app around the page (`android/`), where there is one. It is known by the line that it gives to the
 * page of its own server only; a browser has none, and nothing here does anything then. Both ends name what they
 * say by `type`: Message.kt has the other end.
 */
export interface Line {
  postMessage: (text: string) => void
  onmessage: ((event: { data: unknown }) => void) | null
}

export interface Shares { waiting: boolean; files: File[]; text: string; to: string; drop: () => void }
/** What came of the wish to have notifications, or not: how it is now, and what is in the way. */
interface Belled { on: boolean; problem?: string | null }

export class Native {
  readonly #line?: Line
  #started = false
  /** The phone can write down what is said. */
  listens = $state(false)
  /** The page may use the microphone itself. */
  records = $state(false)
  /** Of the recognition on the phone itself; none: the app did not say, or it is an older one. */
  tongues = $state.raw<Tongues>()
  /** The app has settings of its own, and with them notifications while it is closed. */
  options = $state(false)
  /** Those notifications are on. */
  notes = $state(false)
  /** They were switched in the app's settings, or their access was ended. */
  belled?: (on: boolean) => void
  /** Opens a conversation, or without an id the dialog for a new one: from a notification, the launcher or a tile. */
  opens?: (id?: string) => void
  /** The app tells of all agents itself, so the page does not ring. */
  rings = $state(false)
  /** The app may have a terminal of its own for a tmux window. */
  terminals = $state(false)
  /** Shows the list of conversations. */
  menu?: () => void
  /** What the app's settings say of the page (`wishes.svelte.ts`). */
  wishes?: (all: object) => void
  #taking?: (taken: boolean) => void
  #waits = 0
  /** What Quote in the menu of selected text does, while there is something that can take it. */
  quote?: () => void
  /** Images from the keyboard or the clipboard, for the prompt of this conversation. */
  pasted?: (to: string, files: File[]) => void
  #takes = ''
  /** Whether something is open that would be lost with the page. */
  busy: () => boolean = () => false
  #hearing?: Hearing
  /** A share whose files are still to come. */
  #ringing?: (what: Belled) => void
  #talks = ''
  #share?: { pasted: boolean; text: string; to: string; files: { name: string; type: string }[]; got: File[] }
  #shares?: Shares
  /** A font that the app was asked for, and what is known of it before its bytes come. */
  #lettering?: { of: string; name?: string; done: (file?: { name: string; bytes: ArrayBuffer }) => void }
  #letters: Promise<unknown> = Promise.resolve()
  #edge = false
  #dialogs = false
  #awake = false
  #drawn = false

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
    // `draws`: it tells as well when there is something to look at
    this.#say('ready', { draws: true })
    this.look()
    this.#sayEdge()
    if (this.#awake) this.awake(true)
    if (this.#takes) this.takes(this.#takes)
    // Also that there are none any more
    this.#say('waiting', { prompts: this.#waits })
    const all = document.getElementsByTagName('dialog')
    new MutationObserver(() => {
      const open = [...all].some((box) => box.open)
      if (open === this.#dialogs) return
      this.#dialogs = open
      this.#sayEdge()
    }).observe(document.body, { subtree: true, childList: true, attributeFilter: ['open'] })
    matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => this.look())
  }

  /** The list, the conversation or the terminal is on the screen: what the app shows while the page loads can go. */
  drawn() {
    if (!this.#line || this.#drawn) return
    this.#drawn = true
    // Not before it is painted, and `start` has been then. A hidden page is not painted, but nobody waits for it
    requestAnimationFrame(() => requestAnimationFrame(() => {
      this.#say('drawn')
      // For who measures the start: scripts/android-e2e/drive.py
      performance.mark('drawn')
    }))
  }
  /** Text is selected that can be quoted. */
  quotable(on: boolean) {
    this.#say('quotable', { on })
  }
  /** The prompt of this conversation has the focus and takes images, or none has: a WebView offers keyboards text only. */
  takes(to: string) {
    this.#takes = to
    this.#say('takes', { to })
  }
  /** A finger from the left edge would open the sidebar. Android gives a part of the edge to the page then, except under a dialog. */
  edge(on: boolean) {
    this.#edge = on
    this.#sayEdge()
  }
  #sayEdge() {
    this.#say('edge', { on: this.#edge && !this.#dialogs })
  }
  /** The page's accent as #rrggbb. */
  accent: () => string | undefined = () => undefined
  /** The system's bars take the page's colour, and what the app shows over the page takes both. */
  look() {
    if (!this.#started) return
    const bars = [...document.querySelectorAll<HTMLMetaElement>('meta[name=theme-color]')]
    const color = bars.find((meta) => !meta.media || matchMedia(meta.media).matches)?.content
    if (color) this.#say('look', { color, act: this.accent() })
  }
  /** Switches the app's notifications. Android may ask the user first. */
  bell(on: boolean): Promise<Belled> {
    this.#ringing?.({ on: this.notes })
    return new Promise((done) => {
      this.#ringing = done
      this.#say('bell', { on })
    })
  }
  settings() {
    this.#say('options')
  }
  /** A swipe over a conversation whose meaning only the app knows. */
  swiped(side: Side) {
    this.#say('swipe', { right: side === 'right' })
  }
  /** The file that the app's settings name as the font of `of`; undefined: it has none that it can read. */
  font(of: string): Promise<{ name: string; bytes: ArrayBuffer } | undefined> {
    // One after the other, as bytes do not say what they are of
    const file = this.#letters.then(() => new Promise<{ name: string; bytes: ArrayBuffer } | undefined>((done) => {
      this.#lettering = { of, done }
      this.#say('font', { of })
    }))
    this.#letters = file
    return file
  }
  /** A terminal is shown: the screen may stay on, if that is wanted. */
  awake(on: boolean) {
    this.#awake = on
    this.#say('awake', { on })
  }
  /** The latest conversations, for the launcher's menu and Android's list of targets for sharing. */
  talks(all: { id: string; title: string }[]) {
    const now = JSON.stringify(all)
    if (!this.options || now === this.#talks) return
    this.#talks = now
    this.#say('talks', { all })
  }
  /** Shows the app's own terminal of the tmux window with this id; false when it has none. */
  terminal(id: string): Promise<boolean> {
    this.#taking?.(false)
    this.#taking = undefined
    if (!this.terminals) return Promise.resolve(false)
    const [host, window] = split(id)
    return new Promise((done) => {
      this.#taking = done
      this.#say('terminal', { host, window })
    })
  }
  /** So many prompts have not reached their agent: the app keeps the page for them. */
  waiting(prompts: number) {
    if (prompts === this.#waits) return
    this.#waits = prompts
    this.#say('waiting', { prompts })
  }
  /** `quiet`: other sound pauses; `own`: the app's own recognizer may be used. Apps from before all this know the first language only. */
  listen({ languages, ...how }: Ask & { own: boolean; quiet: boolean; headset: boolean }, hearing: Hearing) {
    this.#hearing = hearing
    this.#say('listen', { language: languages[0], languages, ...how })
  }
  /** Asks for `tongues`, of these languages above all. */
  askTongues(wanted: string[]) {
    if (this.listens) this.#say('languages', { wanted })
  }
  /** Android gets the model of this language, or the app's `own` recognizer does. */
  fetchTongue(language: string, own: boolean) {
    this.#say('fetch', { language, own })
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
    if (data instanceof ArrayBuffer) {
      const wanted = this.#lettering
      if (!wanted?.name) return this.#file(data)
      this.#lettering = undefined
      return wanted.done({ name: wanted.name, bytes: data })
    }
    if (typeof data !== 'string') return
    const said = JSON.parse(data)
    if (said.type === 'app') {
      this.listens = said.listens
      this.records = !!said.records
      this.options = !!said.options
      this.rings = !!said.rings
      this.terminals = !!said.terminals
      if (said.wishes) this.wishes?.(said.wishes)
      this.#bell(!!said.bell)
    } else if (said.type === 'bell') {
      this.#bell(said.on)
      const ringing = this.#ringing
      this.#ringing = undefined
      ringing?.(said)
    } else if (said.type === 'open') this.opens?.(said.id ?? undefined)
    else if (said.type === 'quote') this.quote?.()
    else if (said.type === 'menu') this.menu?.()
    else if (said.type === 'font') {
      // Its bytes are the next that come
      if (this.#lettering?.of !== said.of) return
      if (said.name) this.#lettering!.name = said.name
      else {
        this.#lettering!.done()
        this.#lettering = undefined
      }
    }
    else if (said.type === 'terminal') {
      this.#taking?.(!!said.taken)
      this.#taking = undefined
    }
    else if (said.type === 'back') this.#say('back', { taken: closeTop() })
    else if (said.type === 'busy') this.#say('busy', { on: !!this.#hearing || !!this.#share || this.busy() })
    else if (said.type === 'heard') this.#hearing?.words(said.words, said.kept ?? 0)
    else if (said.type === 'listening') this.#hearing?.ready(said.local, said.languages)
    else if (said.type === 'level') this.#hearing?.level(said.level / 100)
    else if (said.type === 'language') this.#hearing?.language(said.language, said.known)
    else if (said.type === 'languages') this.tongues = { works: said.works, there: said.there, coming: said.coming, can: said.can, own: said.own }
    else if (said.type === 'silence') {
      const hearing = this.#hearing
      this.#hearing = undefined
      hearing?.ended(said.error ?? undefined)
    } else if (said.type === 'shared' || said.type === 'pasted') {
      this.#share = { pasted: said.type === 'pasted', text: said.text ?? '', to: said.to ?? '', files: said.files, got: [] }
      await this.#hand()
    }
  }
  #bell(on: boolean) {
    if (on !== this.notes) this.belled?.(on)
    this.notes = on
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
    if (share.pasted) return this.pasted?.(share.to, share.got)
    if (shares.waiting) {
      // In place of the one before, whose dialog is still open
      shares.drop()
      await tick()
    }
    shares.files = share.got
    shares.text = share.text
    shares.to = share.to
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
