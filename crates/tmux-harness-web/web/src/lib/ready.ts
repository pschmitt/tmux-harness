// Has what the next terminal needs at hand while its conversation is open: its code, the font and a connection.

import { terminalCode } from './ahead'
import { dial, dialled, hangUp } from './dial'
import { allFaces, ownFont } from './font'

/** The conversation has been open for so long, in ms: not one of those one only swipes past. */
const SETTLED = 1000
/** One who does nothing for a while gets no new connection; the server ends an unused one after 50 s. */
const AGAIN = 5000
const ACTIVITY = ['pointerdown', 'pointermove', 'wheel', 'touchmove', 'keydown']
const USED = 'terminals-used'

/** Whoever never opens a terminal has nothing loaded for one. */
export const used = () => localStorage.getItem(USED) === 'true'
export const use = () => localStorage.setItem(USED, 'true')

const saving = () => !!(navigator as { connection?: { saveData?: boolean } }).connection?.saveData

/** For the terminal of that tmux window, until the returned function is called. */
export function getReady(window: string): () => void {
  if (!used() || saving()) return () => {}
  const over = new AbortController()
  let tried = -Infinity
  const connect = () => {
    if (document.hidden || dialled(window) || performance.now() - tried < AGAIN) return
    tried = performance.now()
    dial(window)
  }
  let fonts = 0 as unknown as ReturnType<typeof setTimeout>
  const settled = setTimeout(() => {
    // The connection first: fonts fill a slow line
    connect()
    fonts = setTimeout(() => { void terminalCode().then(ownFont).then(allFaces).catch(() => {}) }, 500)
    for (const type of ACTIVITY) addEventListener(type, connect, { passive: true, capture: true, signal: over.signal })
    document.addEventListener('visibilitychange', () => (document.hidden ? hangUp() : connect()), { signal: over.signal })
  }, SETTLED)
  return () => {
    clearTimeout(settled)
    clearTimeout(fonts)
    over.abort()
    // The terminal that comes in the place of the conversation takes it at once
    setTimeout(() => { if (dialled(window)) hangUp() }, 3000)
  }
}
