// Text that grows below stays at its end, until the user goes up in it.

export class Follow {
  /** False once the user went up. */
  atEnd = $state.raw(true)
  #node: HTMLElement | undefined
  #top = 0
  /** The heights as `#resized` last saw them. */
  #tall = 0
  #room = 0
  /** When the user last scrolled, and when they last pressed something in it. */
  #moved = -1e4
  #pressed = -1e4

  /** Where it stopped by itself, at the start of something long, until the user scrolls. */
  #held: number | undefined

  /**
   * This near to the end is at the end. `start` may name a place above it that is not to be passed yet: where
   * something new begins that does not fit. `read` hears that the user was at the end.
   */
  constructor(
    readonly near: number,
    readonly more: { start?: () => number | undefined; read?: () => void } = {},
  ) {}

  /** The user goes there: what they pressed or scrolled just before no longer holds the view. */
  toEnd = () => {
    this.#moved = this.#pressed = -1e4
    this.more.read?.()
    this.#follow()
  }
  #follow() {
    const node = this.#node
    const start = node && this.more.start?.()
    // Not for less than a line
    const held = start !== undefined && start < node!.scrollHeight - node!.clientHeight - 8
    this.atEnd = !held
    node?.scrollTo({ top: held ? start : node.scrollHeight })
    this.#held = held ? node!.scrollTop : undefined
  }
  /** What comes next goes elsewhere, for the user. */
  leaving() {
    this.#moved = performance.now()
  }
  measure = () => {
    const node = this.#node
    if (!node) return
    this.atEnd = node.scrollHeight - node.scrollTop - node.clientHeight < this.near
    if (this.atEnd) this.more.read?.()
  }
  /**
   * Only the user leaves the end, by going up. Text that gets shorter and longer again moves the
   * view up as well; `#resized`, which follows before anything is drawn, puts that right.
   */
  scrolled = () => {
    const node = this.#node
    if (!node) return
    const up = node.scrollTop < this.#top
    this.#top = node.scrollTop
    if (this.#held !== undefined && Math.abs(node.scrollTop - this.#held) < 2) return
    this.#held = undefined
    const changing = node.scrollHeight !== this.#tall || node.clientHeight !== this.#room
    if (this.atEnd && (!up || (changing && !lately(this.#moved)))) return
    this.measure()
  }
  #resized = () => {
    const node = this.#node!
    this.#tall = node.scrollHeight
    this.#room = node.clientHeight
    // Steps or a long prompt that were just unfolded are read from their beginning
    if (this.atEnd && lately(this.#pressed)) this.measure()
    else if (this.atEnd) this.#follow()
  }

  /** For the element that scrolls. All that is in it is in its first child. */
  attach = (node: HTMLElement) => {
    this.#node = node
    const over = new AbortController()
    const on = (type: string, run: () => void) => node.addEventListener(type, run, { passive: true, signal: over.signal })
    on('scroll', this.scrolled)
    for (const type of ['wheel', 'touchmove', 'pointerdown', 'keydown']) on(type, () => this.leaving())
    for (const type of ['click', 'keydown']) on(type, () => (this.#pressed = performance.now()))
    // Whatever grows: text and images, but also what takes room from them, such as a dialog card
    // or the keyboard of a phone. The padding is as high as what lies over it, hence the border box
    const resized = new ResizeObserver(this.#resized)
    resized.observe(node)
    resized.observe(node.firstElementChild!, { box: 'border-box' })
    return () => {
      over.abort()
      resized.disconnect()
      this.#node = undefined
    }
  }
}

const lately = (when: number) => performance.now() - when < 500
