import { ApiError, Unreachable, backoff, call, listen, newId, pause, reason, session } from './api'
import { inOrder, Taken } from './queue'
import { sameUpload } from './attachment'
import { adoptItem, at, daemon, hostOf } from './hosts'
import { sessions } from './sessions.svelte'
import { merge, samePrompt } from './timeline'
import type { Delivery, Dialog, Item, Page, State } from './types'
import type { Attachment } from './uploads.svelte'

const COMPACT = 'compact=1&maxBody=600'
/** How often to ask again for a conversation that is listed and yet unknown. */
const UNKNOWN = 6

export interface Outgoing {
  id: string
  text: string
  state: 'sending' | 'sent' | 'queued' | 'unsure'
  note?: string
  files?: Attachment[]
  /** The agent's queue had it. */
  held?: boolean
}

/** Whether a prompt of the transcript or the queue is that one. */
const isSent = (o: Pick<Outgoing, 'text' | 'files'>, seen: string) =>
  o.files?.length ? sameUpload(o.text, seen, o.files.map((f) => f.path!)) : samePrompt(o.text, seen)

interface Pane {
  state: State | null
  modal: string | null
  dialog: Dialog | null
  paneError: string | null
  compacting: boolean
  canBackground: boolean
  /** How many prompts wait, also where the agent does not tell which. */
  queued: number
}

