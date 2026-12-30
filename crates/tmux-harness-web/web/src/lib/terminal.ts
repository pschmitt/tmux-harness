import { FitAddon } from '@xterm/addon-fit'
import { ImageAddon } from '@xterm/addon-image'
import { WebLinksAddon } from '@xterm/addon-web-links'
import { WebglAddon } from '@xterm/addon-webgl'
import { Terminal, type ITheme } from '@xterm/xterm'
import '@xterm/xterm/css/xterm.css'
import { account } from './account.svelte'
import { address, take } from './dial'
import { backoff, pause } from './api'
import { Graphics, withoutTiles } from './graphics'
import { FREE, macroBytes, prefixBytes, typed, type Held } from './keys'

export type Link = 'connecting' | 'live' | 'lost' | 'ended'

/** What the gateway says of the window besides its output. */
export interface View { cols: number; shown: number; mode: boolean }

export const sizeOf = (size: number) => Math.min(28, Math.max(8, size))

const FONT = "'Atkinson Hyperlegible Mono Variable', 'Nerd Symbols', ui-monospace, monospace"

const family = (own: string) => (own ? `'${own}', ${FONT}` : FONT)

const NAMES = ['black', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan', 'white']

/** The theme's colours for terminals (app.css). */
function colours(): ITheme {
  const look = getComputedStyle(document.documentElement)
  const of = (name: string) => look.getPropertyValue(`--${name}`).trim()
  const bright = (name: string) => `bright${name[0]!.toUpperCase()}${name.slice(1)}`
  return {
    background: of('paper'), foreground: of('ink'), cursor: of('cursor'), cursorAccent: of('paper'), selectionBackground: of('marked'),
    ...Object.fromEntries(NAMES.flatMap((name, i) => [[name, of(`c${i}`)], [bright(name), of(`c${i + 8}`)]])),
  }
}

/**
 * The page's policy allows no inline styles, and xterm.js writes its own into
 * <style> elements. A sheet made by script is allowed, so theirs go into one,
 * and a <meta> takes the element's place: even an empty <style> is a violation.
 */
function adoptStyles() {
  const create = document.createElement
  document.createElement = function (this: Document, name: string, options?: ElementCreationOptions) {
    const element = create.call(document, name === 'style' ? 'meta' : name, options)
    if (name === 'style') {
      const sheet = new CSSStyleSheet()
      let text = ''
      Object.defineProperty(element, 'textContent', { get: () => text, set: (css: string) => sheet.replaceSync((text = css)) })
      Object.defineProperty(element, 'sheet', { get: () => sheet })
      element.remove = () => {
        document.adoptedStyleSheets = document.adoptedStyleSheets.filter((s) => s !== sheet)
        Element.prototype.remove.call(element)
      }
      document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet]
    }
    return element
  } as typeof document.createElement
}
adoptStyles()

