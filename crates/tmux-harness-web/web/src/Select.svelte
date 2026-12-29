<script lang="ts" module>
  import type { Action } from './lib/menu'

  export interface Option extends Pick<Action, 'icon' | 'mark' | 'host'> {
    value: string
    label: string
    hint?: string
    disabled?: boolean
  }
</script>

<script lang="ts">
  import { ChevronDown } from '@lucide/svelte'
  import type { Snippet } from 'svelte'
  import { join } from './lib/menu'
  import { menu } from './lib/menu.svelte'

  /** A field with a few values to choose from. They show in the page's own menu, on a phone a sheet, not the browser's list. */
  let { value = $bindable(), options, more = [], label, title, icon, pill = false, set = false, onchange }: {
    value: string
    options: Option[]
    /** What else can be done there, below a line. */
    more?: Action[]
    label: string
    title?: string
    icon?: Snippet
    pill?: boolean
    /** Marked as other than usual. */
    set?: boolean
    onchange?: (value: string) => void
  } = $props()

  let shown = $derived(options.find((o) => o.value === value)?.label ?? value)

  function open(node: HTMLElement, keyboard: boolean) {
    const { left, top, bottom, width } = node.getBoundingClientRect()
    menu.open({ x: left, y: bottom + 6, above: top - 6, width, keyboard }, join([
      { heading: label },
      ...options.map((o) => ({ label: o.label, icon: o.icon, mark: o.mark, host: o.host, hint: o.hint, disabled: o.disabled, checked: o.value === value, run: () => {
        if (o.value === value) return
        value = o.value
        onchange?.(o.value)
      } })),
    ], more))
  }
  function keys(event: KeyboardEvent & { currentTarget: HTMLElement }) {
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return
    event.preventDefault()
    open(event.currentTarget, true)
  }
</script>

<!-- A click made by a key has no detail -->
<button type="button" class={['select', { pill, set }]} aria-haspopup="menu" aria-label="{label}, {shown}" {title} onclick={(e) => open(e.currentTarget, !e.detail)} onkeydown={keys}>
  {@render icon?.()}<span>{shown}</span><ChevronDown />
</button>

<style>
  .select { justify-content: flex-start; gap: 0.55rem; width: 100%; min-width: 0; min-height: 2.6rem; padding: 0.45rem 0.7rem 0.45rem 0.8rem; background: var(--well); font-weight: 400; text-align: left; }
  .select:active:not(:disabled) { scale: 0.98; }
  .set { border-color: var(--link); }
  span { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .select > :global(svg) { flex: none; width: 1.1rem; height: 1.1rem; }
  .select > :global(svg:last-child) { width: 0.95rem; color: var(--quiet); }
  .pill { width: auto; max-width: 17rem; min-height: 2.3rem; padding: 0 0.6rem 0 0.75rem; border-radius: 999px; background: none; color: var(--quiet); font-size: 0.93rem; }
</style>
