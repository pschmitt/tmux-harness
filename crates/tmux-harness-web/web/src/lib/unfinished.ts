import { outbox } from './outbox.svelte'
import { unsent } from './uploads.svelte'

/**
 * Something is open that somebody would miss if the page ended now: a text that is being written, a dialog with a picture
 * being edited, files that wait for their prompt, or a prompt on its way. The Android app asks before it updates itself.
 */
export function unfinished(): boolean {
  if (document.querySelector('dialog[open]') || unsent() || outbox.busy.length) return true
  return [...document.querySelectorAll<HTMLElement>('textarea, input[type=text], input:not([type]), [contenteditable=true]')]
    .some((field) => !field.closest('.xterm') && !!(field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement ? field.value : field.textContent)?.trim())
}