const openLink = (uri: string) => {
  if (/^https?:\/\//i.test(uri)) window.open(uri, '_blank', 'noopener,noreferrer')
}

/** A terminal in `box` that shows a tmux window, and stays connected to it. */
export class WindowTerminal {
  #term: Terminal
  #graphics: Graphics
  #size = new FitAddon()
  #stop = new AbortController()
  #socket?: WebSocket
  #fit = false
  #gpu = false
  /** It is being reset, and keeps its size. */
  #starting = false
  /** The size the gateway knows. */
  #told?: { cols: number; rows: number; width: number; height: number }
  #resized: ResizeObserver
  /** The modifiers of the keys below the terminal: they hold for one key, locked ones until released. */
  held = FREE
  locked = FREE
  onHeld: () => void = () => {}
  onPrefix: (key: string) => void = () => {}
  onView: (view: View) => void = () => {}
  /** A finger stayed where it was. */
  onHold: () => void = () => {}
  /** Two fingers asked for another size of the text. */
  onZoom: (size: number) => void = () => {}
  onPalette: () => void = () => {}
  #prefix = ''
  /** The largest the page has been at this width: less, and a keyboard is up. */
  #room = { width: 0, height: 0 }
  /** That has happened, so this device tells of its keyboard. */
  #tells = false
  /** Its client shows another window now: tmux's `@3`. */
  onTurned: (window: string) => void = () => {}
  /** It shows nothing though it should: another one is needed, without the GPU. */
  onBlank: () => void = () => {}
  /** The keys for the other view of this window. */
  onSwitch: () => void = () => {}

  constructor(readonly box: HTMLElement, public window: string, look: { size: number; font: string; fit: boolean; gpu: boolean }, readonly onLink: (link: Link) => void) {
    this.#fit = look.fit
    this.#term = new Terminal({
      fontFamily: family(look.font), fontSize: look.size, theme: colours(), cursorBlink: true, scrollback: 0, allowProposedApi: true, macOptionIsMeta: true,
      linkHandler: { activate: (_, uri) => openLink(uri) },
    })
    this.#term.loadAddon(this.#size)
    this.#term.loadAddon(new WebLinksAddon((_, uri) => openLink(uri)))
    this.#term.open(box)
    // xterm.js asks for no correction, but Android's keyboards suggest other words all the same, "no suggestions" or
    // not. For an address Gboard offers only what was typed. The hint keeps Enter, which would be "next field"
    const field = this.#term.textarea!
    field.setAttribute('autocomplete', 'off')
    if (/Android/.test(navigator.userAgent)) {
      field.setAttribute('inputmode', 'email')
      field.setAttribute('enterkeyhint', 'enter')
    }
    try {
      if (look.gpu) {
        const gpu = new WebglAddon()
        gpu.onContextLoss(() => { this.#gpu = false; gpu.dispose(); this.#fill() })
        this.#term.loadAddon(gpu)
        this.#gpu = true
      }
    } catch {
      // Then it draws with elements
    }
    // The first icon has the browser fetch its font (fonts/symbols.css). What was drawn meanwhile is kept, without it
    document.fonts.addEventListener('loadingdone', (event) => {
      if (!event.fontfaces.some((face) => face.family.includes('Nerd Symbols'))) return
      this.redraw()
    }, { signal: this.#stop.signal })
    // Sixel, which tmux itself draws with, and iTerm2's. It answers how large a cell is, too
    const images = new ImageAddon({ showPlaceholder: false, storageLimit: 64 })
    this.#term.loadAddon(images)
    this.#graphics = new Graphics(this.#term, (text) => this.#send(text), () => images.reset())
    // What is copied in tmux lands in the clipboard here; reading it is not allowed
    this.#term.parser.registerOscHandler(52, (data) => {
      const encoded = data.slice(data.indexOf(';') + 1)
      if (encoded && encoded !== '?') {
        const bytes = Uint8Array.from(atob(encoded), (c) => c.charCodeAt(0))
        navigator.clipboard?.writeText(new TextDecoder().decode(bytes)).catch(() => {})
      }
      return true
    })
    this.#term.attachCustomKeyEventHandler((event) => {
      if (event.type === 'keydown' && event.ctrlKey && event.shiftKey && event.code === 'KeyC' && this.#term.hasSelection()) {
        event.preventDefault()
        void navigator.clipboard?.writeText(this.selection)
        return false
      }
      if (event.ctrlKey && event.shiftKey && !event.altKey && !event.metaKey && event.code === 'Space') {
        event.preventDefault()
        if (event.type === 'keydown') this.onPalette()
        return false
      }
      if (event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey && event.code === 'KeyT') {
        event.preventDefault()
        if (event.type === 'keydown') this.onSwitch()
        return false
      }
      return true
    })
    this.#term.onData((data) => this.#type(data))
    this.#term.onBinary((data) => this.#send(Uint8Array.from(data, (c) => c.charCodeAt(0))))
    // With a selection the right button is for the page's menu; tmux would open its own with it
    box.addEventListener('mousedown', (event) => {
      if (event.button === 2 && !event.shiftKey && this.#term.hasSelection()) event.stopPropagation()
    }, { capture: true, signal: this.#stop.signal })
    this.#resized = new ResizeObserver(() => this.#fill())
    this.#resized.observe(box)
    this.#wheel()
    this.#touch()
    this.#fill()
    void this.#follow()
  }

  focus() { this.#term.focus() }

  /** Whether the keyboard of a phone covers part of the page. */
  #covered() {
    const height = window.visualViewport?.height ?? innerHeight
    if (this.#room.width !== innerWidth) this.#room = { width: innerWidth, height }
    this.#room.height = Math.max(this.#room.height, height)
    const covered = height < this.#room.height - 150
    this.#tells ||= covered
    return covered
  }

  /** Shows the keyboard of a phone, or puts it away. */
  keyboard(wanted?: boolean) {
    const field = this.#term.textarea!
    if (wanted !== undefined) return wanted ? this.focus() : field.blur()
    if (document.activeElement !== field) return this.focus()
    const covered = this.#covered()
    field.blur()
    // Put away by the system, the field keeps the focus: then it is to come back
    if (this.#tells && !covered) this.focus()
  }

  /** Takes the size of the box. */
  #fill() {
    if (this.#starting) return
    this.#covered()
    // On the GPU a cell is as many whole pixels as fit into a letter, so up to one too few: letters touch
    const pen = document.createElement('canvas').getContext('2d')
    if (pen) {
      pen.font = `${this.#term.options.fontSize}px ${this.#term.options.fontFamily}`
      const width = pen.measureText('W').width * devicePixelRatio
      this.#term.options.letterSpacing = this.#gpu && width % 1 >= 0.4 ? 1 : 0
    }
    this.#size.fit()
    // Larger letters may fill the same number of cells
    const size = this.#cells
    if (JSON.stringify(size) !== JSON.stringify(this.#told)) this.#resize(size)
  }

  /** The size in cells, and in pixels: tmux scales Sixel images by those. */
  get #cells() {
    const screen = this.box.querySelector('.xterm-screen')?.getBoundingClientRect()
    const { cols, rows } = this.#term
    return { cols, rows, width: Math.round(screen?.width ?? 0), height: Math.round(screen?.height ?? 0) }
  }

  #resize(size = this.#cells) {
    this.#told = size
    this.#tell({ resize: size })
  }

  get selection() { return withoutTiles(this.#term.getSelection()) }

  paste(text: string) {
    this.#term.paste(text)
  }

  /** The visible screen as text. */
  get screen() {
    const buffer = this.#term.buffer.active
    const lines: string[] = []
    for (let y = 0; y < this.#term.rows; y++) {
      const line = buffer.getLine(buffer.viewportY + y)
      if (!line) continue
      const text = line.translateToString(!buffer.getLine(buffer.viewportY + y + 1)?.isWrapped)
      if (line.isWrapped && lines.length) lines[lines.length - 1] += text
      else lines.push(text)
    }
    return withoutTiles(lines.join('\n')).trimEnd()
  }

  /** Leaves tmux's history. */
  bottom() { this.#tell({ bottom: true }) }
  /** The next window of the tmux session, or the one before: `onTurned` tells which. */
  next(next: boolean) { this.#tell({ next }) }

  set fontSize(size: number) {
    this.#term.options.fontSize = size
    this.#fill()
  }

  /** After more of the font has come. */
  redraw() {
    this.#term.clearTextureAtlas()
    this.#term.refresh(0, this.#term.rows - 1)
  }

  /** After the page's theme changed. */
  recolour() { this.#term.options.theme = colours() }

  set font(own: string) {
    if (this.#term.options.fontFamily === family(own)) return
    this.#term.options.fontFamily = family(own)
    this.#fill()
  }

  set fit(fit: boolean) {
    this.#fit = fit
    this.#tell({ fit })
  }

  /** A key of the row below the terminal. The focus stays where it is, or a phone's keyboard would pop up. */
  press(keys: string[]) {
    this.#send(macroBytes(keys, this.held, this.#term.modes.applicationCursorKeysMode))
    this.#release()
  }
  prefix() {
    this.#send(prefixBytes(this.#prefix) ?? '')
    this.#release()
  }

  #heldAt = 0
  /** Once: for the next key. Twice, or a long press: locked. Again: released. */
  hold(which: keyof Held, how: 'tap' | 'lock') {
    const again = this.held[which] && Date.now() - this.#heldAt < 350
    const lock = !this.locked[which] && (how === 'lock' || again)
    this.held = { ...this.held, [which]: lock || !this.held[which] }
    this.locked = { ...this.locked, [which]: lock }
    this.#heldAt = Date.now()
    this.onHeld()
  }

  dispose() {
    this.#stop.abort()
    this.#resized.disconnect()
    this.#socket?.close()
    this.#graphics.dispose()
    this.#term.dispose()
  }

  #release() {
    if (this.held === this.locked) return
    this.held = this.locked
    this.onHeld()
  }

  #type(data: string) {
    this.#send(typed(data, this.held))
    if (data.length === 1) this.#release()
  }

  #send(data: string | Uint8Array<ArrayBuffer>) {
    if (this.#socket?.readyState !== WebSocket.OPEN) return
    this.#socket.send(typeof data === 'string' ? new TextEncoder().encode(data) : data)
  }

  #tell(message: object) {
    if (this.#socket?.readyState === WebSocket.OPEN) this.#socket.send(JSON.stringify(message))
  }

  async #follow() {
    const { signal } = this.#stop
    let failures = 0
    let back = false
    let ready = take(this.window)
    while (!signal.aborted) {
      const { opened, ended, dead } = await this.#connect(back, ready)
      ready = undefined
      if (signal.aborted) return
      if (dead) continue
      if (ended) return this.onLink('ended')
      if (opened) {
        failures = 0
        back = true
      }
      if (!opened) void account.check()
      this.onLink('lost')
      await pause(backoff(failures++), signal)
    }
  }

  /** `ready`: made ahead, it only waits for the start. `dead`: that one was of no use, so another is to be made. */
  #connect(again: boolean, ready?: WebSocket): Promise<{ opened: boolean; ended: boolean; dead?: boolean }> {
    return new Promise((resolve) => {
      const { cols, rows, width, height } = this.#cells
      const socket = ready ?? new WebSocket(address(this.window, { cols, rows, width, height, fit: this.#fit, again }))
      this.#socket = socket
      socket.binaryType = 'arraybuffer'
      let opened = false
      let got = false
      const dead = () => {
        socket.onopen = socket.onmessage = socket.onclose = null
        socket.close()
        resolve({ opened: false, ended: false, dead: true })
      }
      // The network may have changed since it was made, which nothing tells
      let late: ReturnType<typeof setTimeout> | undefined
      const open = () => {
        opened = true
        if (ready) {
          socket.send(JSON.stringify({ start: { ...this.#cells, fit: this.#fit } }))
          late = setTimeout(() => { if (!got) dead() }, 2000)
        }
        this.#starting = true
        this.#graphics.reset(() => {
          this.#starting = false
          if (!this.#stop.signal.aborted) this.#fill()
        })
        this.onLink('live')
        void this.#watch(socket, () => got)
        // The box may have changed since the address was made
        this.#resize()
      }
      if (socket.readyState === WebSocket.OPEN) queueMicrotask(open)
      else socket.onopen = open
      socket.onmessage = ({ data }) => {
        if (data instanceof ArrayBuffer) {
          got = true
          this.#graphics.write(new Uint8Array(data))
        } else {
          const news = JSON.parse(data as string) as { window?: string; prefix?: string; view?: View }
          if (news.window) this.onTurned(news.window)
          if (news.view) this.onView(news.view)
          if (news.prefix !== undefined) {
            this.#prefix = news.prefix
            this.onPrefix(prefixBytes(news.prefix) === undefined ? '' : news.prefix)
          }
        }
      }
      socket.onclose = ({ reason }) => {
        clearTimeout(late)
        if (ready && !got) dead()
        else resolve({ opened, ended: reason === 'ended' })
      }
    })
  }

  /**
   * Some browsers left a terminal blank now and then, with all of its text there. So this looks, once for each
   * connection, whether there is a picture, and tells the gateway's log if not.
   */
  async #watch(socket: WebSocket, got: () => boolean) {
    const { signal } = this.#stop
    const over = () => signal.aborted || this.#socket !== socket || socket.readyState !== WebSocket.OPEN
    // A page that is not looked at draws nothing
    const seen = async () => { while (document.hidden && !over()) await pause(1000, signal) }
    for (let i = 0; i < 20 && !got() && !over(); i++) await pause(500, signal)
    if (over()) return
    if (!got()) {
      this.#tell({ blank: 'silent' })
      // Connects again
      return socket.close()
    }
    await pause(1000, signal)
    await seen()
    if (over() || !this.screen) return
    let found = await this.#painted(signal)
    // It may have been hidden meanwhile, or in the middle of a change
    if (found !== true && !over()) {
      await pause(1000, signal)
      await seen()
      if (!over() && this.screen) found = await this.#painted(signal)
    }
    if (found === true || over() || document.hidden) return
    this.#tell({ blank: found })
    this.onBlank()
  }

  /** Draws all of it once more and looks at the result. */
  #painted(signal: AbortSignal): Promise<true | 'undrawn' | 'unpainted'> {
    return new Promise((resolve) => {
      const done = (found: true | 'undrawn' | 'unpainted') => {
        drawn.dispose()
        clearTimeout(timer)
        signal.removeEventListener('abort', stop)
        resolve(found)
      }
      const stop = () => done(true)
      const timer = setTimeout(() => done('undrawn'), 2000)
      signal.addEventListener('abort', stop)
      // Only right after it was drawn can the GPU's picture be read
      const drawn = this.#term.onRender(() => done(!this.#gpu || this.#inked() ? true : 'unpainted'))
      this.#term.refresh(0, this.#term.rows - 1)
    })
  }

  /** Whether the GPU's picture has anything but one colour in the lines with text. */
  #inked() {
    // Not the layers of images: asked for this, one that is not drawn on yet would never take its own kind again
    const gl = [...this.box.querySelectorAll<HTMLCanvasElement>('.xterm-screen canvas:not([class])')].map((c) => c.getContext('webgl2')).find(Boolean)
    if (!gl) return true
    const { rows, buffer: { active } } = this.#term
    const { drawingBufferWidth: width, drawingBufferHeight: height } = gl
    const line = Math.floor(height / rows)
    if (!width || !line) return false
    const pixels = new Uint8Array(width * line * 4)
    let looked = 0
    for (let y = 0; y < rows && looked < 4; y++) {
      if (!active.getLine(active.viewportY + y)?.translateToString(true).trim()) continue
      looked++
      gl.readPixels(0, height - (y + 1) * line, width, line, gl.RGBA, gl.UNSIGNED_BYTE, pixels)
      const all = new Uint32Array(pixels.buffer)
      if (all.some((pixel) => pixel !== all[0])) return true
    }
    return !looked
  }

  #wound = { pixels: 0, x: 0, y: 0, at: 0, frame: 0 }
  /** Scrolls by so many pixels, told once a frame and in whole lines. */
  #scroll(pixels: number, x: number, y: number) {
    const wound = this.#wound
    Object.assign(wound, { pixels: wound.pixels + pixels, x, y })
    wound.frame ||= requestAnimationFrame((now) => {
      wound.frame = 0
      const screen = this.box.querySelector('.xterm-screen')?.getBoundingClientRect()
      const { cols, rows } = this.#term
      if (!screen?.height) return
      const lines = Math.trunc((wound.pixels * rows) / screen.height)
      if (!lines) return
      wound.pixels -= (lines * screen.height) / rows
      const cell = (at: number, size: number, count: number) => Math.min(count - 1, Math.max(0, Math.floor((at / size) * count)))
      this.#tell({ scroll: { lines, x: cell(wound.x - screen.left, screen.width, cols), y: cell(wound.y - screen.top, screen.height, rows), start: now - wound.at > 300 } })
      wound.at = now
    })
  }

  /** xterm.js tells tmux of turns of the wheel, and each is five lines there: too coarse. */
  #wheel() {
    this.box.addEventListener('wheel', (event) => {
      if (event.ctrlKey || event.shiftKey || event.altKey || event.metaKey || Math.abs(event.deltaX) > Math.abs(event.deltaY)) return
      event.preventDefault()
      event.stopPropagation()
      const line = this.box.clientHeight / this.#term.rows
      this.#scroll(event.deltaY * [1, line, this.box.clientHeight][event.deltaMode]!, event.clientX, event.clientY)
    }, { capture: true, passive: false, signal: this.#stop.signal })
  }

  /** A finger scrolls, and gives it a swing; held, or two, ask the page. */
  #touch() {
    const HOLD = 450
    let last = { y: 0, at: 0 }
    /** Pixels in a millisecond. */
    let speed = 0
    let swing = 0
    /** The touch only stopped the swing. */
    let caught = false
    let start = { x: 0, y: 0 }
    let timer = 0
    let held = false
    let pinch: { apart: number; size: number } | undefined
    const { signal } = this.#stop
    const apart = ({ touches }: TouchEvent) => Math.hypot(touches[0]!.clientX - touches[1]!.clientX, touches[0]!.clientY - touches[1]!.clientY)
    const drop = () => {
      clearTimeout(timer)
      timer = 0
    }
    const hold = () => {
      drop()
      held = true
      this.onHold()
    }
    signal.addEventListener('abort', () => {
      drop()
      cancelAnimationFrame(swing)
      cancelAnimationFrame(this.#wound.frame)
    })
    const roll = (before: number) => {
      swing = requestAnimationFrame((now) => {
        this.#scroll(speed * (now - before), start.x, start.y)
        speed *= Math.exp((before - now) / 325)
        if (Math.abs(speed) > 0.03) roll(now)
        else swing = 0
      })
    }
    this.box.addEventListener('touchstart', (event) => {
      drop()
      caught = !!swing
      cancelAnimationFrame(swing)
      swing = speed = 0
      if (event.touches.length > 1) {
        pinch = { apart: apart(event), size: this.#term.options.fontSize! }
        return
      }
      const { clientX, clientY } = event.touches[0]!
      start = { x: clientX, y: clientY }
      last = { y: clientY, at: event.timeStamp }
      this.#wound.pixels = 0
      held = false
      pinch = undefined
      timer = window.setTimeout(hold, HOLD)
    }, { signal, passive: true })
    this.box.addEventListener('touchmove', (event) => {
      event.preventDefault()
      if (pinch) {
        if (event.touches.length < 2) return
        const size = sizeOf(Math.round((pinch.size * apart(event)) / pinch.apart))
        if (size !== this.#term.options.fontSize) this.onZoom(size)
        return
      }
      if (held) return
      const { clientX, clientY } = event.touches[0]!
      if (Math.hypot(clientX - start.x, clientY - start.y) > 10) drop()
      const moved = last.y - clientY
      speed = 0.6 * (moved / Math.max(1, event.timeStamp - last.at)) + 0.4 * speed
      last = { y: clientY, at: event.timeStamp }
      this.#scroll(moved, start.x, start.y)
    }, { signal, passive: false })
    const lifted = (event: TouchEvent) => {
      drop()
      // Or the lift would count as a tap, and bring up the keyboard
      if ((held || pinch || caught) && event.cancelable) event.preventDefault()
      const still = matchMedia('(prefers-reduced-motion: reduce)').matches
      if (event.type === 'touchend' && !held && !pinch && !still && Math.abs(speed) > 0.25 && event.timeStamp - last.at < 60) roll(performance.now())
    }
    this.box.addEventListener('touchend', lifted, { signal, passive: false })
    this.box.addEventListener('touchcancel', lifted, { signal, passive: false })
    // Android says so itself on a long press; xterm and the page's menu are not to see it
    this.box.addEventListener('contextmenu', (event) => {
      if (!timer && !held) return
      event.preventDefault()
      event.stopPropagation()
      if (timer) hold()
    }, { signal, capture: true })
  }
}
