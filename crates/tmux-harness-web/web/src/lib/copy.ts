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
