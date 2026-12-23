import { FitAddon } from '@xterm/addon-fit'
import { WebLinksAddon } from '@xterm/addon-web-links'
import { WebglAddon } from '@xterm/addon-webgl'
import { Terminal } from '@xterm/xterm'
import '@xterm/xterm/css/xterm.css'
import { account } from './account.svelte'
import { split, term } from './hosts'
import { backoff, pause } from './api'

export type Link = 'connecting' | 'live' | 'lost' | 'ended'

const FONT = "'Atkinson Hyperlegible Mono Variable', 'Symbols Nerd Font Mono', 'Symbols Nerd Font', 'JetBrainsMono Nerd Font', ui-monospace, monospace"

const family = (own: string) => (own ? `'${own}', ${FONT}` : FONT)

/** Dark in both schemes: programs in tmux pick colours for the user's own terminal. */
const THEME = {
  background: '#12161f', foreground: '#dde3ee', cursor: '#a9c7ff', cursorAccent: '#12161f', selectionBackground: '#4a6a9c88',
  black: '#2b3242', red: '#f08a93', green: '#a5d492', yellow: '#f0cf85', blue: '#8bb4f5', magenta: '#cfa3ee', cyan: '#86d2d8', white: '#cfd6e3',
  brightBlack: '#6b768c', brightRed: '#ffa6ad', brightGreen: '#bfe8ae', brightYellow: '#ffe1a3', brightBlue: '#adcbff', brightMagenta: '#e2c0fb', brightCyan: '#a9e8ec', brightWhite: '#f5f8fd',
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
  #size = new FitAddon()
  #stop = new AbortController()
  #socket?: WebSocket
  #fit = false
  #gpu = false
  #resized: ResizeObserver
  /** The Ctrl key of the row below the terminal holds for one key. */
  ctrl = false
  onCtrl: () => void = () => {}
  /** Its client shows another window now: tmux's `@3`. */
  onTurned: (window: string) => void = () => {}
  /** The keys for the other view of this window. */
  onSwitch: () => void = () => {}

  constructor(readonly box: HTMLElement, public window: string, look: { size: number; font: string; fit: boolean }, readonly onLink: (link: Link) => void) {
    this.#fit = look.fit
    this.#term = new Terminal({
      fontFamily: family(look.font), fontSize: look.size, theme: THEME, cursorBlink: true, scrollback: 0, allowProposedApi: true, macOptionIsMeta: true,
      linkHandler: { activate: (_, uri) => openLink(uri) },
    })
    this.#term.loadAddon(this.#size)
    this.#term.loadAddon(new WebLinksAddon((_, uri) => openLink(uri)))
    this.#term.open(box)
    try {
      const gpu = new WebglAddon()
      gpu.onContextLoss(() => { this.#gpu = false; gpu.dispose(); this.#fill() })
      this.#term.loadAddon(gpu)
      this.#gpu = true
    } catch {
      // Then it draws with elements
    }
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
        void navigator.clipboard?.writeText(this.#term.getSelection())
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
    this.#term.onResize(({ cols, rows }) => this.#tell({ resize: { cols, rows } }))
    // With a selection the right button is for the page's menu; tmux would open its own with it
    box.addEventListener('mousedown', (event) => {
      if (event.button === 2 && !event.shiftKey && this.#term.hasSelection()) event.stopPropagation()
    }, { capture: true, signal: this.#stop.signal })
    this.#resized = new ResizeObserver(() => this.#fill())
    this.#resized.observe(box)
    this.#touch()
    this.#fill()
    void this.#follow()
  }

  focus() { this.#term.focus() }

  /** Takes the size of the box. */
  #fill() {
    // On the GPU a cell is as many whole pixels as fit into a letter, so up to one too few: letters touch
    const pen = document.createElement('canvas').getContext('2d')
    if (pen) {
      pen.font = `${this.#term.options.fontSize}px ${this.#term.options.fontFamily}`
      const width = pen.measureText('W').width * devicePixelRatio
      this.#term.options.letterSpacing = this.#gpu && width % 1 >= 0.4 ? 1 : 0
    }
    this.#size.fit()
  }

  get selection() { return this.#term.getSelection() }

  paste(text: string) {
    this.#term.paste(text)
    this.focus()
  }

  set fontSize(size: number) {
    this.#term.options.fontSize = size
    this.#fill()
  }

  set font(own: string) {
    if (this.#term.options.fontFamily === family(own)) return
    this.#term.options.fontFamily = family(own)
    this.#fill()
  }

  set fit(fit: boolean) {
    this.#fit = fit
    this.#tell({ fit })
  }

  /** A key of the row below the terminal. */
  press(key: 'esc' | 'tab' | 'up' | 'down' | 'left' | 'right' | 'interrupt') {
    const arrows = { up: 'A', down: 'B', right: 'C', left: 'D' }
    if (key in arrows) {
      const arrow = arrows[key as keyof typeof arrows]
      this.#send(this.ctrl ? `\x1b[1;5${arrow}` : (this.#term.modes.applicationCursorKeysMode ? '\x1bO' : '\x1b[') + arrow)
      this.#release()
    } else this.#send({ esc: '\x1b', tab: '\t', interrupt: '\x03' }[key as 'esc' | 'tab' | 'interrupt'])
    this.focus()
  }

  dispose() {
    this.#stop.abort()
    this.#resized.disconnect()
    this.#socket?.close()
    this.#term.dispose()
  }

  #release() {
    if (this.ctrl) {
      this.ctrl = false
      this.onCtrl()
    }
  }

  #type(data: string) {
    if (this.ctrl && /^[a-z@[\\\]^_ ]$/i.test(data)) {
      this.#send(String.fromCharCode(data.toUpperCase().charCodeAt(0) & 31))
      this.#release()
    } else this.#send(data)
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
    while (!signal.aborted) {
      const { opened, ended } = await this.#connect(back)
      if (signal.aborted) return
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

  #connect(again: boolean): Promise<{ opened: boolean; ended: boolean }> {
    return new Promise((resolve) => {
      const { cols, rows } = this.#term
      const [host, number] = split(this.window)
      const socket = new WebSocket(`${location.origin.replace(/^http/, 'ws')}${term(host, `${number}/ws`)}?cols=${cols}&rows=${rows}&fit=${this.#fit}&again=${again}`)
      this.#socket = socket
      socket.binaryType = 'arraybuffer'
      let opened = false
      socket.onopen = () => {
        opened = true
        this.#term.reset()
        this.onLink('live')
        // The box may have changed since the address was made
        this.#tell({ resize: { cols: this.#term.cols, rows: this.#term.rows } })
      }
      socket.onmessage = ({ data }) => {
        if (data instanceof ArrayBuffer) this.#term.write(new Uint8Array(data))
        else this.onTurned((JSON.parse(data as string) as { window: string }).window)
      }
      socket.onclose = ({ reason }) => resolve({ opened, ended: reason === 'ended' })
    })
  }

  /** A finger scrolls as the wheel does, which tmux takes for its history. */
  #touch() {
    let last = 0
    let rest = 0
    const { signal } = this.#stop
    this.box.addEventListener('touchstart', (event) => { last = event.touches[0]!.clientY; rest = 0 }, { signal, passive: true })
    this.box.addEventListener('touchmove', (event) => {
      const { clientX, clientY } = event.touches[0]!
      const line = this.box.clientHeight / this.#term.rows
      rest += last - clientY
      last = clientY
      const target = this.box.querySelector('.xterm-screen')
      for (; Math.abs(rest) >= line; rest -= Math.sign(rest) * line) {
        target?.dispatchEvent(new WheelEvent('wheel', { deltaY: Math.sign(rest) * line, clientX, clientY, bubbles: true, cancelable: true }))
      }
      event.preventDefault()
    }, { signal, passive: false })
  }
}
