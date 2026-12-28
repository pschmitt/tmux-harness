<script lang="ts">
  import { Undo2, X } from '@lucide/svelte'
  import { closing, endTerminal } from './lib/closing.svelte'
  import type { TmuxWindow } from './lib/types'
  import { windows } from './lib/windows.svelte'

  let box: HTMLDialogElement
  let busy = $state.raw(false)
  let changed = $state.raw(false)
  /** As it was when the question was put: the answer is for that. */
  let asked = $state.raw<TmuxWindow>()
  let last = $derived(!!asked && !windows.all.some((w) => w.session === asked!.session && w.id !== asked!.id))

  $effect(() => {
    if (!closing.terminal || box.open) return
    asked = windows.all.find((w) => w.id === closing.terminal)
    changed = false
    if (asked) box.showModal()
    else closing.terminal = undefined
  })

  async function close() {
    busy = true
    const done = await endTerminal(asked!)
    busy = false
    const now = windows.all.find((w) => w.id === asked!.id)
    if (done !== 'changed' || !now) return box.close()
    changed = true
    asked = now
  }
</script>

<dialog bind:this={box} onclose={() => (closing.terminal = undefined)}>
  {#if asked}
    <h2>Close this terminal?</h2>
    <p>
      {changed ? 'Something else runs in it by now. ' : ''}<strong>{asked.command}</strong> ends{asked.panes > 1 ? `, and so does what runs in the other ${asked.panes === 2 ? 'pane' : `${asked.panes - 1} panes`}` : ', with whatever it started'}. This cannot be undone.{last ? ` It is the last window of the tmux session ${asked.sessionName}, which ends too.` : ''}
    </p>
    <div class="actions">
      <button onclick={() => box.close()}><Undo2 />Keep open</button>
      <button class="danger" disabled={busy} onclick={close}><X />Close terminal</button>
    </div>
  {/if}
</dialog>
