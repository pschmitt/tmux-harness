// Putting the rows of the sidebar in another order by dragging: at once with a mouse, with a finger after holding it.
// A finger that is held and let go without moving asks for the menu.

import { flushSync } from 'svelte'
import { call, reason, session as path } from './api'
import { itemsFor, menu } from './menu.svelte'
import { landing, moved, ranks, type Row } from './order'
import { motion } from './prefs.svelte'
import { sessions } from './sessions.svelte'
import { toast } from './toasts.svelte'
import type { Session } from './types'

const HOLD = 400
const SLOP = 6
/** This near the end of the list it scrolls. */
const NEAR = 56

class Reorder {
  /** While a row is held, the list stays as it is. */
  on = $state(false)
  /** The rows are in their places already, so none glides there. */
  settling = $state(false)
  /** The pointer is in the list. */
  inside = $state(false)
}
export const reorder = new Reorder()

const siblings = (node: HTMLElement) => [...node.parentElement!.children].filter((n): n is HTMLElement => (n as HTMLElement).dataset?.sort === node.dataset.sort)

/** Of conversations: shows at once, and goes back when a daemon does not take it. */
export async function arrange(order: string[], id: string) {
  const list = order.flatMap((o) => sessions.find(o) ?? [])
  const next = ranks(list, id)
  await rank(list.filter((s) => next.has(s.id)), (s) => next.get(s.id)!)
}
/** By time again, all of them. */
export const unarrange = () => rank(sessions.all.filter((s) => s.rank !== undefined), () => 0)

async function rank(list: Session[], of: (s: Session) => number) {
  const put = (id: string, rank?: number) => (sessions.all = sessions.all.map((s) => (s.id === id ? { ...s, rank } : s)))
  for (const s of list) put(s.id, of(s) || undefined)
  const problems = await Promise.all(list.map(async (s) => {
    try {
      const now = sessions.put(s.host, await call<Session>('POST', `${path(s.id)}/label`, { rank: of(s) }))
      return (now.rank ?? 0) === of(s) ? '' : `Update tmux-harness on ${sessions.on(s.host)?.label || 'this host'} to sort by hand.`
    } catch (error) {
      put(s.id, s.rank)
      return `Couldn't move: ${reason(error)}`
    }
  }))
  const problem = problems.find(Boolean)
  if (problem) toast(problem)
}

/** One place up or down, by key. */
export function nudge(row: HTMLElement, by: 1 | -1) {
  const node = row.closest<HTMLElement>('[data-sort]')
  if (!node) return
  const all = siblings(node)
  const from = all.indexOf(node)
  if (all[from + by]) drops.get(node)?.(moved(all, from, from + by).map((n) => n.dataset.key!))
}
const drops = new WeakMap<HTMLElement, (order: string[]) => void>()

