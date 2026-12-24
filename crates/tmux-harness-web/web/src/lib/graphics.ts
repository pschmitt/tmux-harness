// kitty's graphics protocol for xterm.js, which has none: https://sw.kovidgoyal.net/kitty/graphics-protocol/
//
// Inside tmux, programs send a picture through to the terminal and print placeholder characters where it
// goes, which say by their colour and marks which cell of which picture they stand for. tmux moves and
// clears them like any text. Those are drawn here, on a canvas over the text. A picture that is to be shown
// at the cursor is handed on as an inline image of iTerm2, which @xterm/addon-image keeps in the cells.
// Not here: animations (their first frame is shown), and pictures from files or shared memory, which a page
// cannot read.
import type { Terminal } from '@xterm/xterm'

const PLACEHOLDER = 0x10eeee
/** The marks that count rows and columns, from kitty's rowcolumn-diacritics.txt: starts of runs and their lengths. */
const MARKS = marks(
  '305 30d.2 310 312 33d.3 346 34a.3 350.3 357 35b 363.d 483.5 592.4 597.3 59c.6 5a8.2 5ab.2 5af 5c4 610.8 657.5 65d.2 6d6.7 6df.4 6e4 6e7.2 6eb.2 730 732.2 735.2 73a 73d 73f.3 743 745 747 749.2 7eb.7 7f3 816.4 81b.9 825.3 829.5 951 953.2 f82.2 f86.2 135d.3 17dd 193a 1a17 1a75.8 1b6b 1b6d.7 1cd0.3 1cda.2 1ce0 1dc0.2 1dc3.7 1dcb.2 1dd1.16 1dfe 20d0.2 20d4.4 20db.2 20e1 20e7 20e9 20f0 2cef.3 2de0.20 a66f a67c.2 a6f0.2 a8e0.12 aab0 aab2.2 aab7.2 aabe.2 aac1 fe20.7 10a0f 10a38 1d185.5 1d1aa.4 1d242.3',
)
export function marks(runs: string): Map<number, number> {
  const found = new Map<number, number>()
  for (const run of runs.split(' ')) {
    const [first, length = '1'] = run.split('.')
    for (let i = 0; i < parseInt(length, 16); i++) found.set(parseInt(first!, 16) + i, found.size)
  }
  return found
}
export const markCount = MARKS.size

/**
 * The marks as they are kept in the terminal's cells. xterm.js takes the newer ones of kitty's for characters
 * with a cell of their own; the variation selectors, and the oldest marks, are none in every version.
 */
export const kept = (mark: number) => (mark < 240 ? 0xe0100 + mark : 0x300 + mark - 240)
const markOf = (point: number) => {
  const mark = point >= 0xe0100 ? point - 0xe0100 : point - 0x300 + 240
  return mark >= 0 && mark < markCount ? mark : undefined
}

/** Which cell of which picture; what a placeholder leaves out follows from the one to its left. */
export interface Tile { id: number; row: number; col: number }
export function tile(chars: string, color: number, left?: Tile): Tile | undefined {
  const points = Array.from(chars, (c) => c.codePointAt(0)!)
  if (points[0] !== PLACEHOLDER) return
  const [row, col, high] = points.slice(1).map(markOf)
  const same = left && (left.id & 0xffffff) === color && (row === undefined || row === left.row) && (col === undefined || col === left.col + 1)
  if (same && high === undefined) return { id: left.id, row: left.row, col: left.col + 1 }
  return { id: (high ?? 0) * 0x1000000 + color, row: row ?? 0, col: col ?? 0 }
}

/** Without the placeholders, for text that is copied. */
export const withoutTiles = (text: string) => text.replace(/\u{10eeee}\p{M}*/gu, '')

/** The largest part of a command that is kept; programs cut a picture into pieces of 4 KiB. */
const COMMAND = 32 << 20
const ESC = 0x1b

