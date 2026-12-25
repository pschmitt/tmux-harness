// What the keys below a terminal send.

/** Modifiers of the key row, which hold for the next key. */
export interface Held { ctrl: boolean; alt: boolean; shift: boolean }
export const FREE: Held = { ctrl: false, alt: false, shift: false }

export const MODIFIERS: Record<string, keyof Held> = { CTRL: 'ctrl', ALT: 'alt', SHIFT: 'shift' }

const CURSOR: Record<string, string> = { UP: 'A', DOWN: 'B', RIGHT: 'C', LEFT: 'D', HOME: 'H', END: 'F' }
const TILDE: Record<string, number> = { INS: 2, DEL: 3, PGUP: 5, PGDN: 6, F5: 15, F6: 17, F7: 18, F8: 19, F9: 20, F10: 21, F11: 23, F12: 24 }
const FUNCTION: Record<string, string> = { F1: 'P', F2: 'Q', F3: 'R', F4: 'S' }
const PLAIN: Record<string, string> = { ESC: '\x1b', TAB: '\t', ENTER: '\r', SPACE: ' ', BKSP: '\x7f' }

/** Keys with a name, besides the modifiers. */
export const NAMED = new Set([CURSOR, TILDE, FUNCTION, PLAIN].flatMap(Object.keys))

/** The control character of a key, where it has one. */
function control(key: string): string | undefined {
  if (key === '/' || key === '-') return '\x1f'
  if (key === '|') return '\x1c'
  if (key === '\x7f') return '\x08'
  if (/^[a-z@[\\\]^_ ]$/i.test(key)) return String.fromCharCode(key.toUpperCase().charCodeAt(0) & 31)
}

/** What was typed, with the held keys. Only single characters take them, not reports or pasted text. */
export function typed(data: string, { ctrl, alt, shift }: Held): string {
  if (data.length !== 1) return data
  const key = shift ? data.toUpperCase() : data
  return (alt ? '\x1b' : '') + ((ctrl && control(key)) || key)
}

/** What a key sends: one with a name, a character, or a text. */
export function keyBytes(key: string, held: Held, applicationCursor: boolean): string {
  const modifier = 1 + (held.shift ? 1 : 0) + (held.alt ? 2 : 0) + (held.ctrl ? 4 : 0)
  if (key in CURSOR) return modifier > 1 ? `\x1b[1;${modifier}${CURSOR[key]}` : (applicationCursor ? '\x1bO' : '\x1b[') + CURSOR[key]
  if (key in TILDE) return modifier > 1 ? `\x1b[${TILDE[key]};${modifier}~` : `\x1b[${TILDE[key]}~`
  if (key in FUNCTION) return modifier > 1 ? `\x1b[1;${modifier}${FUNCTION[key]}` : `\x1bO${FUNCTION[key]}`
  if (key === 'TAB' && held.shift) return `${held.alt ? '\x1b' : ''}\x1b[Z`
  return typed(PLAIN[key] ?? key, held)
}

/** The keys of a macro, `CTRL a c`: a modifier holds for the key after it. */
export function macroBytes(keys: string[], held: Held, applicationCursor: boolean): string {
  let now = held
  let bytes = ''
  for (const key of keys) {
    const modifier = MODIFIERS[key]
    if (modifier) now = { ...now, [modifier]: true }
    else {
      bytes += keyBytes(key, now, applicationCursor)
      now = FREE
    }
  }
  return bytes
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
