/**
 * Calls `then` once something has been gone for `ms` while the page was looked
 * at. A phone freezes a page it does not show: a timer that ran meanwhile, or
 * comes late, says nothing and starts anew. Returns what calls it off.
 */
export function grace(ms: number, then: () => void): () => void {
  let timer: ReturnType<typeof setTimeout> | undefined
  const start = () => {
    clearTimeout(timer)
    const due = Date.now() + ms
    timer = setTimeout(() => {
      timer = undefined
      if (document.hidden) return
      if (Date.now() - due > 1000) return start()
      stop()
      then()
    }, ms)
  }
  const seen = () => { if (!document.hidden) start() }
  const stop = () => {
    clearTimeout(timer)
    document.removeEventListener('visibilitychange', seen)
  }
  document.addEventListener('visibilitychange', seen)
  start()
  return stop
}
