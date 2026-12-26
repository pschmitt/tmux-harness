<script lang="ts">
  import { Undo2, X } from '@lucide/svelte'
  import { closing, end } from './lib/closing.svelte'

  let box: HTMLDialogElement
  let busy = $state.raw(false)
  $effect(() => { if (closing.asked && !box.open) box.showModal() })

  async function close() {
    busy = true
    await end(closing.asked!.id)
    busy = false
    box.close()
  }
</script>

<dialog bind:this={box} onclose={() => (closing.asked = undefined)}>
  <h2>Close this conversation?</h2>
  <p>The agent ends and its tmux pane closes{closing.asked?.phase === 'working' ? ', although it is still working' : closing.asked?.phase === 'waiting' ? ', although it is waiting for your answer' : ''}. You can resume it later.</p>
  <div class="actions">
    <button onclick={() => box.close()}><Undo2 />Keep open</button>
    <button class="danger" disabled={busy} onclick={close}><X />Close conversation</button>
  </div>
</dialog>
