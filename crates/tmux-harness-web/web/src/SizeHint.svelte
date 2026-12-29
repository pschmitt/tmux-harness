<!-- The size of the text while two fingers change it, with the way back to the usual one. In pixels: it does not change with it. -->
<script lang="ts">
  import { ALargeSmall, RotateCcw } from '@lucide/svelte'
  import { fade } from 'svelte/transition'
  import { motion } from './lib/prefs.svelte'
  import { sizing } from './lib/sizing.svelte'
</script>

<div class="room" aria-live="polite">
  {#if sizing.now}
    {const { text, reset } = $derived(sizing.now)}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="sizing" transition:fade={{ duration: motion(160) }} onpointerenter={(e) => { if (e.pointerType === 'mouse') sizing.hold(true) }} onpointerleave={() => sizing.hold(false)}>
      <ALargeSmall /><b>{text}</b>
      <!-- The focus stays where it is, and with it a phone's keyboard -->
      {#if reset}<button class="plain" onpointerdown={(e) => e.preventDefault()} onmousedown={(e) => e.preventDefault()} onclick={reset}><RotateCcw />Reset</button>{/if}
    </div>
  {/if}
</div>

<style>
  /* Below what a terminal says of its width */
  .room { position: fixed; z-index: 4; top: calc(104px + env(safe-area-inset-top)); left: var(--middle, 50%); translate: -50% 0; }
  .sizing { display: flex; align-items: center; gap: 10px; min-height: 48px; padding: 0 18px; border: 1px solid var(--edge); border-radius: 999px; background: var(--raised); box-shadow: var(--shadow); font-size: 16px; white-space: nowrap; user-select: none; -webkit-user-select: none; }
  .sizing:has(button) { padding-right: 5px; }
  .sizing > :global(svg) { width: 20px; height: 20px; color: var(--quiet); }
  b { min-width: 44px; font-weight: 650; font-variant-numeric: tabular-nums; }
  button { gap: 6px; min-height: 38px; padding: 0 14px; border-radius: 999px; background: color-mix(in oklab, var(--link) 14%, transparent); color: var(--link); font-size: 15px; font-weight: 650; }
  button :global(svg) { width: 16px; height: 16px; }
</style>