/** Takes the commands out of the output: bytes for the terminal, and the commands as text, in their order. */
export class Splitter {
  /** The start of a command, or of what may become one. */
  #held: Uint8Array[] = []
  #size = 0
  #inside = false

  feed(chunk: Uint8Array): (Uint8Array | string)[] {
    const out: (Uint8Array | string)[] = []
    let data = chunk
    if (!this.#inside && this.#held.length) data = this.#take(chunk)
    let from = 0
    while (from < data.length) {
      if (this.#inside) {
        // ESC \ may be cut in two
        const last = this.#held.at(-1)
        const cut = last?.at(-1) === ESC && data[from] === 0x5c && from === 0
        let end = cut ? 0 : from
        if (!cut) while (end < data.length && !(data[end] === ESC && data[end + 1] === 0x5c)) end++
        this.#hold(data.subarray(from, end))
        if (!cut && end >= data.length) return out
        const command = this.#take()
        this.#inside = false
        if (command.length) out.push(new TextDecoder('latin1').decode(cut ? command.subarray(0, -1) : command))
        from = cut ? 1 : end + 2
        continue
      }
      let start = data.indexOf(ESC, from)
      while (start >= 0 && !(maybe(data[start + 1], 0x5f) && (data[start + 1] === undefined || maybe(data[start + 2], 0x47)))) start = data.indexOf(ESC, start + 1)
      if (start < 0) {
        out.push(data.subarray(from))
        return out
      }
      if (start > from) out.push(data.subarray(from, start))
      if (start + 2 >= data.length) {
        this.#hold(data.subarray(start))
        return out
      }
      this.#inside = true
      from = start + 3
    }
    return out
  }

  reset() {
    this.#take()
    this.#inside = false
  }

  #hold(part: Uint8Array) {
    if (!part.length) return
    this.#size += part.length
    // Too much: it goes on being swallowed, and is none in the end
    if (this.#size > COMMAND) this.#held = [part.slice(-1)]
    else this.#held.push(part.slice())
  }

  #take(then?: Uint8Array): Uint8Array {
    const parts = then ? [...this.#held, then] : this.#size > COMMAND ? [] : this.#held
    const all = new Uint8Array(parts.reduce((n, p) => n + p.length, 0))
    let at = 0
    for (const p of parts) {
      all.set(p, at)
      at += p.length
    }
    this.#held = []
    this.#size = 0
    return all
  }
}
const maybe = (byte: number | undefined, wanted: number) => byte === undefined || byte === wanted

const HIDE = [0x1b, 0x5b, 0x38, 0x6d]
const SHOW = [0x1b, 0x5b, 0x32, 0x38, 0x6d]

/**
 * Writes placeholders as hidden text. A font has no glyphs for them and their marks, so there would be a
 * box for each, wider than the cell and over what comes after it. Their marks become those of `kept`.
 */
export class Concealer {
  /** One was there. */
  seen = false
  #hidden = false
  /** A character that is cut in two. */
  #cut: Uint8Array = new Uint8Array(0)

