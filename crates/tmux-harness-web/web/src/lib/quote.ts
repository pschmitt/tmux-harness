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
