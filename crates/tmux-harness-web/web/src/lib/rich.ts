/**
 * Chrome on Android offers images of the keyboard (its clipboard, stickers) only
 * to `contenteditable="true"`, neither to a text field nor to `plaintext-only`.
 * There the prompt is such an element, read and written as plain text by this
 * module. Everybody else keeps the text field.
 */
export const rich = matchMedia('(pointer: coarse)').matches && !/iPhone|iPad|Macintosh/.test(navigator.userAgent)

interface Place { node: Text; at: number }

const isBlock = (node: Node) => node.nodeName === 'DIV' || node.nodeName === 'P'

/** The text of `root`, where each text node starts in it, and the offset of the position `of`. */
export function read(root: Node, of?: { node: Node; offset: number }) {
  let text = ''
  let offset = -1
  const places: Place[] = []
  const visit = (parent: Node) => {
    parent.childNodes.forEach((node, index) => {
      if (of?.node === parent && of.offset === index) offset = text.length
      const before = node.previousSibling
      if (before && (isBlock(node) || isBlock(before))) text += '\n'
      if (node instanceof Text) {
        if (of?.node === node) offset = text.length + of.offset
        places.push({ node, at: text.length })
        text += node.data
      } else if (node.nodeName === 'BR') {
        // The last one of a line only holds the line open
        if (node.nextSibling && !isBlock(node.nextSibling)) text += '\n'
      } else visit(node)
    })
    if (of?.node === parent && of.offset >= parent.childNodes.length) offset = text.length
  }
  visit(root)
  return { text, places, offset }
}

export function write(root: Node, text: string) {
  root.textContent = text
  // A line break at the end shows only with something after it
  if (text.endsWith('\n')) root.appendChild(document.createElement('br'))
}

/** The selection as offsets into the text; at its end when it is elsewhere. */
export function caret(root: Node): [number, number] {
  const now = getSelection()
  const range = now?.rangeCount ? now.getRangeAt(0) : undefined
  if (!range || !root.contains(range.startContainer) || !root.contains(range.endContainer)) {
    const end = read(root).text.length
    return [end, end]
  }
  const at = (node: Node, offset: number) => read(root, { node, offset }).offset
  return [at(range.startContainer, range.startOffset), at(range.endContainer, range.endOffset)]
}

export function select(root: Node, offset: number) {
  const { places } = read(root)
  const place = places.findLast((p) => p.at <= offset)
  if (place) getSelection()?.collapse(place.node, Math.min(offset - place.at, place.node.length))
  else getSelection()?.collapse(root, 0)
}
