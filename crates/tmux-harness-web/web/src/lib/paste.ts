import { toast } from './toasts.svelte'

/** Browsers over plain HTTP have no clipboard, and some let no page read it. */
export const canPaste = () => !!navigator.clipboard?.read

/**
 * The images of the clipboard. A phone's text field takes text only, so its
 * own paste leaves them out.
 */
export async function pastedImages(): Promise<File[]> {
  let items: ClipboardItems
  try {
    items = await navigator.clipboard.read()
  } catch {
    toast('Clipboard access is blocked. Allow it for this page.')
    return []
  }
  const files: File[] = []
  for (const item of items) {
    const type = item.types.find((t) => t.startsWith('image/'))
    if (type) files.push(new File([await item.getType(type)], `pasted.${type.slice(6).replace(/\+.*/, '')}`, { type }))
  }
  if (!files.length) toast('No image in the clipboard')
  return files
}
