// A conversation swiped away in the list or on the board is closed.
import { closing, end } from './closing.svelte'
import { phone } from './layout'
import { motion } from './prefs.svelte'
import { away, swipe } from './swipe'
import type { Session } from './types'

/** In a turn, which reopening would not bring back. */
const busy = (s: Session) => s.state === 'working' || s.state === 'waiting'

/** The attachment for a row or card. On a phone only to the left: the other way
 * opens the sidebar. It styles itself by the class `going`, `sure` and `--go` (0 to 1). */
export const swipeAway = (session: () => Session | undefined) => (node: HTMLElement) => {
  let dx = 0
  let leaving = false
  const glide = (ms: number) => (node.style.transition = ms ? `translate ${ms}ms ease-out, opacity ${ms}ms` : '')
  function back() {
    leaving = false
    glide(motion(220))
    node.style.translate = node.style.opacity = ''
    node.classList.remove('sure')
    setTimeout(() => {
      if (node.style.translate || leaving) return
      node.classList.remove('going')
      glide(0)
    }, motion(220))
  }
  return swipe({
    far: (dx, ms) => away(dx, ms, node.offsetWidth),
    // Held first, it is dragged or has its menu
    within: 350,
    move(by, sure) {
      if (leaving || !session()) return
      if (phone.current && by > 0) {
        by = 0
        sure = 0
      }
      dx = by
      glide(0)
      node.classList.add('going')
      node.classList.toggle('sure', sure !== 0)
      node.style.setProperty('--go', String(Math.min(1, Math.abs(dx) / Math.max(110, node.offsetWidth * 0.36))))
      node.style.translate = `${dx}px`
    },
    end(sure) {
      const s = session()
      if (leaving || !node.style.translate) return
      if (!sure || !s || (phone.current && sure < 0)) return back()
      if (busy(s)) {
        back()
        closing.asked = { id: s.id, phase: s.state }
        return
      }
      leaving = true
      glide(motion(200))
      node.style.translate = `${dx < 0 ? '-' : ''}110%`
      node.style.opacity = '0'
      // Gone with its conversation, or back if that did not close
      void end(s.id, false).then((closed) => { if (!closed) back() })
    },
  })(node)
}
