// What the size of the text is, for a moment after it was changed, and the way back.
import { keeping } from './pinch'
import { prefs, setTextSize } from './prefs.svelte'

interface Shown { text: string; reset?: () => void }

/** Long enough to go for the button. */
const STAYS = 3000

class Sizing {
  now = $state.raw<Shown>()
  #timer: ReturnType<typeof setTimeout> | undefined
  #held = false

  show(now: Shown) {
    this.now = now
    this.#wait()
  }
  #wait() {
    clearTimeout(this.#timer)
    if (!this.#held) this.#timer = setTimeout(() => (this.now = undefined), STAYS)
  }
  /** The pointer is on it. */
  hold(on: boolean) {
    this.#held = on
    if (this.now) this.#wait()
  }
}
export const sizing = new Sizing()

/** That of the page. */
export function showTextSize() {
  const reset = () => { keeping(() => setTextSize(100)); showTextSize() }
  sizing.show({ text: `${prefs.textSize}%`, reset: prefs.textSize === 100 ? undefined : reset })
}
