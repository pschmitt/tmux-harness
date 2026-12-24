<script lang="ts">
  import { ArrowLeft, ArrowRight, ArrowLeftToLine, ArrowRightToLine } from '@lucide/svelte'
  import { onMount } from 'svelte'
  import Hop from './Hop.svelte'
  import { moving } from './lib/move.svelte'
  import { sessions } from './lib/sessions.svelte'
  import type { Drop } from './lib/move'

  let box: HTMLDialogElement
  /** Another computer is chosen: the rest makes room. */
  let away = $state(false)
  onMount(() => box.showModal())

  let s = $derived(sessions.find(moving.sheet ?? ''))
  let all = $derived(s ? moving.of(s.host) : [])
  let own = $derived(all.find((t) => t.id === s?.tmuxSession))
  let others = $derived(all.filter((t) => t !== own))
  let at = $derived(own && s?.windowId ? own.windows.indexOf(s.windowId) : 0)
  let count = $derived(own?.windows.length ?? 1)
  // tmux would close a session that loses its last window
  let alone = $derived(count < 2)
  // Gone meanwhile
  $effect(() => { if (!s) box.close() })

  let places = $derived([
    { name: 'First', icon: ArrowLeftToLine, index: 0, off: at === 0 },
    { name: 'Left', icon: ArrowLeft, index: at - 1, off: at === 0 },
    { name: 'Right', icon: ArrowRight, index: at + 1, off: at >= count - 1 },
    { name: 'Last', icon: ArrowRightToLine, index: count - 1, off: at >= count - 1 },
  ])

  function move(drop: Drop) {
    if (s) void moving.to(s, drop)
    box.close()
  }
</script>

<dialog bind:this={box} onclose={() => (moving.sheet = undefined)} aria-label="Move" onclick={(e) => { if (e.target === box) box.close() }}>
  <h2>Move</h2>
  <p class="what">{s?.title || s?.windowName}<small>Window {s?.windowIndex} of {own?.name}{sessions.several && s ? ` on ${sessions.on(s.host)?.label}` : ''}</small></p>
  {#if sessions.several && s}<Hop session={s} bind:asking={away} ondone={() => box.close()} />{/if}
  {#if !away}
  <h3>To another tmux session</h3>
  {#if !others.length}
    <p class="quiet">There is no other tmux session on this host.</p>
  {:else}
    {#if alone}<p class="quiet">It is the last window of {own?.name}, which tmux would close.</p>{/if}
    <div class="list">
      {#each others as t (t.id)}
        <button disabled={alone} onclick={() => move({ tmuxSession: t.id })}>{t.name}<small>{t.windows.length} {t.windows.length === 1 ? 'window' : 'windows'}</small></button>
      {/each}
    </div>
  {/if}
  <h3>Within {own?.name}</h3>
  <div class="places">
    {#each places as p (p.name)}
      <button disabled={p.off} onclick={() => move({ tmuxSession: own!.id, index: p.index })}><p.icon />{p.name}</button>
    {/each}
  </div>
  <div class="actions"><button onclick={() => box.close()}>Cancel</button></div>
  {/if}
</dialog>

<style>
  dialog { max-height: calc(100dvh - 2rem); overflow-y: auto; width: min(28rem, calc(100vw - 2rem)); }
  h2 { margin-bottom: 0.5rem; }
  h3 { margin: 1.1rem 0 0.5rem; color: var(--quiet); font-size: 0.9rem; font-weight: 600; }
  .what { font-weight: 650; overflow-wrap: anywhere; }
  small { color: var(--quiet); font-size: 0.86rem; font-weight: 400; }
  .what small { display: block; }
  .list { display: grid; gap: 0.4rem; max-height: 15rem; margin: -4px; overflow-y: auto; padding: 4px; }
  .list button { justify-content: space-between; min-height: 2.75rem; overflow-wrap: anywhere; text-align: left; }
  .places { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 0.4rem; }
  .places button { flex-direction: column; gap: 0.1rem; padding: 0.4rem 0.25rem; }
</style>
