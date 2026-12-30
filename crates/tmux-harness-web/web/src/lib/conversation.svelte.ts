import { ApiError, Down, away, backoff, call, listen, newId, pause, reason, session } from './api'
import type { Entry, Kept } from './deliver'
import { givenBack, idsFor, inOrder, Taken, type Pending } from './queue'
import { forget, keep, queuedFor, type Queued } from './queued'
import { sameUpload } from './attachment'
import { adoptItem, at, hostOf } from './hosts'
import { clock, offline } from './offline.svelte'
import { outbox, type Refusal } from './outbox.svelte'
import { sessions } from './sessions.svelte'
import { near } from './near.svelte'
import { merge, samePrompt } from './timeline'
import type { Delivery, Dialog, Item, Page, State } from './types'
import { type Attachment, toSend } from './uploads.svelte'

const COMPACT = 'compact=1&maxBody=600'
/** How often to ask again for a conversation that is listed and yet unknown. */
const UNKNOWN = 6

export interface Outgoing {
  id: string
  text: string
  /** Until `sent` or `queued` it is in the outbox. */
  state: 'waiting' | 'sending' | 'sent' | 'queued' | 'unsure' | 'failed'
  note?: string
  code?: string
  files?: Kept[]
  /** In the outbox: it was sent, and what became of it is not known yet. */
  tried?: boolean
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
  /** Whether what waits can be handed to the running turn, and how. */
  sendNow?: SendNow
  /** Whether what waits can be taken back to edit it, and how. */
  takeBack?: TakeBack
}

/** `all`: one key sends them all; `each`: one by one, by their ids in the order of the queue. */
export type SendNow = { scope: 'all'; interrupts?: boolean } | { scope: 'each'; ids: (string | null)[] }

export type TakeBack = { scope: 'all' } | { scope: 'each'; ids: (string | null)[] }

