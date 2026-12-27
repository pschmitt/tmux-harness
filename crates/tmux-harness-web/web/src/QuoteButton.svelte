<script lang="ts">
  import { TextQuote } from '@lucide/svelte'
  import { tick } from 'svelte'
  import { composer } from './lib/menus'

  /** Stands at the text that is selected in `within`; on a touch screen above `foot`, out of the way of the system's own menu. */
  let { within, foot }: { within?: HTMLElement; foot?: HTMLElement } = $props()

  let button = $state<HTMLElement>()
  let at = $state.raw<{ x: number; y: number }>()
  /** A mouse still selects. */
  let pressed = false
  let soon = 0
  const touch = matchMedia('(pointer: coarse)')

  function range() {
    const now = getSelection()
    if (!now?.rangeCount || now.isCollapsed || !within?.contains(now.anchorNode) || !within.contains(now.focusNode) || !now.toString().trim()) return
    return now.getRangeAt(0)
  }
  async function look() {
    const chosen = composer.quote && !pressed ? range() : undefined
    if (!chosen || !foot) return void (at = undefined)
    at ??= { x: 0, y: 0 }
    await tick()
    const page = button?.offsetParent?.getBoundingClientRect()
    if (!button || !page) return
    const end = foot.getBoundingClientRect().top - button.offsetHeight - 8
    if (touch.matches) return void (at = { x: page.width / 2, y: end - page.top })
    const lines = [...chosen.getClientRects()].filter((r) => r.width)
    const first = lines[0]
    const last = lines.at(-1)
    const top = within!.getBoundingClientRect().top
    if (!first || !last || last.bottom < top || first.top > end) return void (at = undefined)
    const below = last.bottom + 8
    const y = below <= end ? below : Math.max(top + 8, Math.min(end, first.top - button.offsetHeight - 8))
    const half = button.offsetWidth / 2 + 8
    at = { x: Math.max(half, Math.min(page.width - half, (last.left + last.right) / 2 - page.left)), y: y - page.top }
  }
  function later() {
    clearTimeout(soon)
    soon = setTimeout(() => void look(), 120) as unknown as number
  }
  $effect(() => () => clearTimeout(soon))

  function quote() {
    const chosen = range()
    if (!chosen) return
    const text = getSelection()!.toString()
    getSelection()!.removeAllRanges()
    at = undefined
    composer.quote?.(text)
  }
  function onkeydown(event: KeyboardEvent) {
    if (event.code !== 'KeyQ' || !event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || !composer.quote || !range()) return
    event.preventDefault()
    quote()
  }
</script>

<svelte:window {onkeydown} onresize={later} />
<svelte:document
  onselectionchange={later}
  onpointerdown={(e) => { if (e.pointerType === 'mouse' && !button?.contains(e.target as Node)) pressed = true }}
  onpointerup={() => { pressed = false; later() }} onpointercancel={() => (pressed = false)} onscrollcapture={() => { if (at) later() }}
/>

{#if at}
  <!-- Pressing it must not take the selection away -->
  <button bind:this={button} class="quote" style:left="{at.x}px" style:top="{at.y}px" title="Answer this part (Alt Q)" onpointerdown={(e) => e.preventDefault()} onmousedown={(e) => e.preventDefault()} onclick={quote}><TextQuote />Quote</button>
{/if}

<style>
  .quote { position: absolute; z-index: 3; translate: -50%; border-radius: 999px; background: var(--solid); box-shadow: var(--shadow); white-space: nowrap; user-select: none; }
</style>
