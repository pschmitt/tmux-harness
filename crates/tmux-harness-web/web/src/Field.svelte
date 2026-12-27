<script lang="ts">
  import type { HTMLAttributes } from 'svelte/elements'
  import { caret as caretOf, read, rich, select as selectIn, write } from './lib/rich'

  /** Where one writes: a text field, or what stands in for it (lib/rich.ts). */
  let { value = $bindable(''), placeholder, onlook, onpaste, ...rest }: {
    value?: string
    placeholder: string
    /** The text or the caret changed. */
    onlook: () => void
    onpaste: (event: ClipboardEvent) => void
  } & Omit<HTMLAttributes<HTMLElement>, 'onpaste'> = $props()

  let area = $state<HTMLTextAreaElement>()
  let page = $state<HTMLElement>()
  const element = () => (page ?? area)!

  export const focus = (options?: FocusOptions) => element().focus(options)
  export const blur = () => element().blur()
  export const focused = () => document.activeElement === element()
  export const contains = (node: EventTarget | null) => element().contains(node as Node)
  export const caret = (): [number, number] => (page ? caretOf(page) : [area!.selectionStart, area!.selectionEnd])
  export function select(offset: number) {
    if (page) selectIn(page, offset)
    else area!.setSelectionRange(offset, offset)
    // The browser shows the caret only once something is typed
    if (offset >= value.length) element().scrollTop = element().scrollHeight
  }

  // Only what did not come from here: writing would break the word the keyboard is at
  $effect(() => {
    if (!page || read(page).text === value) return
    write(page, value)
    if (focused()) selectIn(page, value.length)
  })

  const type = (text: string) => document.execCommand('insertText', false, text)

  function paste(event: ClipboardEvent) {
    onpaste(event)
    if (!page || event.defaultPrevented) return
    event.preventDefault()
    type(event.clipboardData?.getData('text/plain') ?? '')
  }
  function beforeinput(event: InputEvent) {
    if (event.inputType.startsWith('format')) event.preventDefault()
    else if (event.inputType === 'insertFromDrop') {
      event.preventDefault()
      type(event.dataTransfer?.getData('text/plain') ?? '')
    }
  }
</script>

<svelte:document onselectionchange={() => { if (page && focused()) onlook() }} />

{#if rich}
  <div {...rest} bind:this={page} class={['prompt-field', { empty: !value }]} contenteditable="true" autocapitalize="sentences" spellcheck="true"
    data-placeholder={placeholder} aria-placeholder={placeholder} onpaste={paste} onbeforeinput={beforeinput}
    oninput={() => { value = read(page!).text; onlook() }}></div>
{:else}
  <textarea {...rest} bind:this={area} bind:value class="prompt-field" {placeholder} rows="1" onpaste={paste} oninput={onlook} onselectionchange={onlook}></textarea>
{/if}

<style>
  .prompt-field { flex: 1 1 0; min-width: 0; max-height: min(14rem, 32dvh); min-height: 2.5rem; padding: 0.5rem 0.4rem 0.5rem 0.125rem; line-height: 1.5rem; border: 0; border-radius: 0; background: none; outline: none; }
  textarea { resize: none; field-sizing: content; }
  textarea::placeholder { overflow: hidden; color: var(--quiet); text-overflow: ellipsis; white-space: nowrap; opacity: 1; }
  div { position: relative; overflow: hidden auto; white-space: pre-wrap; overflow-wrap: anywhere; cursor: text; }
  .empty::before { content: attr(data-placeholder); position: absolute; right: 0.4rem; left: 0.125rem; overflow: hidden; color: var(--quiet); text-overflow: ellipsis; white-space: nowrap; pointer-events: none; }
  @media (pointer: coarse) { .prompt-field { min-height: 2.75rem; padding-block: 0.625rem; } }
</style>
