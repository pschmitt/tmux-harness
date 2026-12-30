// A message that is pulled to the right is quoted, as in a messenger. Pulled far across the screen it is the swipe to
// the conversation before (lib/swipe.ts).

/** From here on letting go quotes, in px. A flick needs less. */
export const READY = 56
/** An answer longer than this many characters is quoted by the paragraph. */
const LONG = 600
const PART = 'li, p, pre, blockquote, table, h1, h2, h3, h4, h5, h6'

/** Where quoting ends and going to another conversation begins, for a page of that width. */
export const reach = (width: number) => Math.min(220, Math.max(150, width * 0.4))

/** How far the message goes with a finger that went `dx`: it gets heavier. */
export const follows = (dx: number) => (dx <= READY ? dx : READY + (dx - READY) * 0.25)

/** The message under the finger, or the part of a long answer. */
export function quotable(target: Element): { node: HTMLElement; whole: boolean } | undefined {
  const message = target.closest<HTMLElement>('.user[data-item], .answer[data-item]')
  const text = message?.querySelector('[data-text]')?.textContent ?? (message?.matches('[data-text]') ? message.textContent : '')
  if (!message || !text?.trim()) return
  if (message.matches('.user') || text.length <= LONG) return { node: message, whole: true }
  const part = target.closest<HTMLElement>(PART)
  return part && message.contains(part) && part.textContent?.trim() ? { node: part, whole: false } : undefined
}
