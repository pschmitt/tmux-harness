<script lang="ts">
  import { Undo2, X } from '@lucide/svelte'
  import { closing, end } from './lib/closing.svelte'
  import { hostOf } from './lib/hosts'
  import { sessions } from './lib/sessions.svelte'
  import { shelf, ShelfIcon } from './lib/shelf.svelte'

  let box: HTMLDialogElement
  let busy = $state.raw(false)
  $effect(() => { if (closing.asked && !box.open) box.showModal() })

  let asked = $derived(closing.asked)
  let still = $derived(
    asked?.phase === 'working' ? ', although it is still working'
    : asked?.phase === 'waiting' ? ', although it is waiting for your answer'
    : asked && sessions.find(asked.id)?.tasks?.some((t) => t.status === 'running') ? ', and what it runs in the background ends too' : '',
  )

  async function close(how: (id: string) => Promise<boolean>) {
    busy = true
    await how(closing.asked!.id)
    busy = false
    box.close()
  }
</script>

<dialog bind:this={box} onclose={() => (closing.asked = undefined)}>
  <h2>{asked?.shelve ? 'Shelve' : 'Close'} this conversation?</h2>
  <p>The agent ends and its tmux pane closes{still}. {asked?.shelve ? 'It stays on the shelf until you go on with it.' : 'You can resume it later.'}</p>
  <div class="actions">
    <button onclick={() => box.close()}><Undo2 />Keep open</button>
    {#if asked && shelf.knows(hostOf(asked.id))}<button class={{ primary: asked.shelve }} disabled={busy} onclick={() => close((id) => shelf.put(id))}><ShelfIcon />Shelve</button>{/if}
    {#if !asked?.shelve}<button class="danger" disabled={busy} onclick={() => close(end)}><X />Close conversation</button>{/if}
  </div>
</dialog>
