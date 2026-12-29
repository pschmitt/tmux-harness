<script lang="ts">
  import { TriangleAlert, Undo2, X } from '@lucide/svelte'
  import CloseButton from './CloseButton.svelte'
  import AgentMark from './AgentMark.svelte'
  import { closing, end } from './lib/closing.svelte'
  import { hostOf } from './lib/hosts'
  import { touch } from './lib/layout'
  import { sessions } from './lib/sessions.svelte'
  import { shelf, ShelfIcon } from './lib/shelf.svelte'

  let box: HTMLDialogElement
  let busy = $state.raw(false)
  $effect(() => {
    if (!closing.asked || box.open) return
    box.showModal()
    // A finger needs no button ringed
    if (touch()) box.focus()
  })

  let asked = $derived(closing.asked)
  let about = $derived(asked && sessions.find(asked.id))
  /** What closing it would cut off. */
  let still = $derived(
    asked?.phase === 'working' ? 'It is still working.'
    : asked?.phase === 'waiting' ? 'It is waiting for your answer.'
    : about?.tasks?.some((t) => t.status === 'running') ? 'What it runs in the background ends too.' : '',
  )

  async function close(how: (id: string) => Promise<boolean>) {
    busy = true
    await how(closing.asked!.id)
    busy = false
    box.close()
  }
</script>

<dialog class="window sure" tabindex="-1" bind:this={box} onclose={() => (closing.asked = undefined)} aria-labelledby="sure-title">
  <header>
    {#if about}<AgentMark agent={about.agent} color={about.color} state={about.state} />{/if}
    <div>
      <h2 id="sure-title">{asked?.shelve ? 'Shelve' : 'Close'} this conversation?</h2>
      <p>{about?.title || about?.windowName}</p>
    </div>
  </header>
  {#if still}<p class="note"><TriangleAlert />{still}</p>{/if}
  {#if asked?.shelve}
    <div class="ways two">
      <!-- svelte-ignore a11y_autofocus -->
      <button autofocus onclick={() => box.close()}><Undo2 />Keep open</button>
      <button class="primary" disabled={busy} onclick={() => close((id) => shelf.put(id))}><ShelfIcon />Shelve</button>
    </div>
  {:else}
    <div class="ways">
      {#if asked && shelf.knows(hostOf(asked.id))}
        <button class="way" disabled={busy} onclick={() => close((id) => shelf.put(id))}><ShelfIcon /><span><b>Shelve</b><small>Stays in the sidebar, to go on later</small></span></button>
      {/if}
      <button class="way danger" disabled={busy} onclick={() => close(end)}><X /><span><b>Close conversation</b><small>You find it under Resume</small></span></button>
      <!-- svelte-ignore a11y_autofocus -->
      <button class="plain" autofocus onclick={() => box.close()}><Undo2 />Keep open</button>
    </div>
  {/if}
  <CloseButton />
</dialog>

<style>
  .note { display: flex; align-items: center; gap: 0.6rem; padding: 0.55rem 0.8rem; border-radius: 12px; background: color-mix(in oklab, var(--yellow) 14%, transparent); font-size: 0.93rem; }
  .note :global(svg) { flex: none; width: 1.1rem; height: 1.1rem; color: var(--yellow); }
</style>
