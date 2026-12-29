<!-- To which other computer a conversation without a window goes. -->
<script lang="ts">
  import CloseButton from './CloseButton.svelte'
  import { onMount } from 'svelte'
  import Hop from './Hop.svelte'
  import { managing } from './lib/manage.svelte'

  let box: HTMLDialogElement
  const away = managing.away!
  let asking = $state(false)
  onMount(() => { box.showModal(); box.focus() })
</script>

<dialog class="window" bind:this={box} tabindex="-1" onclose={() => (managing.away = undefined)} aria-labelledby="away-title">
  <header class="head">
    <h2 id="away-title">Move “{away.title}”</h2>
  </header>
  <Hop session={away} closed={away.shelved ? 'shelved' : 'recorded'} bind:asking ondone={() => box.close()} />
  <CloseButton />
</dialog>

<style>
  dialog { width: min(30rem, calc(100vw - 2rem)); }
</style>
