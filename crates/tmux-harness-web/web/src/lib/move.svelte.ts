// Moving conversations: by dragging a card or row (`movable`), or with the sheet (`moving.start`).

import { call, reason, session as path } from './api'
import { itemsFor, menu } from './menu.svelte'
import { planned, request, tmuxSessions, type Drop } from './move'
import { sessions } from './sessions.svelte'
import { toast } from './toasts.svelte'
import type { Session } from './types'
import { windows } from './windows.svelte'

/** A finger has to stay this long before it drags rather than scrolls. */
const PRESS = 400
/** A mouse has to go this far before a click is a drag. */
const SLOP = 6

export interface Dragging { session: Session; x: number; y: number; drop?: Drop }

class Moving {
  drag = $state.raw<Dragging>()
  /** What the sheet is open for. */
  sheet = $state.raw<string>()

  /** Opens the sheet that moves this conversation. */
  start(s: Session) {
    this.sheet = s.id
    void windows.refresh()
  }

  of(host: string) {
    return tmuxSessions(host, sessions.all, windows.all)
  }

  async to(s: Session, drop: Drop) {
    if (!planned(s, drop, this.of(s.host))) return
    try {
      await call('POST', `${path(s.id)}/move`, request(s, drop))
    } catch (error) {
      toast(`Not moved: ${reason(error)}`)
    }
    void windows.refresh()
  }
}

export const moving = new Moving()

/** The tmux session at the pointer, of those offered while dragging. */
function aim(x: number, y: number): Drop | undefined {
  const chip = document.elementFromPoint(x, y)?.closest<HTMLElement>('[data-tmux]')
  return chip ? { tmuxSession: chip.dataset.tmux! } : undefined
}

/** A finger that was held and let go without going anywhere asked for the menu. */
function held(node: HTMLElement, at: { x: number; y: number }) {
  const items = itemsFor(node, true)
  if (items) menu.open(at, items)
}

/**
 * The attachment that makes a card or row draggable; `m` opens the sheet for the focused one.
 * `touch`: also by long press (left out where a long press has another use). Takes a getter,
 * so that it is set up once and lasts through a drag.
 */
export const movable = (session: () => Session, touch: boolean) => (node: HTMLElement) => {
  let press: { x: number; y: number; id: number; timer?: number; strayed?: boolean } | undefined
  let last = { x: 0, y: 0 }
  node.draggable = false

  function update() {
    const held = moving.drag
    if (!held) return
    // The one it was may have been replaced meanwhile
    const now = sessions.find(held.session.id)
    if (!now) return stop()
    moving.drag = { session: now, ...last, drop: aim(last.x, last.y) }
  }
  function begin() {
    const s = session()
    if (!press || !s.windowId) return
    getSelection()?.removeAllRanges()
    document.documentElement.classList.add('dragging')
    moving.drag = { session: s, ...last }
    void windows.refresh()
    update()
  }
  function down(event: PointerEvent) {
    if (event.button !== 0 || !event.isPrimary || press || moving.drag) return
    const finger = event.pointerType === 'touch'
    if (finger && !touch) return
    last = { x: event.clientX, y: event.clientY }
    press = { ...last, id: event.pointerId }
    if (finger) press.timer = window.setTimeout(begin, PRESS)
    addEventListener('pointermove', move)
    addEventListener('pointerup', up)
    addEventListener('pointercancel', cancel)
    addEventListener('keydown', key, true)
    addEventListener('blur', cancel)
  }
  function move(event: PointerEvent) {
    if (!press || event.pointerId !== press.id) return
    last = { x: event.clientX, y: event.clientY }
    const far = Math.hypot(last.x - press.x, last.y - press.y) > SLOP
    press.strayed ||= far
    if (moving.drag) return update()
    // A finger that moves this early scrolls
    if (far) press.timer === undefined ? begin() : stop()
  }
  function up(event: PointerEvent) {
    if (!press || event.pointerId !== press.id) return
    const drag = moving.drag
    const asked = drag && press.timer !== undefined && !press.strayed
    if (!asked && drag?.drop) void moving.to(drag.session, drag.drop)
    stop(true)
    if (asked) held(node, last)
  }
  const cancel = () => stop(true)
  function key(event: KeyboardEvent) {
    if (event.key !== 'Escape' || !moving.drag) return
    event.preventDefault()
    event.stopPropagation()
    stop()
  }
  function stop(released = false) {
    if (moving.drag) swallowClick(released)
    clearTimeout(press?.timer)
    press = undefined
    moving.drag = undefined
    document.documentElement.classList.remove('dragging')
    removeEventListener('pointermove', move)
    removeEventListener('pointerup', up)
    removeEventListener('pointercancel', cancel)
    removeEventListener('keydown', key, true)
    removeEventListener('blur', cancel)
  }
  /** The click that ends a drag opens nothing. */
  function swallowClick(released: boolean) {
    const eat = (event: Event) => {
      event.preventDefault()
      event.stopPropagation()
    }
    const over = () => setTimeout(() => removeEventListener('click', eat, true))
    addEventListener('click', eat, true)
    // After Escape the button is still down
    if (!released) addEventListener('pointerup', over, { once: true })
    else over()
  }
  const still = (event: Event) => { if (moving.drag) event.preventDefault() }
  /** A long press is ours, not the browser's menu. */
  const menu = (event: Event) => {
    if (press?.timer === undefined) return
    event.preventDefault()
    event.stopPropagation()
  }
  const sheet = (event: KeyboardEvent) => {
    if (event.key !== 'm' || event.ctrlKey || event.metaKey || event.altKey) return
    event.preventDefault()
    moving.start(session())
  }

  // The long press there is this one's, not the menu's own
  if (touch) node.setAttribute('data-drags', '')
  node.addEventListener('pointerdown', down)
  node.addEventListener('touchmove', still, { passive: false })
  node.addEventListener('contextmenu', menu)
  node.addEventListener('keydown', sheet)
  return () => {
    // One that goes takes its drag along
    if (press) stop(true)
    node.removeEventListener('pointerdown', down)
    node.removeEventListener('touchmove', still)
    node.removeEventListener('contextmenu', menu)
    node.removeEventListener('keydown', sheet)
  }
}
