<!-- The sidebar on a phone: over whatever is open, in from the left. -->
<script lang="ts">
  import type { Snippet } from 'svelte'
  import { swipe } from './lib/swipe'

  let { open = $bindable(), children }: { open: boolean; children: Snippet } = $props()

  let box = $state<HTMLDialogElement>()
  /** What is in it stays until it is off the screen. */
  let there = $state(false)
  /** How far to the left of its place a finger has it, px. */
  let pulled = $state<number>()
  function show() {
    there = true
    if (!box!.open) box!.showModal()
  }
  $effect(() => {
    if (!box) return
    if (open) show()
    else if (box.open && pulled === undefined) box.close()
  })
  function closed() {
    open = false
    setTimeout(() => { if (!box?.open) there = false }, 300)
  }
  /** A finger on the page pulls it in from the left. */
  export function pull(dx: number) {
    if (dx <= 0 && pulled === undefined) return
    show()
    pulled = Math.min(0, dx - box!.offsetWidth)
  }
  export function letGo(stay: boolean) {
    if (pulled === undefined) return
    pulled = undefined
    open = stay
    if (!stay) box!.close()
  }
  const away = swipe({
    // Held first, a row in it is dragged
    within: 350,
    move: (dx) => (pulled = Math.min(0, dx)),
    end: (by) => {
      pulled = undefined
      if (by === 1) open = false
    },
  })
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<dialog
  bind:this={box} class={['drawer', { pulled: pulled !== undefined }]} aria-label="Sidebar" style:translate={pulled === undefined ? undefined : `${pulled}px`} {@attach away}
  onclose={closed} onclick={(e) => { if ((e.target as Element).closest('a[href]')) open = false }}
>
  {#if there}{@render children()}{/if}
</dialog>

<style>
  .drawer {
    position: fixed; inset: 0 auto 0 0; width: min(86vw, 24rem); height: 100dvh; max-height: none; margin: 0; padding: 0; overflow: hidden;
    border-width: 0 1px 0 0; border-radius: 0 24px 24px 0; background: var(--page); outline: none; opacity: 1; transform: translateX(-102%);
    transition: transform 0.22s ease-out, translate 0.22s ease-out, display 0.22s allow-discrete, overlay 0.22s allow-discrete;
  }
  .drawer[open] { transform: none; transition: transform 0.28s cubic-bezier(0.2, 0.8, 0.2, 1), translate 0.28s cubic-bezier(0.2, 0.8, 0.2, 1); }
  .drawer[open].pulled { transition: none; }
  /* A blur costs too much on every frame of the slide */
  .drawer::backdrop { background: oklch(0.12 0.02 var(--hue) / 0.55); backdrop-filter: none; }
  @starting-style { .drawer[open] { opacity: 1; transform: translateX(-102%); } }
  @media (prefers-reduced-motion: reduce) { .drawer, .drawer[open] { transition: none; } }
</style>
