<!-- To which other computer a conversation without a window goes. -->
<script lang="ts">
  import { X } from '@lucide/svelte'
  import { onMount } from 'svelte'
  import Hop from './Hop.svelte'
  import { managing } from './lib/manage.svelte'

  let box: HTMLDialogElement
  const away = managing.away!
  let asking = $state(false)
  onMount(() => { box.showModal(); box.focus() })
</script>

<dialog bind:this={box} tabindex="-1" onclose={() => (managing.away = undefined)} aria-labelledby="away-title">
  <header>
    <h2 id="away-title">Move “{away.title}”</h2>
    <button class="plain icon" aria-label="Close" onclick={() => box.close()}><X /></button>
  </header>
  <Hop session={away} closed={away.shelved ? 'shelved' : 'recorded'} bind:asking ondone={() => box.close()} />
</dialog>

<style>
  dialog { width: min(30rem, calc(100vw - 2rem)); padding: 1rem 1.25rem 1.25rem; outline: none; }
  header { display: flex; align-items: start; justify-content: space-between; gap: 0.6rem; }
  h2 { margin: 0; overflow-wrap: anywhere; font-size: 1.25rem; line-height: 1.3; }
  @media (max-width: 50rem) {
    dialog { width: 100%; max-width: 100%; max-height: 88dvh; margin: auto 0 0; border-width: 1px 0 0; border-radius: 22px 22px 0 0; padding-bottom: max(1.25rem, env(safe-area-inset-bottom)); }
  }
</style>
