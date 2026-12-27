// Ctrl U in a text field, as in readline and Emacs' shells: away with what is before the caret on its line.

/** From where to delete: the start of the line; there already, the line break before it. */
export function lineStart(text: string, from: number, to = from): number {
  const start = text.lastIndexOf('\n', from - 1) + 1
  return from && start === from && from === to ? from - 1 : from ? start : 0
}

/** Whether the key was this one, and there was a field to do it in. */
export function killLine(event: KeyboardEvent): boolean {
  if (event.defaultPrevented || event.isComposing || !event.ctrlKey || event.altKey || event.metaKey || event.shiftKey || event.key.toLowerCase() !== 'u') return false
  const field = event.target as HTMLElement
  if (field instanceof HTMLTextAreaElement || field instanceof HTMLInputElement) {
    // No caret: a checkbox, a number
    if (field.readOnly || field.selectionStart === null) return false
    const [from, to] = [field.selectionStart, field.selectionEnd!]
    field.setSelectionRange(lineStart(field.value, from, to), to)
    if (field.selectionStart !== field.selectionEnd) document.execCommand('delete')
  } else if (field.isContentEditable) {
    const range = getSelection()!
    if (range.isCollapsed) range.modify('extend', 'backward', 'paragraphboundary')
    // At the start of a line, or with a selection, as Backspace does it
    document.execCommand('delete')
  } else return false
  // Else the browser shows the source of the page
  event.preventDefault()
  return true
}
