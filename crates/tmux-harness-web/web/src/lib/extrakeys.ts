// The keys below a terminal on a touch screen, described as TermuxPP's `extra-keys.keys`.
import { MODIFIERS, NAMED } from './keys'

/** What a key, or one of its gestures, does: send keys, or something of the page. */
export interface Act { label: string; keys?: string[]; action?: Action }

export interface Button extends Act {
  /** Long press. */
  hold?: Act
  menu?: Act[]
  /** The item of the menu above the key. */
  first?: number
  /** Swipe up. */
  popup?: Act
  doubleTap?: Act
  tripleTap?: Act
  flingLeft?: Act
  flingRight?: Act
  flingDown?: Act
  hint?: string
  text?: string
  background?: string
}

export interface Layout {
  /** A gap is undefined. */
  rows: (Button | undefined)[][]
  swipeLeft?: Act
  swipeRight?: Act
  /** What the page has nothing for, such as commands. */
  skipped: string[]
}

export const ACTIONS = {
  'open-palette': 'Go to or do', 'toggle-chat-view': 'Chat', 'open-left-sidebar': 'All conversations', 'open-tmux-switcher': 'Go to or do',
  'show-keyboard': 'Show the keyboard', 'hide-keyboard': 'Hide the keyboard', 'toggle-keyboard': 'Keyboard',
  'hide-extra-keys': 'Hide the keys', 'next-tmux-window': 'Next window', 'previous-tmux-window': 'Previous window', 'new-tmux-window': 'New window',
  'font-size-up': 'Larger text', 'font-size-down': 'Smaller text', paste: 'Paste', prefix: 'Prefix',
} as const
export type Action = keyof typeof ACTIONS

/** TermuxPP's keys that are none, and tmux's prefix. */
const SPECIAL: Record<string, Action> = { PASTE: 'paste', KEYBOARD: 'toggle-keyboard', DRAWER: 'open-left-sidebar', PREFIX: 'prefix' }
const SAME: Record<string, Action> = { 'open-sidebar': 'open-left-sidebar', 'toggle-extra-keys': 'hide-extra-keys', 'minimize-extra-keys': 'hide-extra-keys', 'open-session-switcher': 'open-palette', 'next-session': 'next-tmux-window', 'previous-session': 'previous-tmux-window', 'new-session': 'new-tmux-window' }

const ALIASES: Record<string, string> = {
  ESCAPE: 'ESC', CONTROL: 'CTRL', SHFT: 'SHIFT', RETURN: 'ENTER', LT: 'LEFT', RT: 'RIGHT', DN: 'DOWN',
  PAGEUP: 'PGUP', PAGE_UP: 'PGUP', 'PAGE UP': 'PGUP', 'PAGE-UP': 'PGUP', PAGEDOWN: 'PGDN', PAGE_DOWN: 'PGDN', 'PAGE-DOWN': 'PGDN',
  DELETE: 'DEL', BACKSPACE: 'BKSP', BACKSLASH: '\\', QUOTE: '"', APOSTROPHE: "'",
}
const LABELS: Record<string, string> = { PGUP: 'PgUp', PGDN: 'PgDn', BKSP: 'Backspace' }
/** `HOME` is Home. */
export const labelOf = (key: string) => LABELS[key] ?? (/^F\d/.test(key) || !(NAMED.has(key) || key in MODIFIERS) ? key : key[0] + key.slice(1).toLowerCase())

/** TermuxPP's own. */
export const USUAL = [
  ['ESC', '/', { key: '-', popup: '|' }, 'HOME', 'UP', 'END', 'PGUP'],
  ['TAB', 'CTRL', 'ALT', 'LEFT', 'DOWN', 'RIGHT', 'PGDN'],
]

export const REPEATING = new Set(['UP', 'DOWN', 'LEFT', 'RIGHT', 'BKSP', 'DEL', 'PGUP', 'PGDN'])

type Raw = Record<string, unknown>
const record = (value: unknown): value is Raw => typeof value === 'object' && value !== null && !Array.isArray(value)

