// Answering a part of a message: it goes into the prompt as a Markdown quote.

export function quoted(text: string): string {
  const lines = text.replace(/\r\n?/g, '\n').replace(/\u00a0/g, ' ').split('\n').map((line) => line.trimEnd())
  while (lines.length && !lines[0]) lines.shift()
  while (lines.length && !lines.at(-1)) lines.pop()
  // Between paragraphs the browser puts more empty lines than one
  return lines.filter((line, n) => line || lines[n - 1]).map((line) => (line ? `> ${line}` : '>')).join('\n')
}

/** `draft` with the quote below it, and room to write below that. */
export function withQuote(draft: string, text: string): string {
  const quote = quoted(text)
  if (!quote) return draft
  const before = draft.trimEnd()
  return `${before ? `${before}\n\n` : ''}${quote}\n\n`
}

/** What a phone draws at selected text, in pixels: its menu, mostly above, and the handles below. */
const system = { menu: 64, handles: 30 }

/**
 * Where the button stands (its top) for text from `first` to `last`, two lines of it, between `top` and `end` of the page.
 * On a touch screen it leaves room for the system's menu, which is above the text, or below where the window has no room there.
 */
export function placeAt(first: { top: number }, last: { bottom: number }, room: { top: number; end: number }, height: number, touch: boolean): number | undefined {
  const { top, end } = room
  const lowest = end - height - 8
  if (last.bottom < top || first.top > (touch ? end : lowest)) return
  const above = first.top - height - 8 - (touch ? system.menu : 0)
  const below = last.bottom + 8 + (touch ? system.handles + (first.top < system.menu ? system.menu : 0) : 0)
  if (below <= lowest) return below
  // Neither fits: at the lower end, over the text
  if (touch) return above >= top ? above : lowest
  return Math.max(top + 8, Math.min(lowest, above))
}

/**
 * What the share menu brought, and whether it reads like a passage to answer: a link does not. Chrome shares selected
 * text as `"text" link to it`; for a page of ours only the text is of use.
 */
export function passed(text: string, origin: string): { text: string; quote: boolean } {
  const [, part, link] = /"([^]+)"\s+(https?:\/\/\S+)\s*$/.exec(text) ?? []
  if (part && link && URL.parse(link)?.origin === origin) return { text: part, quote: true }
  return { text, quote: !!text.trim() && !/https?:\/\/\S+\s*$/.test(text) }
}
