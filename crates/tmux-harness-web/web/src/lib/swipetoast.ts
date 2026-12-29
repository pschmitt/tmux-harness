// A notification is swiped away to either side.
import { motion } from './prefs.svelte'
import { swipe } from './swipe'

/** The attachment for a notification. `gone` takes it off the list. */
export const swipeToast = (gone: () => void) => (node: HTMLElement) => {
  let dx = 0
  let leaving = false
  const glide = (ms: number) => (node.style.transition = ms ? `translate ${ms}ms ease-out, opacity ${ms}ms` : '')
  const stop = swipe({
    move(by) {
      if (leaving) return
      dx = by
      glide(0)
      node.style.translate = `${dx}px`
      node.style.opacity = String(1 - Math.min(0.6, Math.abs(dx) / node.offsetWidth))
    },
    end(sure) {
      if (leaving) return
      glide(motion(200))
      if (!sure) return void (node.style.translate = node.style.opacity = '')
      leaving = true
      node.style.translate = `${dx < 0 ? '-' : ''}100vw`
      node.style.opacity = '0'
      setTimeout(() => {
        // Its usual way out would show it once more
        node.style.visibility = 'hidden'
        gone()
      }, motion(200))
    },
  })(node)
  // In the phone's sidebar, whose own swipe closes it
  const mine = (event: Event) => event.stopPropagation()
  node.addEventListener('touchstart', mine, { passive: true })
  return () => {
    stop()
    node.removeEventListener('touchstart', mine)
  }
}
