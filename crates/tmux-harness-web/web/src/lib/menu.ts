// The pure side of the context menu: its items, where it goes and how the keys walk it.
import type { Component } from 'svelte'

export interface Action {
  label: string
  icon?: Component<any>
  /** An agent, by its logo and colour. */
  mark?: { kind: string; color?: string }
  /** A computer, by its icon and colour. */
  host?: string
  run: () => void
  hint?: string
  keys?: string
  danger?: boolean
  disabled?: boolean
  /** Given: one of a set, or a switch. */
  checked?: boolean
  /** What it is called once it asks again before it runs. */
  confirm?: string
  /** It has to do with selected text, so the menu may stand in for the browser's there. */
  selection?: boolean
}
/** Says what a group is about; `detail` is a command, shown in full. */
export interface Heading { heading: string; detail?: string }
export type MenuItem = Action | Heading | { separator: true }

export const isAction = (item: MenuItem | undefined): item is Action => !!item && 'run' in item

type Group = (MenuItem | false | undefined | '')[] | false | undefined

/** The groups that have something, with a line between them. */
export function join(...groups: Group[]): MenuItem[] {
  return groups
    .map((group) => (group || []).filter((item): item is MenuItem => !!item))
    .filter((group) => group.length)
    .flatMap((group, i) => (i ? [{ separator: true } as const, ...group] : group))
}

/** Right of and below the point, else left of and above it, and in the window either way. */
export function place(x: number, y: number, width: number, height: number, view: { width: number; height: number }, gap = 8): [left: number, top: number] {
  const side = (at: number, size: number, room: number) =>
    Math.max(gap, Math.min(at + size <= room - gap ? at : at - size, room - size - gap))
  return [side(x, width, view.width), side(y, height, view.height)]
}

/**
 * The same for the list of a field, which is never covered: on the side with more room when it fits on neither, and then
 * no higher than `room`.
 */
export function dropdown(x: number, below: number, above: number, width: number, height: number, view: { width: number; height: number }, gap = 8): { left: number; top: number; room: number } {
  const left = Math.max(gap, Math.min(x, view.width - width - gap))
  const under = view.height - gap - below
  const over = above - gap
  if (height <= under || under >= over) return { left, top: below, room: under }
  return { left, top: Math.max(gap, above - height), room: over }
}

const usable = (item: MenuItem) => isAction(item) && !item.disabled

/** The next item that can be chosen, round the ends; -1 for `from` starts outside. */
export function step(items: MenuItem[], from: number, by: 1 | -1): number {
  const n = items.length
  const start = from < 0 && by < 0 ? n : from
  for (let i = 1; i <= n; i++) {
    const at = (((start + by * i) % n) + n) % n
    if (usable(items[at]!)) return at
  }
  return -1
}

/** The item whose label starts with what was typed; one letter typed again goes on to the next. */
export function typeahead(items: MenuItem[], from: number, typed: string): number {
  const again = [...typed].every((c) => c === typed[0])
  const wanted = (again ? typed[0]! : typed).toLowerCase()
  const first = again ? from + 1 : Math.max(0, from)
  for (let i = 0; i < items.length; i++) {
    const at = (first + i) % items.length
    const item = items[at]!
    if (isAction(item) && !item.disabled && item.label.toLowerCase().startsWith(wanted)) return at
  }
  return -1
}