/** The attachment of a row. `group`: those it can be put between; none: it stays. `drop` gets the keys of the group in their new order. */
export const sortable = (group: string | undefined, key: string, drop: (order: string[], key: string) => void) => (node: HTMLElement) => {
  if (!group) return
  node.dataset.sort = group
  node.dataset.key = key
  // The long press is this one's, not the menu's own
  node.setAttribute('data-drags', '')
  drops.set(node, (order) => drop(order, key))

  let press: { x: number; y: number; id: number; finger: boolean; timer?: number } | undefined
  let held: { rows: HTMLElement[]; places: Row[]; from: number; to: number; box: HTMLElement; scrolled: number; strayed: boolean; frame: number } | undefined
  let last = { x: 0, y: 0 }

  function begin() {
    if (!press) return
    // Another way of dragging, or a menu, has it
    if (menu.shown || reorder.on) return stop()
    const rows = siblings(node)
    const box = node.closest<HTMLElement>('.scroll')!
    held = {
      rows, box, from: rows.indexOf(node), to: rows.indexOf(node), scrolled: box.scrollTop, strayed: !press.finger, frame: 0,
      places: rows.map((r) => ({ top: r.getBoundingClientRect().top, height: r.offsetHeight })),
    }
    reorder.on = true
    getSelection()?.removeAllRanges()
    for (const r of rows) r.style.transition = r === node ? '' : `translate ${motion(180)}ms ease-out`
    node.classList.add('lifted')
    if (press.finger) navigator.vibrate?.(12)
    update()
    held.frame = requestAnimationFrame(creep)
  }
  function update() {
    if (!press || !held) return
    const { rows, places, from, box, scrolled } = held
    const first = places[0]!
    const end = places.at(-1)!
    const mine = places[from]!
    const by = Math.max(first.top - mine.top, Math.min(end.top + end.height - mine.top - mine.height, last.y - press.y + box.scrollTop - scrolled))
    const area = box.getBoundingClientRect()
    reorder.inside = last.x >= area.left && last.x <= area.right && last.y >= area.top && last.y <= area.bottom
    held.to = reorder.inside || press.finger ? landing(places, from, by) : from
    rows.forEach((r, n) => {
      const past = n > from && n <= held!.to ? -1 : n < from && n >= held!.to ? 1 : 0
      r.style.translate = r === node ? (reorder.inside || press!.finger ? `0 ${by}px` : '') : past ? `0 ${past * mine.height}px` : ''
    })
  }
  /** Scrolls while the row is held near the end of the list. */
  function creep() {
    if (!held) return
    const { top, bottom } = held.box.getBoundingClientRect()
    const into = Math.max(0, NEAR - (bottom - last.y)) - Math.max(0, NEAR - (last.y - top))
    if (into && held.strayed && (press?.finger || reorder.inside)) {
      const was = held.box.scrollTop
      held.box.scrollTop += Math.max(-NEAR, Math.min(NEAR, into)) / 5
      if (held.box.scrollTop !== was) update()
    }
    held.frame = requestAnimationFrame(creep)
  }

  function down(event: PointerEvent) {
    if (event.button !== 0 || !event.isPrimary || press || held || (event.target as Element).closest('button')) return
    last = { x: event.clientX, y: event.clientY }
    press = { ...last, id: event.pointerId, finger: event.pointerType === 'touch' }
    if (press.finger) press.timer = window.setTimeout(begin, HOLD)
    addEventListener('pointermove', move)
    addEventListener('pointerup', up)
    addEventListener('pointercancel', cancel)
    addEventListener('keydown', escape, true)
    addEventListener('blur', cancel)
  }
  function move(event: PointerEvent) {
    if (!press || event.pointerId !== press.id) return
    last = { x: event.clientX, y: event.clientY }
    const far = Math.hypot(last.x - press.x, last.y - press.y) > SLOP
    if (held) {
      held.strayed ||= far
      return update()
    }
    // A finger that moves this early scrolls or swipes
    if (far) press.finger ? stop() : begin()
  }
  function up(event: PointerEvent) {
    if (!press || event.pointerId !== press.id) return
    const asked = held && !held.strayed
    // Onto another tmux session, which move.svelte.ts sees to
    if (held && document.elementFromPoint(last.x, last.y)?.closest('[data-tmux]')) held.to = held.from
    if (held) swallowClick()
    void settle()
    if (!asked) return
    const items = itemsFor(node, true)
    if (items) menu.open(last, items)
  }
  /** Off the hand: it glides to its place, and only then the list changes. */
  async function settle() {
    const now = held
    stop(true)
    if (!now) return
    cancelAnimationFrame(now.frame)
    const { rows, places, from, to } = now
    const ms = motion(160)
    const mine = places[from]!
    const goal = to > from ? places[to]!.top + places[to]!.height - mine.height - mine.top : places[to]!.top - mine.top
    node.style.transition = `translate ${ms}ms ease-out`
    node.style.translate = goal ? `0 ${goal}px` : ''
    if (ms) await new Promise((r) => setTimeout(r, ms))
    reorder.settling = true
    if (to !== from) drop(moved(rows, from, to).map((r) => r.dataset.key!), key)
    clear(rows)
    flushSync(() => (reorder.on = false))
    requestAnimationFrame(() => (reorder.settling = false))
  }
  function clear(rows: HTMLElement[]) {
    for (const r of rows) r.style.translate = r.style.transition = ''
    node.classList.remove('lifted')
  }
  function escape(event: KeyboardEvent) {
    if (event.key !== 'Escape' || !held) return
    event.preventDefault()
    event.stopPropagation()
    swallowClick()
    stop()
  }
  const cancel = () => stop()
  /** Without `keep` it all goes back. */
  function stop(keep = false) {
    clearTimeout(press?.timer)
    press = undefined
    if (held && !keep) {
      cancelAnimationFrame(held.frame)
      clear(held.rows)
      reorder.on = false
    }
    held = undefined
    reorder.inside = false
    removeEventListener('pointermove', move)
    removeEventListener('pointerup', up)
    removeEventListener('pointercancel', cancel)
    removeEventListener('keydown', escape, true)
    removeEventListener('blur', cancel)
  }
  /** The click that ends a drag opens nothing. It comes soon after the button or finger is off. */
  function swallowClick() {
    const eat = (event: Event) => {
      event.preventDefault()
      event.stopPropagation()
    }
    addEventListener('click', eat, true)
    const over = () => setTimeout(() => removeEventListener('click', eat, true), 60)
    if (press) addEventListener('pointerup', over, { once: true })
    over()
  }
  /** Else the page scrolls below the finger. */
  const still = (event: TouchEvent) => { if (held && event.cancelable) event.preventDefault() }
  const asks = (event: Event) => {
    if (!press?.finger) return
    event.preventDefault()
    event.stopPropagation()
  }
  /** The browser would drag the link. */
  const link = (event: DragEvent) => event.preventDefault()

  node.addEventListener('pointerdown', down)
  node.addEventListener('touchmove', still, { passive: false })
  node.addEventListener('contextmenu', asks)
  node.addEventListener('dragstart', link)
  return () => {
    if (press) stop()
    delete node.dataset.sort
    delete node.dataset.key
    node.removeAttribute('data-drags')
    node.removeEventListener('pointerdown', down)
    node.removeEventListener('touchmove', still)
    node.removeEventListener('contextmenu', asks)
    node.removeEventListener('dragstart', link)
  }
}
