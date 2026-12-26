import { toast, toasts } from './toasts.svelte'

/** A button that copies `text()` and says so. */
export function copyButton(label: string, text: () => string): HTMLButtonElement {
  const button = document.createElement('button')
  button.type = 'button'
  button.className = 'plain'
  button.textContent = label
  button.onclick = async () => {
    try {
      await navigator.clipboard.writeText(text())
      button.textContent = 'Copied'
    } catch {
      button.textContent = 'Not allowed to copy'
    }
    setTimeout(() => (button.textContent = label), 1600)
  }
  return button
}

/** For a menu, which is gone by the time it could say so itself. The text may still be on its way. */
export async function copyText(text: string | Promise<string>) {
  try {
    // A promise keeps the right to write that the click gave
    if (typeof text === 'string') await navigator.clipboard.writeText(text)
    else await navigator.clipboard.write([new ClipboardItem({ 'text/plain': text.then((t) => new Blob([t], { type: 'text/plain' })) })])
    // One is enough for copies in a row
    if (!toasts.some((t) => t.text === 'Copied')) toast('Copied')
  } catch {
    toast('This browser did not let it be copied')
  }
}

export async function copyImage(url: string) {
  try {
    // The clipboard takes PNG only
    const png = (async () => {
      let source: Blob | HTMLImageElement
      if (url.startsWith('data:')) {
        // The page's policy does not let those be fetched
        source = Object.assign(new Image(), { src: url })
        await source.decode()
      } else source = await (await fetch(url)).blob()
      const bitmap = await createImageBitmap(source)
      const canvas = new OffscreenCanvas(bitmap.width, bitmap.height)
      canvas.getContext('2d')!.drawImage(bitmap, 0, 0)
      return canvas.convertToBlob()
    })()
    await navigator.clipboard.write([new ClipboardItem({ 'image/png': png })])
    toast('Image copied')
  } catch {
    toast('This browser did not let the image be copied')
  }
}
