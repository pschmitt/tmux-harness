<!-- Where a conversation can go: another computer, another tmux session, another place in its own. -->
<script lang="ts">
  import { ArrowLeft, ArrowRight, ArrowLeftToLine, ArrowRightToLine, SquareTerminal } from '@lucide/svelte'
  import Hop from './Hop.svelte'
  import { moving } from './lib/move.svelte'
  import { sessions } from './lib/sessions.svelte'
  import type { Drop } from './lib/move'
  import type { Session } from './lib/types'

  /** `away`: another computer is chosen, and the rest makes room. */
  let { session: s, away = $bindable(), ondone }: { session: Session; away: boolean; ondone: () => void } = $props()

  let all = $derived(moving.of(s.host))
  let own = $derived(all.find((t) => t.id === s.tmuxSession))
  let others = $derived(all.filter((t) => t !== own))
  let at = $derived(own && s.windowId ? own.windows.indexOf(s.windowId) : 0)
  let count = $derived(own?.windows.length ?? 1)
  // tmux would close a session that loses its last window
  let alone = $derived(count < 2)

  let places = $derived([
    { name: 'First', icon: ArrowLeftToLine, index: 0, off: at === 0 },
    { name: 'Left', icon: ArrowLeft, index: at - 1, off: at === 0 },
    { name: 'Right', icon: ArrowRight, index: at + 1, off: at >= count - 1 },
    { name: 'Last', icon: ArrowRightToLine, index: count - 1, off: at >= count - 1 },
  ])

  function move(drop: Drop) {
    void moving.to(s, drop)
    ondone()
  }
</script>

<div>
  <p class="quiet">Window {s.windowIndex} of {own?.name}{sessions.several ? ` on ${sessions.on(s.host)?.label}` : ''}</p>
  {#if sessions.several}<Hop session={s} bind:asking={away} {ondone} />{/if}
  {#if !away}
  <h3>To another tmux session</h3>
  {#if !others.length}
    <p class="quiet">There is no other tmux session on this host.</p>
  {:else}
    {#if alone}<p class="quiet">It is the last window of {own?.name}, which tmux would close.</p>{/if}
    <div class="list">
      {#each others as t (t.id)}
        <button disabled={alone} onclick={() => move({ tmuxSession: t.id })}><SquareTerminal />{t.name}<small>{t.windows.length} {t.windows.length === 1 ? 'window' : 'windows'}</small></button>
      {/each}
    </div>
  {/if}
  <h3>Within {own?.name}</h3>
  <div class="places">
    {#each places as p (p.name)}
      <button disabled={p.off} onclick={() => move({ tmuxSession: own!.id, index: p.index })}><p.icon />{p.name}</button>
    {/each}
  </div>
  {/if}
</div>

<style>
  h3 { margin: 1.1rem 0 0.5rem; color: var(--quiet); font-size: 0.9rem; font-weight: 600; }
  p { margin: 0; }
  small { color: var(--quiet); font-size: 0.86rem; font-weight: 400; }
  .list { display: grid; gap: 0.4rem; max-height: 15rem; margin: -4px; overflow-y: auto; padding: 4px; }
  .list button { justify-content: space-between; min-height: 2.75rem; overflow-wrap: anywhere; text-align: left; }
  .places { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 0.4rem; }
  .places button { flex-direction: column; gap: 0.1rem; padding: 0.4rem 0.25rem; }
</style>
