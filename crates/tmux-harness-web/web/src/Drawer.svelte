<!-- The sidebar on a phone: over whatever is open, in from the left. -->
<script lang="ts">
  import type { Snippet } from 'svelte'
  import { swipe } from './lib/swipe'

  let { open = $bindable(), children }: { open: boolean; children: Snippet } = $props()

  let box = $state<HTMLDialogElement>()
  /** What is in it stays until it is off the screen. */
  let there = $state(false)
  let pulled = $state(0)
  $effect(() => {
    if (!box) return
    if (open) {
      there = true
      if (!box.open) box.showModal()
      return
    }
    if (box.open) box.close()
    const gone = setTimeout(() => (there = false), 300)
    return () => clearTimeout(gone)
  })
  // To the right a row's own swipe goes on
  const away = swipe({
    move: (dx) => (pulled = Math.min(0, dx)),
    end: (by) => {
      pulled = 0
      if (by === 1) open = false
    },
  })
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<dialog
  bind:this={box} class={['drawer', { pulled }]} aria-label="Sidebar" style:translate={pulled ? `${pulled}px` : undefined} {@attach away}
  onclose={() => (open = false)} onclick={(e) => { if ((e.target as Element).closest('a[href]')) open = false }}
>
  {#if there}{@render children()}{/if}
</dialog>

<style>
  .drawer {
    position: fixed; inset: 0 auto 0 0; width: min(86vw, 24rem); height: 100dvh; max-height: none; margin: 0; padding: 0; overflow: hidden;
    border-width: 0 1px 0 0; border-radius: 0 24px 24px 0; background: var(--page); outline: none; opacity: 1; transform: translateX(-102%);
    transition: transform 0.22s ease-in, translate 0.22s, display 0.22s allow-discrete, overlay 0.22s allow-discrete;
  }
  .drawer[open] { transform: none; transition: transform 0.28s cubic-bezier(0.2, 0.8, 0.2, 1), translate 0.22s; }
  .drawer.pulled { transition: none; }
  /* A blur costs too much on every frame of the slide */
  .drawer::backdrop { background: oklch(0.12 0.02 var(--hue) / 0.55); backdrop-filter: none; }
  @starting-style { .drawer[open] { opacity: 1; transform: translateX(-102%); } }
  @media (prefers-reduced-motion: reduce) { .drawer, .drawer[open] { transition: none; } }
</style>
