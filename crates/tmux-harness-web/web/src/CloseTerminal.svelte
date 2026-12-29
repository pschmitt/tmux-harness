<script lang="ts">
  import { SquareTerminal, Undo2, X } from '@lucide/svelte'
  import CloseButton from './CloseButton.svelte'
  import { closing, endTerminal } from './lib/closing.svelte'
  import { touch } from './lib/layout'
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
    if (asked) {
      box.showModal()
      if (touch()) box.focus()
    } else closing.terminal = undefined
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

<dialog class="window sure" tabindex="-1" bind:this={box} onclose={() => (closing.terminal = undefined)} aria-labelledby="sure-terminal">
  {#if asked}
    <header>
      <span class="mark"><SquareTerminal /></span>
      <div><h2 id="sure-terminal">Close this terminal?</h2><p>{asked.name}</p></div>
    </header>
    <p class="note">
      {changed ? 'Something else runs in it by now. ' : ''}<strong>{asked.command}</strong> ends{asked.panes > 1 ? `, and so does what runs in the other ${asked.panes === 2 ? 'pane' : `${asked.panes - 1} panes`}` : ', with whatever it started'}. This cannot be undone.{last ? ` It is the last window of the tmux session ${asked.sessionName}, which ends too.` : ''}
    </p>
    <div class="ways two">
      <!-- svelte-ignore a11y_autofocus -->
      <button autofocus onclick={() => box.close()}><Undo2 />Keep open</button>
      <button class="danger" disabled={busy} onclick={close}><X />Close terminal</button>
    </div>
  {/if}
  <CloseButton />
</dialog>

<style>
  .mark { display: grid; place-items: center; flex: none; width: 2.4rem; height: 2.4rem; border-radius: 13px; background: var(--well); color: var(--quiet); }
</style>