/** Reads a list of rows, or an object with them in `keys` and swipes along the row in `swipe`. Throws what is wrong. */
export function parse(config: unknown): Layout {
  const skipped: string[] = []
  const rows = record(config) ? config.keys : config
  if (!Array.isArray(rows)) throw new Error('The keys have to be a list of rows.')

  function act(value: unknown, where: string): Act | undefined {
    if (typeof value === 'string') value = { key: value }
    if (!record(value)) throw new Error(`${where}: a key is a name in quotes, or an object.`)
    const label = typeof value.display === 'string' ? value.display : undefined
    if (typeof value.action === 'string') {
      const action = value.action in ACTIONS ? (value.action as Action) : SAME[value.action]
      if (action) return { label: label ?? ACTIONS[action], action }
      skipped.push(value.action)
      return
    }
    if (value.command !== undefined) return void skipped.push('command')
    const keys = typeof value.key === 'string' ? [value.key] : typeof value.macro === 'string' ? value.macro.split(' ').filter(Boolean) : []
    if (!keys.length) throw new Error(`${where}: a key needs "key", "macro" or "action".`)
    const named = keys.map((k) => ALIASES[k] ?? k)
    const special = SPECIAL[named[0]!]
    if (named.length === 1 && special) return { label: label ?? ACTIONS[special], action: special }
    if (named.includes('FN')) return void skipped.push('FN')
    return { label: label ?? named.map(labelOf).join(' '), keys: named }
  }

  function button(value: unknown, where: string): Button | undefined {
    if (value === '') return
    const main = act(value, where)
    if (!main || !record(value)) return main
    const of = (name: string) => (value[name] === undefined || value[name] === '' ? undefined : act(value[name], where))
    const menu = value.menu ?? []
    if (!Array.isArray(menu)) throw new Error(`${where}: "menu" has to be a list.`)
    const items = menu.slice(0, 12).flatMap((raw) => {
      const item = act(raw, where)
      return item ? [{ item, first: record(raw) && raw.default === true }] : []
    })
    const hold = typeof value.hold === 'string' && value['hold-display'] ? act({ key: value.hold, display: value['hold-display'] }, where) : of('hold')
    const ways = { hold, popup: of('popup'), doubleTap: of('double-tap'), tripleTap: of('triple-tap'), flingLeft: of('fling-left'), flingRight: of('fling-right'), flingDown: of('fling-down') }
    const color = (name: string) => (typeof value[name] === 'string' ? (value[name] as string) : undefined)
    return {
      ...main, ...ways,
      menu: items.length ? items.map((i) => i.item) : undefined,
      first: items.some((i) => i.first) ? items.findIndex((i) => i.first) : undefined,
      hint: value['hint-mode'] === 'off' ? undefined
        : value['hint-mode'] === 'auto' ? [ways.popup, ways.flingDown, ways.flingLeft, ways.flingRight, ways.hold].find(Boolean)?.label
        : color('hint'),
      text: color('text-color'), background: color('background-color'),
    }
  }

  const parsed = rows.map((row, y) => {
    if (!Array.isArray(row)) throw new Error(`Row ${y + 1} has to be a list.`)
    return row.map((key, x) => button(key, `Row ${y + 1}, key ${x + 1}`))
  })
  if (!parsed.some((row) => row.some(Boolean))) throw new Error('There are no keys in it.')
  const swipe = record(config) && record(config.swipe) ? config.swipe : {}
  const side = (name: string) => (swipe[name] === undefined ? undefined : act(swipe[name], `Swipe ${name}`))
  return { rows: parsed.filter((row) => row.length), swipeLeft: side('left'), swipeRight: side('right'), skipped: [...new Set(skipped)] }
}

/** Which way a finger has gone from where it was put down. */
export function way(dx: number, dy: number, button: Button, layout: Pick<Layout, 'swipeLeft' | 'swipeRight'>): Act | 'none' | undefined {
  const far = 18
  if (Math.abs(dx) <= far && Math.abs(dy) <= far) return
  if (Math.abs(dy) >= Math.abs(dx)) return (dy < 0 ? button.popup : button.flingDown) ?? 'none'
  const fling = dx < 0 ? button.flingLeft : button.flingRight
  if (fling) return fling
  return (Math.abs(dx) > 56 && (dx < 0 ? layout.swipeLeft : layout.swipeRight)) || 'none'
}
