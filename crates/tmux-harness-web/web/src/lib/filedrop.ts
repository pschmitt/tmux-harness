// Files dropped on a row or card of a conversation go into its tray, and it opens.

import { tray } from './uploads.svelte'

const files = (event: DragEvent) => !!event.dataTransfer?.types.includes('Files')

/** The attachment of a row or card. Takes a getter, so that it is set up once. */
export const takesFiles = (conversation: () => string) => (node: HTMLElement) => {
  node.dataset.takesFiles = ''
  const show = (on: boolean) => node.toggleAttribute('data-receiving', on)
  function over(event: DragEvent) {
    if (!files(event)) return
    event.preventDefault()
    event.dataTransfer!.dropEffect = 'copy'
    show(true)
  }
  function leave(event: DragEvent) {
    if (!node.contains(event.relatedTarget as Node | null)) show(false)
  }
  function drop(event: DragEvent) {
    show(false)
    if (!files(event)) return
    event.preventDefault()
    const id = conversation()
    tray(id).add(event.dataTransfer!.files)
    location.hash = `#/s/${encodeURIComponent(id)}`
  }
  node.addEventListener('dragenter', over)
  node.addEventListener('dragover', over)
  node.addEventListener('dragleave', leave)
  node.addEventListener('drop', drop)
  return () => {
    node.removeEventListener('dragenter', over)
    node.removeEventListener('dragover', over)
    node.removeEventListener('dragleave', leave)
    node.removeEventListener('drop', drop)
  }
}
