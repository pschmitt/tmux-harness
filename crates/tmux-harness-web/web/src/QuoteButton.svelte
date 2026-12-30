<script lang="ts">
  import { Ellipsis, TextQuote } from '@lucide/svelte'
  import { tick } from 'svelte'
  import { itemsFor, menu } from './lib/menu.svelte'
  import { composer } from './lib/menus'
  import { native } from './lib/native.svelte'
  import { placeAt } from './lib/quote'

  /** Stands at the text that is selected in `within`, above `foot`; on a touch screen out of the way of the system's own menu. */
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
  // The app has Quote in the system's own menu
  native.quote = quote
  $effect(() => () => {
    if (native.quote === quote) native.quote = undefined
    native.quotable(false)
  })

  async function look() {
    const chosen = composer.quote && !pressed ? range() : undefined
    if (!chosen || !foot) return void (at = undefined)
    at ??= { x: 0, y: 0 }
    await tick()
    const page = button?.offsetParent?.getBoundingClientRect()
    if (!button || !page) return
    const lines = [...chosen.getClientRects()].filter((r) => r.width)
    const first = lines[0]
    const last = lines.at(-1)
    const room = { top: within!.getBoundingClientRect().top, end: foot.getBoundingClientRect().top }
    const y = first && last && placeAt(first, last, room, button.offsetHeight, touch.matches)
    if (y === undefined) return void (at = undefined)
    const half = button.offsetWidth / 2 + 8
    at = { x: Math.max(half, Math.min(page.width - half, (last!.left + last!.right) / 2 - page.left)), y: y - page.top }
  }
  function later() {
    if (native.on) native.quotable(!!composer.quote && !!range())
    clearTimeout(soon)
    soon = setTimeout(() => void look(), 120) as unknown as number
  }
  $effect(() => () => clearTimeout(soon))
  // Under an open menu nothing counts as selected; it is again once that is gone
  $effect(() => { if (!menu.shown) later() })

  function quote() {
    const chosen = range()
    if (!chosen) return
    const text = getSelection()!.toString()
    getSelection()!.removeAllRanges()
    at = undefined
    composer.quote?.(text)
  }
  /** All there is for the message, which holding its text no longer opens. */
  function more() {
    const from = range()?.startContainer
    const target = from instanceof Element ? from : from?.parentElement
    const items = target && itemsFor(target, true, true)
    const box = button!.getBoundingClientRect()
    if (items) menu.open({ x: box.left, y: box.top }, items)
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
  <div bind:this={button} class="quote" role="toolbar" tabindex="-1" aria-label="Selected text" style:left="{at.x}px" style:top="{at.y}px" onpointerdown={(e) => e.preventDefault()} onmousedown={(e) => e.preventDefault()}>
    {#if !native.on}<button title="Answer this part (Alt Q)" onclick={quote}><TextQuote />Quote</button>{/if}
    {#if touch.matches}<button class="icon" aria-label="More" title="More" onclick={more}><Ellipsis /></button>{/if}
  </div>
{/if}

<style>
  .quote { position: absolute; z-index: 3; translate: -50%; display: flex; gap: 0.35rem; outline: none; white-space: nowrap; user-select: none; }
  button { border-radius: 999px; background: var(--solid); box-shadow: var(--shadow); }
  @media (pointer: coarse) { button { min-height: 44px; } .icon { min-width: 44px; } }
</style>
