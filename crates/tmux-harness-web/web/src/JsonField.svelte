<script lang="ts">
  import { highlight } from './lib/markdown'

  // A text field draws no colours: the coloured text lies below it, letter on letter, and its own is see-through
  let { value, label, wrong, oninput }: { value: string; label: string; wrong?: number; oninput: (text: string) => void } = $props()

  let markup = $derived(highlight(value, 'json'))
  let count = $derived(value.split('\n').length)

  /** A new line starts where the one before it did, or deeper after a bracket. */
  function newline(event: InputEvent & { currentTarget: HTMLTextAreaElement }) {
    if (event.inputType !== 'insertLineBreak') return
    const { selectionStart: from, selectionEnd: to, value: text } = event.currentTarget
    const before = text.slice(text.lastIndexOf('\n', from - 1) + 1, from)
    const indent = /^ */.exec(before)![0]
    const opens = /[[{]\s*$/.test(before)
    const closes = opens && /^[\]}]/.test(text.slice(to))
    event.preventDefault()
    const field = event.currentTarget
    // The only way that undo knows of
    document.execCommand('insertText', false, `\n${indent}${opens ? '  ' : ''}${closes ? `\n${indent}` : ''}`)
    if (closes) field.setSelectionRange(from + indent.length + 3, from + indent.length + 3)
  }
</script>

<div class="json">
  <div class="numbers" aria-hidden="true">{#each { length: count } as _, i (i)}<span class={{ wrong: wrong === i + 1 }}>{i + 1}</span>{/each}</div>
  <div class="text">
    <!-- eslint-disable-next-line svelte/no-at-html-tags -->
    <pre aria-hidden="true">{@html markup}{'\n'}</pre>
    <textarea aria-label={label} wrap="off" autocapitalize="off" autocomplete="off" spellcheck="false" {value} onbeforeinput={newline} oninput={(e) => oninput(e.currentTarget.value)}></textarea>
  </div>
</div>

<style>
  .json { display: flex; max-height: min(26rem, 55dvh); overflow: auto; margin-top: 0.5rem; border: 1px solid var(--edge); border-radius: 12px; background: var(--well); font: 0.85rem/1.5 var(--mono); }
  .json:focus-within { border-color: var(--link); }
  .numbers { position: sticky; left: 0; z-index: 1; flex: none; display: grid; align-content: start; height: max-content; min-height: 100%; padding: 0.6rem 0.6rem 0.6rem 0.7rem; background: inherit; color: var(--quiet); text-align: right; user-select: none; }
  .numbers .wrong { color: var(--failed); font-weight: 700; }
  .text { flex: 1 0 auto; display: grid; height: max-content; min-height: 100%; }
  .text > * { grid-area: 1 / 1; margin: 0; padding: 0.6rem 0.8rem 0.6rem 0.2rem; border: 0; border-radius: 0; background: none; font: inherit; letter-spacing: normal; tab-size: 2; white-space: pre; }
  pre { overflow: visible; pointer-events: none; }
  textarea { width: 100%; min-width: 0; height: 100%; min-height: 0; overflow: hidden; resize: none; outline: none; color: transparent; caret-color: var(--text); }
  textarea::selection { background: color-mix(in oklab, var(--link) 35%, transparent); color: transparent; }
</style>
