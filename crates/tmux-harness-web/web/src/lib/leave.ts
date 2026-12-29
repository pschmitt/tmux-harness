// How a conversation leaves the list: put aside it is lifted and drops into the shelf, closed it goes to the side.
import { cubicIn, cubicInOut, cubicOut } from 'svelte/easing'
import type { TransitionConfig } from 'svelte/transition'
import { motion } from './prefs.svelte'
import { sessions } from './sessions.svelte'
import type { Session } from './types'

/** Those that are being shelved: the event that takes one off the list may be faster than the answer. */
export const shelving = new Set<string>()

/** `s`: the conversation of the row; without one it is a heading. */
export function leave(node: HTMLElement, row?: Session): TransitionConfig | (() => TransitionConfig) {
  // Svelte gives an empty object for nothing
  const s = row?.id ? row : undefined
  // Swiped away: it is out of sight already
  if (node.style.opacity === '0') return { duration: 0 }
  // Folded, in another group, or under the id it got at last: it did not go
  if (!s || sessions.all.some((o) => o.id === s.id || (o.windowId && o.windowId === s.windowId))) return { duration: motion(120), css: (t) => `opacity: ${t}` }
  if (!shelving.has(s.id)) {
    if (!node.classList.contains('slot')) return { duration: motion(240), easing: cubicIn, css: (t, u) => `opacity: ${t}; translate: ${-4 * u}rem 0` }
    // As if it was swiped away: what became of it follows it in
    node.classList.add('going', 'sure', 'closed')
    return { duration: motion(480), easing: cubicOut, css: (t, u) => `opacity: ${Math.min(1, t * 4)}; translate: ${-103 * u}% 0` }
  }
  node.classList.add('parting')
  // Asked once the row is out of the list and what is below it has closed up
  return () => {
    const shelf = node.closest('nav')?.querySelector('[data-shelf]')?.getBoundingClientRect()
    const own = node.getBoundingClientRect()
    const way = shelf ? shelf.top + 20 - own.top - own.height / 2 : 48
    // Svelte holds a row that left in its place with a transform, which the scale must not shrink
    const held = new DOMMatrix(getComputedStyle(node).transform)
    return {
      duration: motion(480), easing: cubicInOut,
      // It stays whole for most of the way, so that one sees where it goes
      css: (t, u) => `opacity: ${Math.min(1, t * 3.5)}; translate: ${held.e * 0.7 * u * u}px ${way * u + held.f * 0.7 * u * u}px; scale: ${1 - 0.7 * u * u}; transform-origin: 1.5rem 50%`,
    }
  }
}
