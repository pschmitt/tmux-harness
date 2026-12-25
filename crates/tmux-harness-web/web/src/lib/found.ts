// Where the matches are on the page. They are marked by the browser's own highlights, which leave the page's elements alone.
import { render } from './markdown'

/** Text in one of these does not go on in the next. */
const BLOCKS = 'p, li, pre, div, td, th, h1, h2, h3, h4, h5, h6, blockquote, summary, .title, .detail'
/** Not said by anybody. */
const OURS = 'button, svg, .added, .removed'

/** The text below `root`, and the text nodes with where each begins in it. */
function flatten(root: Node): { text: string; nodes: { node: Text; at: number }[] } {
  const nodes: { node: Text; at: number }[] = []
  let text = ''
  let last: Element | null | undefined
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT, (node) =>
    node instanceof Element && node.matches(OURS) ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT)
  while (walker.nextNode()) {
    const node = walker.currentNode
    if (!(node instanceof Text)) {
      if ((node as Element).tagName === 'BR') text += '\n'
      continue
    }
    const block = node.parentElement?.closest(BLOCKS) ?? null
    if (last !== undefined && block !== last) text += '\n'
    last = block
    nodes.push({ node, at: text.length })
    text += node.data
  }
  return { text, nodes }
}

/** What an answer says, as `flatten` will find it on the page. */
export function plain(markdown: string): string {
  // The nodes of a template are of another document, but of the same classes
  const box = document.createElement('template')
  box.innerHTML = render(markdown)
  return flatten(box.content).text
}

export function ranges(root: Element, wanted: RegExp): Range[] {
  const { text, nodes } = flatten(root)
  const place = (offset: number, end: boolean) => {
    const i = nodes.findLastIndex((n) => (end ? n.at < offset : n.at <= offset))
    const { node, at } = nodes[Math.max(0, i)]!
    return [node, Math.min(offset - at, node.length)] as const
  }
  return [...text.matchAll(wanted)].map((m) => {
    const range = document.createRange()
    range.setStart(...place(m.index, false))
    range.setEnd(...place(m.index + m[0].length, true))
    return range
  })
}

/** Has all that scrolls around it, up to `scroller`, show it in the middle. */
export function show(range: Range, scroller: Element) {
  for (let box = range.startContainer.parentElement; box; box = box.parentElement) {
    const style = getComputedStyle(box)
    const frame = box.getBoundingClientRect()
    const mark = range.getBoundingClientRect()
    if (box === scroller || (/auto|scroll/.test(style.overflowY) && box.scrollHeight > box.clientHeight)) {
      box.scrollTop += mark.top + mark.height / 2 - frame.top - box.clientHeight / 2
    }
    if (box === scroller) return
    if (/auto|scroll/.test(style.overflowX) && (mark.left < frame.left || mark.right > frame.right)) {
      box.scrollLeft += mark.left + mark.width / 2 - frame.left - box.clientWidth / 2
    }
  }
}

/** Marks them all, and the one that is looked at. */
export function mark(all: Range[], one?: Range) {
  if (!('highlights' in CSS)) return
  CSS.highlights.set('found', new Highlight(...all))
  const at = new Highlight(...(one ? [one] : []))
  at.priority = 1
  CSS.highlights.set('found-at', at)
}
export function unmark() {
  if (!('highlights' in CSS)) return
  CSS.highlights.delete('found')
  CSS.highlights.delete('found-at')
}
