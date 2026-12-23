// What the keys below a terminal send.

/** Ctrl and Alt of the key row, which hold for one key. */
export interface Held { ctrl: boolean; alt: boolean }

export type Key = 'esc' | 'tab' | 'up' | 'down' | 'left' | 'right' | 'pgup' | 'interrupt' | '/' | '|'

const ARROWS = { up: 'A', down: 'B', right: 'C', left: 'D' }

/** The control character of a key, where it has one. */
function control(key: string): string | undefined {
  if (key === '/') return '\x1f'
  if (key === '|') return '\x1c'
  if (/^[a-z@[\\\]^_ ]$/i.test(key)) return String.fromCharCode(key.toUpperCase().charCodeAt(0) & 31)
}

/** What was typed, with the held keys. Only single characters take them, not reports or pasted text. */
export function typed(data: string, { ctrl, alt }: Held): string {
  if (data.length !== 1) return data
  return (alt ? '\x1b' : '') + ((ctrl && control(data)) || data)
}

export function keyBytes(key: Key, held: Held, applicationCursor: boolean): string {
  const modifier = 1 + (held.alt ? 2 : 0) + (held.ctrl ? 4 : 0)
  if (key === 'pgup') return modifier > 1 ? `\x1b[5;${modifier}~` : '\x1b[5~'
  if (key === 'up' || key === 'down' || key === 'left' || key === 'right') {
    if (modifier > 1) return `\x1b[1;${modifier}${ARROWS[key]}`
    return (applicationCursor ? '\x1bO' : '\x1b[') + ARROWS[key]
  }
  if (key === '/' || key === '|') return typed(key, held)
  return (held.alt ? '\x1b' : '') + { esc: '\x1b', tab: '\t', interrupt: '\x03' }[key]
}

/** The bytes of tmux's prefix, from the name tmux gives it: `C-a`, `C-Space`, `M-x`, a character. */
export function prefixBytes(name: string): string | undefined {
  const found = /^(C-|M-)?(Space|[!-~])$/.exec(name)
  if (!found) return
  const [, modifier, key] = found
  const plain = key === 'Space' ? ' ' : key!
  if (modifier === 'M-') return `\x1b${plain}`
  if (!modifier) return plain
  return /^([a-z\\]| )$/.test(plain) ? control(plain) : undefined
}