/** One open conversation: its items, what its pane shows, and what we sent. */
export class Conversation {
  items = $state.raw<Item[]>([])
  /** Position of the oldest item we have, while there are older ones. */
  older = $state<number>()
  loading = $state(true)
  loadingOlder = $state(false)
  problem = $state('')
  /** Null until the daemon told. */
  pane = $state.raw<Pane | null>(null)
  /** What stands unsent in the agent's own composer. */
  terminalDraft = $state('')
  outgoing = $state<Outgoing[]>([])
  /** The prompts that wait in the agent's own queue, whoever sent them. */
  #queue = $state.raw<string[]>([])
  #taken = new Taken(samePrompt)
  /** What the agent has not got to yet, in the order it will. */
  pending = $derived(inOrder(this.#queue, this.outgoing, isSent))

  #host: string
  #stop = new AbortController()
  #paging?: Promise<void>
  #gone = false
  #incoming: Item[] = []
  #flush = 0
  #offset = 0
  /** Offset of the batch that is arriving; it is complete once a later one starts. */
  #arriving = 0

  constructor(
    readonly id: string,
    readonly onReplaced: (now: string) => void,
  ) {
    this.#host = hostOf(id)
    void this.#follow()
  }

  /** The daemon lists it again: one that was just reopened is unknown for a moment. */
  listed() {
    if (!this.#gone) return
    this.#gone = false
    void this.#follow()
  }

  close() {
    this.#stop.abort()
    clearTimeout(this.#flush)
  }

  async #follow() {
    const { signal } = this.#stop
    let failures = 0
    let loaded = false
    let unknown = 0
    while (!signal.aborted) {
      try {
        if (!loaded) await this.#load()
        loaded = true
        unknown = 0
        this.problem = ''
        let restarted = false
        const { opened } = await listen(`${session(this.id)}/ws?offset=${this.#offset}&${COMPACT}`, (frame) => {
          failures = 0
          // The transcript is shorter than what we have seen: it is another one
          if (frame.type === 'ready' && frame.byteOffset < this.#offset) restarted = true
          this.#take(frame)
        }, signal)
        // A refused socket says nothing about why; the next load does
        if (!opened || restarted) loaded = false
      } catch (error) {
        if (signal.aborted) return
        if (error instanceof ApiError && error.replacedBy) return this.onReplaced(at(this.#host, error.replacedBy))
        const missing = error instanceof ApiError && error.status === 404
        // Just reopened, it is listed a moment before the daemon knows it, and nothing tells when that is over
        if (!missing || !sessions.find(this.id) || ++unknown > UNKNOWN) {
          this.problem = reason(error)
          this.loading = false
          if (missing) {
            this.#gone = true
            return
          }
        }
      }
      await pause(backoff(failures++), signal)
    }
  }

  async #load() {
    const page = await call<Page>('GET', `${session(this.id)}/messages?limit=60&turns=2&${COMPACT}`)
    if (this.#stop.signal.aborted) return
    this.#incoming = []
    this.items = page.items.map((i) => adoptItem(this.#host, i))
    this.older = page.nextCursor
    this.#offset = this.#arriving = page.byteOffset
    this.loading = false
    this.#settle(page.items)
  }

  /** The page before; a page that is on its way already is the one. */
  loadOlder(limit = 60) {
    return (this.#paging ??= this.#page(limit).finally(() => (this.#paging = undefined)))
  }

  async #page(limit: number) {
    const [first] = this.items
    if (this.older === undefined || !first) return
    this.loadingOlder = true
    try {
      const path = `${session(this.id)}/messages?limit=${limit}&before=${this.older}&beforeId=${encodeURIComponent(first.id)}`
      const page = await call<Page>('GET', `${path}&${COMPACT}`)
      const known = new Set(this.items.map((i) => i.id))
      this.items = [...page.items.filter((i) => !known.has(i.id)).map((i) => adoptItem(this.#host, i)), ...this.items]
      this.older = page.nextCursor
    } catch (error) {
      if (error instanceof ApiError && error.status === 410) await this.#load().catch(() => {})
      else throw error
    } finally {
      this.loadingOlder = false
    }
  }

  #take(frame: any) {
    switch (frame.type) {
      case 'item':
        if (frame.byteOffset > this.#arriving) {
          this.#offset = this.#arriving
          this.#arriving = frame.byteOffset
        }
        this.#incoming.push(adoptItem(this.#host, frame.item))
        this.#flush ||= setTimeout(() => {
          this.#flush = 0
          const items = this.#incoming
          this.#incoming = []
          const known = new Set(this.items.map((i) => i.id))
          this.items = merge(this.items, items)
          this.#takenUp(items.filter((i) => !known.has(i.id)))
          this.#settle(items)
        }, 30) as unknown as number
        break
      case 'ready':
        this.#offset = this.#arriving = frame.byteOffset
        break
      case 'draft':
        this.terminalDraft = frame.text ?? ''
        break
      case 'state':
        this.pane = {
          state: frame.state ?? null,
          modal: frame.modal ?? null,
          dialog: frame.dialog ?? null,
          paneError: frame.paneError ?? null,
          compacting: frame.compacting === true,
          canBackground: frame.canBackground === true,
          queued: frame.queueSize ?? frame.queue?.length ?? 0,
        }
        this.#queued(this.#taken.without(frame.queue ?? [], true), frame.state === 'working')
        break
    }
  }

  /** What the agent holds says better than the answer to a send whether ours waits. */
  #queued(queue: string[], working: boolean) {
    this.#queue = queue
    const left = [...queue]
    for (const o of this.outgoing) {
      if (o.state === 'sending') continue
      const at = left.findIndex((q) => isSent(o, q))
      if (at >= 0) {
        left.splice(at, 1)
        Object.assign(o, { state: 'queued', note: undefined, held: true })
      } else if (o.state === 'queued' && (o.held || !working)) {
        // Taken up: the transcript shows it in a moment
        o.state = 'sent'
        this.#fade(o.id)
      }
    }
  }

  /** What the conversation shows now no longer waits, though the news of the queue comes later. */
  #takenUp(items: Item[]) {
    for (const item of items) {
      if (item.kind !== 'user' || !this.#taken.add(item.text, this.#queue)) continue
      this.#queue = this.#taken.without(this.#queue)
      setTimeout(() => this.#taken.forget(item.text), 10_000)
    }
  }

  /** Commands such as /compact never show up as a prompt. */
  #fade(id: string) {
    setTimeout(() => { if (this.outgoing.find((o) => o.id === id)?.state === 'sent') this.drop(id) }, 10_000)
  }

  /** A prompt of ours that the transcript shows needs no stand-in. */
  #settle(items: Item[]) {
    for (const item of items) {
      if (item.kind !== 'user' || !this.outgoing.length) continue
      const i = this.outgoing.findIndex((o) => isSent(o, item.text))
      if (i >= 0) this.outgoing.splice(i, 1)
    }
  }

  /** Resolves to a problem when nothing was sent, so that the text can go back into the composer. */
  async send(text: string, replaces?: string, files: Attachment[] = []): Promise<string | undefined> {
    const id = newId()
    this.outgoing.push({ id, text, state: 'sending', files })
    try {
      const images = files.map((f) => f.id!)
      const body = { text, images, operationId: id, clearFirst: true, replaces }
      this.#sent(id, await call<Delivery>('POST', `${session(this.id)}/send`, body))
    } catch (error) {
      return error instanceof Unreachable ? this.#lookUp(id) : this.#failed(id, error)
    }
  }

  /** The answer to a send got lost: the daemon remembers what became of it. */
  async #lookUp(id: string): Promise<string | undefined> {
    const { signal } = this.#stop
    this.#mark(id, 'sending', 'Connection lost. Checking whether it arrived.')
    for (let tries = 0; !signal.aborted; tries++) {
      await pause(backoff(tries), signal)
      try {
        const found = await call<any>('GET', daemon(this.#host, `operations/${id}`))
        if (found.state === 'sent') return void this.#sent(id, found.result)
        if (found.state === 'failed') {
          const { message, code, duplicateRisk } = found.error
          return this.#failed(id, new ApiError(502, message, code, duplicateRisk))
        }
      } catch (error) {
        // Never arrived, unless the daemon says nothing about sends at all
        if (error instanceof ApiError && error.code === 'operation_unknown') return this.#failed(id, error)
      }
    }
  }

  #sent(id: string, delivery: Delivery) {
    this.#mark(id, delivery.queued ? 'queued' : 'sent')
    this.#queued(this.#queue, delivery.queued || this.pane?.state === 'working')
    this.#fade(id)
  }

  #failed(id: string, error: unknown): string | undefined {
    if (error instanceof ApiError && error.duplicateRisk) return void this.#mark(id, 'unsure', reason(error))
    this.drop(id)
    if (error instanceof ApiError && error.code === 'operation_unknown') return 'Not sent: the connection was lost.'
    return `Not sent: ${reason(error)}`
  }

  #mark(id: string, state: Outgoing['state'], note?: string) {
    const entry = this.outgoing.find((o) => o.id === id)
    if (entry) Object.assign(entry, { state, note })
  }

  drop(id: string) {
    this.outgoing = this.outgoing.filter((o) => o.id !== id)
  }

  respond(action: string, more: object = {}) {
    return call('POST', `${session(this.id)}/respond`, { action, ...more })
  }
}