/** One open conversation: its items, what its pane shows, and what we sent. */
export class Conversation {
  items = $state.raw<Item[]>([])
  /** Position of the oldest item we have, while there are older ones. */
  older = $state<number>()
  loading = $state(true)
  loadingOlder = $state(false)
  problem = $state('')
  /** The problem is only that nobody answers; it is tried again. */
  away = $state(false)
  /** Null until the daemon told. */
  pane = $state.raw<Pane | null>(null)
  /** What stands unsent in the agent's own composer. */
  terminalDraft = $state('')
  outgoing = $state<Outgoing[]>([])
  /** The prompts that wait in the agent's own queue, whoever sent them. */
  #queue = $state.raw<string[]>([])
  /** The queue as told, which the ids of `sendNow` and `takeBack` are in the order of. */
  #told = $state.raw<string[]>([])
  #taken = new Taken(samePrompt)
  /** Those of an earlier visit, until the agent tells whether they still wait. */
  #earlier: Queued[] = []
  /** What the agent has not got to yet, in the order it will. */
  pending: Pending<Outgoing>[] = $derived.by(() => [
    ...this.#withIds(inOrder(this.#queue, [
      ...this.outgoing,
      ...outbox.of(this.id).map(({ id, text, state, note, code, files, tried }): Outgoing => ({ id, text, files, note, code, tried: !!tried, state: outbox.busy.includes(id) ? 'sending' : state })),
    ], isSent)),
  ])
  #withIds(list: Pending<Outgoing>[]) {
    const ids = (how?: SendNow | TakeBack) => (how?.scope === 'each' ? idsFor(this.#queue, this.#told, how.ids) : [])
    const send = ids(this.pane?.sendNow)
    const take = ids(this.pane?.takeBack)
    return list.map((p, n) => ({ ...p, send: send[n], take: take[n] }))
  }
  /** The row that a button for all of them goes on: the last of the agent's own queue. */
  get lastQueued() { return this.#queue.length ? this.#queue.length - 1 : undefined }
  /** What is shown was kept in this browser: there is no connection yet. */
  asOf = $state<number>()

  #host: string
  #stop = new AbortController()
  #paging?: Promise<void>
  #gone = false
  #incoming: Item[] = []
  #flush = 0
  #offset = 0
  /** Offset of the batch that is arriving; it is complete once a later one starts. */
  #arriving = 0

  readonly id: string

  constructor(
    id: string,
    readonly onReplaced: (now: string) => void,
  ) {
    this.id = id
    this.#host = hostOf(id)
    outbox.views.set(id, this.#shows)
    void queuedFor(id).then((found) => {
      this.#earlier = found
      if (this.pane) this.#queued(this.#queue, this.pane.state === 'working')
    })
    const seen = near.of(id)
    if (sessions.on(this.#host)?.link !== 'live') void this.#recall()
    else if (seen) {
      this.items = seen
      this.loading = false
    }
    void this.#follow()
  }

  /** The daemon lists it again: one that was just reopened is unknown for a moment. */
  listed() {
    if (!this.#gone) return
    this.#gone = false
    void this.#follow()
  }

  #shows = (entry: Entry, delivery: Delivery) => this.#sent(entry, delivery)

  /** As it was last seen here, until the daemon answers. */
  async #recall() {
    const kept = await offline.talk(this.id)
    if (!kept || this.items.length || !this.loading || this.#stop.signal.aborted) return
    this.items = kept.items
    this.asOf = kept.at
    this.loading = false
  }

  #keeping: ReturnType<typeof setTimeout> | undefined
  #keep(soon = 3000) {
    this.#keeping ??= setTimeout(() => {
      this.#keeping = undefined
      if (!this.asOf) void offline.keep(this.id, this.items)
    }, soon)
  }

  close() {
    if (!this.asOf && !this.problem) near.put(this.id, this.items)
    if (outbox.views.get(this.id) === this.#shows) outbox.views.delete(this.id)
    if (this.#keeping) {
      clearTimeout(this.#keeping)
      if (!this.asOf) void offline.keep(this.id, this.items)
    }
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
          if (!missing) await this.#recall()
          this.away = away(error)
          const what = error instanceof Down ? error.message : 'No connection.'
          if (this.away && this.asOf) this.problem = `${what} This is from ${clock(this.asOf)}. What you send goes out once it is back.`
          // A restart is over in a moment, and what is shown stays good
          else if (!this.away || !this.items.length || failures > 2) this.problem = this.away && !(error instanceof Down) ? reason(error) : `${reason(error)}${this.away ? `${/[.!?]$/.test(reason(error)) ? '' : '.'} Trying again.` : ''}`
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
    this.asOf = undefined
    this.#settle(page.items)
    this.#keep()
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
          this.#settle(items, true)
          this.#keep()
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
          sendNow: frame.sendNow,
          takeBack: frame.takeBack,
        }
        this.#told = frame.queue ?? []
        this.#queued(this.#taken.without(frame.queue ?? [], true), frame.state === 'working')
        break
    }
  }

  /** What the agent holds says better than the answer to a send whether ours waits. */
  #queued(queue: string[], working: boolean) {
    this.#queue = queue
    const left = [...queue]
    if (this.pane) {
      for (const e of this.#earlier) {
        if (this.outgoing.some((o) => o.id === e.id)) continue
        if (queue.some((q) => isSent(e, q))) this.outgoing.push({ ...e, state: 'queued', held: true })
        else void forget(e.id)
      }
      this.#earlier = []
    }
    // One whose send was not confirmed: the queue has it, so it arrived
    for (const { id, text, files, state, tried } of outbox.of(this.id)) {
      if (state !== 'unsure' || !tried || !queue.some((q) => isSent({ text, files }, q)) || this.outgoing.some((o) => o.id === id)) continue
      void outbox.take(id)
      this.outgoing.push({ id, text, files, state: 'queued', held: true })
    }
    for (const o of this.outgoing) {
      const at = left.findIndex((q) => isSent(o, q))
      if (at >= 0) {
        left.splice(at, 1)
        Object.assign(o, { state: 'queued', note: undefined, held: true })
        if (o.files?.length) void keep(this.id, { id: o.id, text: o.text, files: o.files })
      } else if (o.state === 'queued' && !this.#taking && (o.held || !working)) {
        // Taken up: the transcript shows it in a moment
        o.state = 'sent'
        void forget(o.id)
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
  #settle(items: Item[], live = false) {
    const ours = outbox.of(this.id)
    for (const item of items) {
      if (item.kind !== 'user') continue
      const when = item.timestamp ? Date.parse(item.timestamp) : live ? Date.now() : 0
      if (ours.some((e) => isSent(e, item.text) && outbox.seen(e, when))) continue
      const i = this.outgoing.findIndex((o) => isSent(o, item.text))
      if (i >= 0) for (const { id } of this.outgoing.splice(i, 1)) void forget(id)
    }
  }

  /** Resolves to a problem when the agent did not take it, so that the text can go back into the composer. */
  async send(text: string, replaces?: string, files: Attachment[] = [], now?: boolean, force?: boolean): Promise<Refusal | undefined> {
    const kept: Kept[] = []
    for (const { name, file, thumb, id, path } of files) {
      const out = await toSend(file)
      const data = await out.arrayBuffer().catch(() => undefined)
      if (!data) return { note: `Not sent: ${name} cannot be read any more. Attach it again.` }
      kept.push({ name: out === file ? name : out.name, type: out.type, data, thumb, id, path, up: id ? Date.now() : undefined })
    }
    return outbox.add(this.id, text, replaces, kept, now, force)
  }

  /** It is out of the outbox; until the transcript shows it, it stands here. */
  #sent({ id, text, files }: Entry, delivery: Delivery) {
    this.outgoing.push({ id, text, files, state: delivery.queued ? 'queued' : 'sent' })
    this.#queued(this.#queue, delivery.queued || this.pane?.state === 'working')
    this.#fade(id)
  }

  /** Hands what waits in the agent's queue to the running turn: that one, or all. Resolves to why not. */
  async sendQueued(id?: string): Promise<string | undefined> {
    try {
      await call('POST', `${session(this.id)}/queue/send`, id ? { id } : {})
    } catch (error) {
      return reason(error)
    }
  }

  /** They are leaving the queue for the prompt box: the news of that does not mean that the agent took them up. */
  #taking = false

  /**
   * Takes back what waits in the agent's queue, to edit it: that one, or all. They are nowhere else then, so a lost
   * answer is asked for again.
   */
  async takeQueued(id?: string): Promise<{ text: string; files: Kept[]; lost: number } | { problem: string }> {
    const operationId = newId()
    this.#taking = true
    try {
      for (let failures = 0; ; ) {
        try {
          const { prompts } = await call<{ prompts: string[] }>('POST', `${session(this.id)}/queue/take`, { id, operationId })
          const back = givenBack(prompts, this.outgoing.filter((o) => o.state === 'queued'), isSent)
          for (const o of back.from) this.drop(o.id)
          this.#queue = this.#taken.without(prompts.reduce((left, p) => {
            const at = left.findIndex((q) => samePrompt(q, p))
            return at < 0 ? left : left.toSpliced(at, 1)
          }, this.#queue))
          return { text: back.text, files: back.from.flatMap((o) => o.files ?? []), lost: back.lost }
        } catch (error) {
          // Also when another conversation is looked at by now
          if (!away(error) || failures > 8) return { problem: reason(error) }
          await pause(backoff(failures++))
        }
      }
    } finally {
      this.#taking = false
      this.#queued(this.#queue, this.pane?.state === 'working')
    }
  }

  drop(id: string) {
    void forget(id)
    this.outgoing = this.outgoing.filter((o) => o.id !== id)
  }

  respond(action: string, more: object = {}) {
    return call('POST', `${session(this.id)}/respond`, { action, ...more })
  }
}
