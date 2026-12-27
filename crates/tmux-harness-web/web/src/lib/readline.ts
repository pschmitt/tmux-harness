// Keys of a shell in the text fields: Ctrl U takes away what is before the caret on its line, Ctrl J is a new line.

/** From where to delete: the start of the line; there already, the line break before it. */
export function lineStart(text: string, from: number, to = from): number {
  const start = text.lastIndexOf('\n', from - 1) + 1
  return from && start === from && from === to ? from - 1 : from ? start : 0
}

/** Whether the key was one of them, and there was a field to do it in. Else the browser has its own use for it. */
export function readline(event: KeyboardEvent): boolean {
  if (event.defaultPrevented || event.isComposing || !event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return false
  const run = { u: killLine, j: newLine }[event.key.toLowerCase()]
  if (!run?.(event.target as HTMLElement)) return false
  event.preventDefault()
  return true
}

function killLine(field: HTMLElement): boolean {
  if (field instanceof HTMLTextAreaElement || field instanceof HTMLInputElement) {
    // No caret: a checkbox, a number
    if (field.readOnly || field.selectionStart === null) return false
    const [from, to] = [field.selectionStart, field.selectionEnd!]
    field.setSelectionRange(lineStart(field.value, from, to), to)
    if (field.selectionStart !== field.selectionEnd) document.execCommand('delete')
    return true
  }
  if (!field.isContentEditable) return false
  const range = getSelection()!
  // Firefox knows only the line as it is wrapped
  for (const to of ['paragraphboundary', 'lineboundary']) if (range.isCollapsed) try { range.modify('extend', 'backward', to) } catch { /* the next */ }
  // At the start of a line, or with a selection, as Backspace does it
  document.execCommand('delete')
  return true
}

function newLine(field: HTMLElement): boolean {
  if (field instanceof HTMLTextAreaElement) return !field.readOnly && document.execCommand('insertText', false, '\n')
  return field.isContentEditable && document.execCommand('insertLineBreak')
}