  feed(chunk: Uint8Array): Uint8Array {
    if (!this.#cut.length && !this.#hidden && chunk.indexOf(0xf4) < 0) return chunk
    const data = this.#cut.length ? new Uint8Array([...this.#cut, ...chunk]) : chunk
    this.#cut = new Uint8Array(0)
    const out: number[] = []
    for (let i = 0; i < data.length; ) {
      const lead = data[i]!
      const length = lead < 0xc0 ? 1 : lead < 0xe0 ? 2 : lead < 0xf0 ? 3 : 4
      if (i + length > data.length) {
        this.#cut = data.slice(i)
        break
      }
      let point = length === 1 ? lead : lead & (0xff >> (length + 1))
      for (let n = 1; n < length; n++) point = (point << 6) | (data[i + n]! & 0x3f)
      if (point === PLACEHOLDER) {
        this.seen = true
        if (!this.#hidden) out.push(...HIDE)
        this.#hidden = true
      } else if (this.#hidden && point !== 8 && !MARKS.has(point)) {
        // tmux goes back with BS to add the marks
        out.push(...SHOW)
        this.#hidden = false
      }
      const mark = this.#hidden ? MARKS.get(point) : undefined
      if (mark !== undefined) out.push(...new TextEncoder().encode(String.fromCodePoint(kept(mark))))
      else for (let n = 0; n < length; n++) out.push(data[i + n]!)
      i += length
    }
    return Uint8Array.from(out)
  }

  reset() {
    this.#hidden = false
    this.#cut = new Uint8Array(0)
  }
}

/** `a=T,i=7;BASE64` */
export function parse(command: string): { keys: Record<string, string>; data: string } {
  const at = command.indexOf(';')
  const control = at < 0 ? command : command.slice(0, at)
  const keys = Object.fromEntries(control.split(',').map((pair) => pair.split('=', 2)).filter((p) => p.length === 2)) as Record<string, string>
  return { keys, data: at < 0 ? '' : command.slice(at + 1) }
}

/** A number and nothing else: ids are sent back, and what is sent back is typed into the pane. */
export const number = (keys: Record<string, string>, key: string) => (/^\d{1,10}$/.test(keys[key] ?? '') ? Number(keys[key]) : 0)

interface Picture {
  bitmap: ImageBitmap
  /** The cells it fills, when shown by placeholders. */
  cells?: { cols: number; rows: number }
}

/** All that is kept, in pixels of 4 bytes. */
const PIXELS = 32 << 20
const LARGEST = 16 << 20

const bytes = (base64: string) => Uint8Array.from(atob(base64), (c) => c.charCodeAt(0))
function base64(data: Uint8Array): string {
  let text = ''
  for (let i = 0; i < data.length; i += 0x8000) text += String.fromCharCode(...data.subarray(i, i + 0x8000))
  return btoa(text)
}

export class Graphics {
  #splitter = new Splitter()
  #concealer = new Concealer()
  #pictures = new Map<number, Picture>()
  /** A picture that arrives in pieces: the keys are those of the first. */
  #pending?: { keys: Record<string, string>; data: string[]; size: number }
  #numbers = new Map<number, number>()
  #canvas = document.createElement('canvas')
  /** A placeholder was seen: from then on the screen is searched. */
  #tiles = false
  /** Output waits here while a picture before it is made. */
  #waiting: (Uint8Array | string)[] = []
  #busy = false
  #ended = false
  /** Counts the connections: what is made for the last one is not shown in the next. */
  #turn = 0

  /** `forget` drops the pictures that are in cells. */
  constructor(readonly term: Terminal, readonly reply: (text: string) => void, readonly forget: () => void) {
    this.#canvas.className = 'pictures'
    term.element?.querySelector('.xterm-screen')?.append(this.#canvas)
    term.onRender(({ start, end }) => this.#draw(start, end))
  }

  write(chunk: Uint8Array) {
    const pieces = this.#splitter.feed(chunk)
    if (this.#busy) this.#waiting.push(...pieces)
    else void this.#run(pieces)
  }

  /**
   * Another connection: nothing of the last one goes on, and tmux draws anew. Until `ready`, the size has to
   * stay: xterm.js does not shrink the alternate screen before its first use, and later mixes up its lines.
   */
  reset(ready: () => void) {
    this.#turn++
    this.#splitter.reset()
    this.#concealer.reset()
    this.#pending = undefined
    this.#waiting = []
    this.term.reset()
    this.term.write('\x1b[?1049h', ready)
  }

  dispose() {
    this.#ended = true
    for (const id of [...this.#pictures.keys()]) this.#drop(id)
    this.#canvas.remove()
  }

  async #run(pieces: (Uint8Array | string)[]) {
    this.#busy = true
    this.#waiting = pieces
    for (let piece = this.#waiting.shift(); piece !== undefined && !this.#ended; piece = this.#waiting.shift()) {
      try {
        if (typeof piece !== 'string') {
          this.term.write(this.#concealer.feed(piece))
          this.#tiles ||= this.#concealer.seen
          continue
        }
        // No await without need: output is not to wait for a turn of its own
        const work = this.#command(piece)
        if (work) await work
      } catch (error) {
        console.warn('terminal output', error)
      }
    }
    this.#busy = false
  }

  #command(command: string): Promise<void> | undefined {
    let { keys, data } = parse(command)
    let first = this.#pending
    // Later pieces have no more than m, q and perhaps the id: anything else begins another picture
    if (first && (keys.a || keys.f) && (!keys.i || keys.i !== first.keys.i)) first = this.#pending = undefined
    if (first && keys.a !== 'd') {
      first.data.push(data)
      first.size += data.length
      if (first.size > COMMAND) {
        this.#pending = undefined
        return
      }
      if (keys.m === '1') return
      this.#pending = undefined
      return this.#act(first.keys, first.data)
    }
    if (keys.m === '1') {
      this.#pending = { keys, data: [data], size: data.length }
      return
    }
    return this.#act(keys, [data])
  }

  #act(keys: Record<string, string>, data: string[]): Promise<void> | undefined {
    const action = keys.a ?? 't'
    if (action === 'd') return this.#delete(keys)
    if (!'tTqp'.includes(action)) return
    const turn = this.#turn
    const answer = (message: string) => { if (turn === this.#turn) this.#answer(keys, message) }
    return this.#show(action, keys, data).then(
      () => answer('OK'),
      (error: unknown) => answer(error instanceof Refusal ? error.message : 'EINVAL:not a picture'),
    )
  }

  async #show(action: string, keys: Record<string, string>, data: string[]) {
    const turn = this.#turn
    let id = number(keys, 'i')
    const named = number(keys, 'I')
    if (named && !id) {
      id = action === 'p' ? (this.#numbers.get(named) ?? 0) : (Math.random() * 0xfffffffe + 1) >>> 0
      this.#numbers.set(named, id)
      keys.i = `${id}`
    }
    let picture = action === 'p' ? this.#pictures.get(id) : undefined
    if (action === 'p' && !picture) throw new Refusal('ENOENT:no such picture')
    if (!picture) {
      if ((keys.t ?? 'd') !== 'd') throw new Refusal('EBADF:only pictures sent directly')
      picture = { bitmap: await decode(keys, data) }
      if (action === 'q' || this.#ended) return picture.bitmap.close()
      if (id) this.#keep(id, picture)
    }
    if (action === 't') return
    const cols = number(keys, 'c')
    const rows = number(keys, 'r')
    if (keys.U === '1') {
      picture.cells = this.#cells(picture.bitmap, cols, rows)
      this.#tiles = true
      this.term.refresh(0, this.term.rows - 1)
      return
    }
    try {
      const image = await inline(picture.bitmap, keys, cols, rows)
      if (turn === this.#turn && !this.#ended) this.term.write(image)
    } finally {
      if (!id) picture.bitmap.close()
    }
  }

  #delete(keys: Record<string, string>): undefined {
    const what = keys.d ?? 'a'
    const id = number(keys, 'i') || (this.#numbers.get(number(keys, 'I')) ?? 0)
    if ('iInN'.includes(what)) this.#drop(id)
    // Placeholders are not theirs to delete: they are text
    else if ('aA'.includes(what)) this.forget()
    this.#pending = undefined
    this.term.refresh(0, this.term.rows - 1)
  }

  #answer(keys: Record<string, string>, message: string) {
    const [id, named, place] = [number(keys, 'i'), number(keys, 'I'), number(keys, 'p')]
    if (!id || number(keys, 'q') >= (message === 'OK' ? 1 : 2)) return
    this.reply(`\x1b_Gi=${id}${named ? `,I=${named}` : ''}${place ? `,p=${place}` : ''};${message}\x1b\\`)
  }

  #keep(id: number, picture: Picture) {
    this.#drop(id)
    this.#pictures.set(id, picture)
    let all = 0
    for (const { bitmap } of this.#pictures.values()) all += bitmap.width * bitmap.height
    for (const [old, { bitmap }] of this.#pictures) {
      if (all <= PIXELS || old === id) break
      all -= bitmap.width * bitmap.height
      this.#drop(old)
    }
  }

  #drop(id: number) {
    this.#pictures.get(id)?.bitmap.close()
    this.#pictures.delete(id)
  }

  /** The size of a cell, in CSS pixels. */
  get #cell() {
    // Not clientWidth, which is rounded
    const screen = this.#canvas.parentElement?.getBoundingClientRect()
    return { width: (screen?.width ?? 0) / this.term.cols || 9, height: (screen?.height ?? 0) / this.term.rows || 18 }
  }

  #cells({ width, height }: ImageBitmap, cols: number, rows: number) {
    const cell = this.#cell
    if (cols && !rows) rows = Math.ceil((cols * cell.width * height) / width / cell.height)
    if (rows && !cols) cols = Math.ceil((rows * cell.height * width) / height / cell.width)
    return { cols: cols || Math.ceil(width / cell.width), rows: rows || Math.ceil(height / cell.height) }
  }

  #draw(start: number, end: number) {
    if (!this.#tiles) return
    const { term } = this
    const cell = this.#cell
    const scale = devicePixelRatio
    const size = [Math.round(cell.width * term.cols * scale), Math.round(cell.height * term.rows * scale)] as const
    const pen = this.#canvas.getContext('2d')!
    if (this.#canvas.width !== size[0] || this.#canvas.height !== size[1]) {
      ;[this.#canvas.width, this.#canvas.height] = size
      start = 0
      end = term.rows - 1
    }
    pen.setTransform(scale, 0, 0, scale, 0, 0)
    const [top, bottom] = [start, end + 1].map((row) => Math.round(row * cell.height * scale) / scale) as [number, number]
    pen.clearRect(0, top, cell.width * term.cols + 1, bottom - top)
    const buffer = term.buffer.active
    const at = buffer.getNullCell()
    for (let y = start; y <= end; y++) {
      const line = buffer.getLine(buffer.viewportY + y)
      let run: { x: number; from: Tile; length: number } | undefined
      let left: Tile | undefined
      for (let x = 0; x <= term.cols; x++) {
        const read = x < term.cols ? line?.getCell(x, at) : undefined
        const here = read && tile(read.getChars(), read.isFgDefault() ? 0 : read.getFgColor(), left)
        if (run && !(here && left && here.id === left.id && here.row === left.row && here.col === left.col + 1)) {
          this.#stripe(pen, cell, run, y)
          run = undefined
        }
        if (here) run = run ? { ...run, length: run.length + 1 } : { x, from: here, length: 1 }
        left = here
      }
    }
  }

  /** Cells of one row next to each other that show one stripe of a picture. */
  #stripe(pen: CanvasRenderingContext2D, cell: { width: number; height: number }, run: { x: number; from: Tile; length: number }, y: number) {
    // Its edges on whole pixels of the screen: where two stripes meet within one, the text's ground shines through
    const whole = (at: number) => Math.round(at * devicePixelRatio) / devicePixelRatio
    const [x0, y0, x1, y1] = [whole(run.x * cell.width), whole(y * cell.height), whole((run.x + run.length) * cell.width), whole((y + 1) * cell.height)]
    const picture = this.#pictures.get(run.from.id)
    if (!picture?.cells) return
    const { bitmap, cells } = picture
    const [width, height] = [cells.cols * cell.width, cells.rows * cell.height]
    const fit = Math.min(width / bitmap.width, height / bitmap.height)
    const [w, h] = [bitmap.width * fit, bitmap.height * fit]
    pen.save()
    pen.beginPath()
    pen.rect(x0, y0, x1 - x0, y1 - y0)
    pen.clip()
    pen.drawImage(bitmap, (run.x - run.from.col) * cell.width + (width - w) / 2, (y - run.from.row) * cell.height + (height - h) / 2, w, h)
    pen.restore()
  }
}

class Refusal extends Error {}

/** At the cursor, as an image of iTerm2's. */
async function inline(bitmap: ImageBitmap, keys: Record<string, string>, cols: number, rows: number): Promise<string> {
  const [x, y] = [number(keys, 'x'), number(keys, 'y')]
  const canvas = document.createElement('canvas')
  canvas.width = Math.max(0, Math.min(number(keys, 'w') || bitmap.width, bitmap.width - x))
  canvas.height = Math.max(0, Math.min(number(keys, 'h') || bitmap.height, bitmap.height - y))
  if (!canvas.width || !canvas.height) throw new Refusal('EINVAL:no such part')
  canvas.getContext('2d')!.drawImage(bitmap, -x, -y)
  const blob = await new Promise<Blob | null>((done) => canvas.toBlob(done))
  if (!blob) throw new Refusal('EINVAL:not a picture')
  const png = new Uint8Array(await blob.arrayBuffer())
  const size = `width=${cols || 'auto'};height=${rows || 'auto'};preserveAspectRatio=${cols && rows ? 0 : 1}`
  const image = `\x1b]1337;File=inline=1;size=${png.length};${size}:${base64(png)}\x07`
  return keys.C === '1' ? `\x1b7${image}\x1b8` : image
}

async function decode(keys: Record<string, string>, data: string[]): Promise<ImageBitmap> {
  // Each piece may have an end of its own
  const parts = data.map(bytes)
  let blob = new Blob(parts, { type: 'image/png' })
  if (keys.o === 'z') blob = await inflated(blob)
  if (keys.f === '100') {
    // Its header says how large it gets, before all of that is unpacked
    const head = new DataView(await blob.slice(0, 24).arrayBuffer())
    if (head.byteLength < 24 || head.getUint32(0) !== 0x89504e47) throw new Refusal('EINVAL:not a PNG')
    if (head.getUint32(16) * head.getUint32(20) > LARGEST) throw new Refusal('EFBIG:too large')
    return createImageBitmap(blob)
  }
  const [width, height] = [number(keys, 's'), number(keys, 'v')]
  const depth = keys.f === '24' ? 3 : 4
  if (!(width > 0 && height > 0)) throw new Refusal('EINVAL:no size')
  if (width * height > LARGEST) throw new Refusal('EFBIG:too large')
  const raw = new Uint8Array(await blob.arrayBuffer())
  if (raw.length < width * height * depth) throw new Refusal('ENODATA:too little data')
  const pixels = new Uint8ClampedArray(width * height * 4)
  if (depth === 4) pixels.set(raw.subarray(0, pixels.length))
  else {
    for (let i = 0, o = 0; o < pixels.length; i += 3, o += 4) {
      pixels[o] = raw[i]!
      pixels[o + 1] = raw[i + 1]!
      pixels[o + 2] = raw[i + 2]!
      pixels[o + 3] = 255
    }
  }
  return createImageBitmap(new ImageData(pixels, width, height))
}

/** Unpacked, but no more than a picture may have. */
async function inflated(blob: Blob): Promise<Blob> {
  const reader = blob.stream().pipeThrough(new DecompressionStream('deflate')).getReader()
  const parts: Uint8Array<ArrayBuffer>[] = []
  let size = 0
  for (;;) {
    const { done, value } = await reader.read()
    if (done) return new Blob(parts, { type: 'image/png' })
    size += value.length
    if (size > LARGEST * 4) {
      void reader.cancel()
      throw new Refusal('EFBIG:too large')
    }
    parts.push(value)
  }
}
