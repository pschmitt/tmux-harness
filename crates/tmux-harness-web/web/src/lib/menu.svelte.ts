// The one context menu of the page. Places say what theirs holds with `context`; ContextMenu.svelte
// asks the innermost of them and shows the answer.
import { isAction, type MenuItem } from './menu'

export interface At {
  target: Element
  /** The selected text, when the menu is asked for on it. */
  selection: string
  touch: boolean
}
type Provider = (at: At) => MenuItem[] | undefined

class Menu {
  shown = $state.raw<{ items: MenuItem[]; x: number; y: number; keyboard: boolean }>()

  open(at: { x: number; y: number; keyboard?: boolean }, items: MenuItem[]) {
    this.shown = { items, x: at.x, y: at.y, keyboard: !!at.keyboard }
  }
  close() {
    this.shown = undefined
  }
}
export const menu = new Menu()

const providers = new WeakMap<Element, Provider>()

/** `{@attach context(...)}`: the menu of an element and what is in it. */
export const context = (provider: Provider) => (node: Element) => {
  providers.set(node, provider)
  // For the styles that keep a long press from selecting
  node.setAttribute('data-menu', '')
  return () => {
    providers.delete(node)
    node.removeAttribute('data-menu')
  }
}

/** Nothing: the browser's own menu. */
export function itemsFor(target: Element, touch: boolean): MenuItem[] | undefined {
  // Theirs has paste and spelling. xterm's hidden field is no field of ours
  if (!target.closest('.xterm') && target.closest('input, textarea, select, [contenteditable]')) return
  if (touch && target.closest('[data-selectable]')) return
  const selected = getSelection()
  const selection = selected && !selected.isCollapsed && selected.containsNode(target, true) ? selected.toString() : ''
  for (let node: Element | null = target; node; node = node.parentElement) {
    const items = providers.get(node)?.({ target, selection, touch })
    if (!items?.length) continue
    if (selection && !items.some((i) => isAction(i) && i.selection)) return
    return items
  }
}
