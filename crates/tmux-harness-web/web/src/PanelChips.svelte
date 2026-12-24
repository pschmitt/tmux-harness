<script lang="ts">
  import { Check, X } from '@lucide/svelte'
  import PanelIcon from './PanelIcon.svelte'
  import { context } from './lib/menu.svelte'
  import { panelMenu } from './lib/menus'
  import { finished, status } from './lib/panels'
  import type { PanelDock } from './lib/panels.svelte'
  import type { Panel, Session } from './lib/types'

  let { dock, session }: { dock: PanelDock; session: Session } = $props()
  /** What runs or has failed comes first. */
  const urgent = (panel: Panel) => Number(['running', 'failed'].includes(status(panel)))
  let panels = $derived(dock.list(session).toSorted((a, b) => urgent(b) - urgent(a)))
  let row = $state<HTMLElement>()
  // Where the row scrolls, the open one is in view
  $effect(() => {
    if (dock.open) row?.querySelector('[aria-expanded="true"]')?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
  })
  const word = { running: 'running', done: 'done', failed: 'failed', none: '' }
</script>

{#if panels.length}
  <div class="chips" bind:this={row} role="group" aria-label="Panels of the agent">
    {#each panels as panel (panel.paneId)}
      {const state = $derived(status(panel))}
      {const progress = $derived(panel.kind === 'progress' ? panel.progress : undefined)}
      {const step = $derived(progress && progress.current !== null ? progress.steps[progress.current]?.label : undefined)}
      <button
        class={['chip', state]} data-panel={panel.paneId} data-kind={panel.kind} aria-expanded={dock.open === panel.paneId}
        title={panel.title} onclick={() => dock.toggle(panel.paneId)}
        {@attach context(() => panelMenu(panel, {
          shown: dock.open === panel.paneId, running: state === 'running',
          toggle: () => dock.toggle(panel.paneId), act: (what) => void dock.act(session.id, panel.paneId, what),
        }))}
        onkeydown={(e) => { if (e.key === 'Escape' && dock.open) dock.dismiss() }}
      >
        <PanelIcon kind={panel.kind} />
        <span class="title">{panel.title}</span>
        {#if progress}
          <b>{finished(progress)}/{progress.steps.length}</b>
          {#if step}<span class="step">{step}</span>{/if}
        {/if}
        {#if state === 'running'}<i class="dot"></i>{:else if state === 'done'}<Check />{:else if state === 'failed'}<X />{/if}
        {#if word[state]}<span class="sr">{word[state]}</span>{/if}
        {#if progress}
          <span class="bar" aria-hidden="true">
            {#each progress.steps as s, n (n)}<span class={s.endedAt != null ? 'past' : n === progress.current ? 'now' : ''}></span>{/each}
          </span>
        {/if}
      </button>
    {/each}
  </div>
{/if}

<style>
  .chips { display: flex; flex-wrap: wrap; gap: 0.35rem; min-width: 0; }
  .chip { position: relative; flex: none; max-width: min(24rem, 100%); min-height: 2rem; padding: 0.15rem 0.75rem; overflow: hidden; border-radius: 999px; background: color-mix(in oklab, var(--raised) 70%, transparent); font-size: 0.92rem; white-space: nowrap; animation: arrive 0.4s var(--spring); }
  .chip.running { --state: var(--working); }
  .chip.done { --state: var(--done); }
  .chip.failed { --state: var(--failed); }
  .chip[aria-expanded='true'] { border-color: var(--link); background: color-mix(in oklab, var(--link) 16%, var(--raised)); }
  .chip > :global(svg:first-child) { color: var(--state, var(--quiet)); }
  .chip > :global(svg:not(:first-child)) { color: var(--state); }
  .title { overflow: hidden; text-overflow: ellipsis; }
  b { color: var(--state, var(--text)); font-variant-numeric: tabular-nums; }
  .step { max-width: 10rem; overflow: hidden; color: var(--quiet); text-overflow: ellipsis; }
  .dot { flex: none; width: 0.55rem; height: 0.55rem; border-radius: 50%; background: var(--state); animation: pulse 1.6s ease-out infinite; }
  @keyframes pulse { from { box-shadow: 0 0 0 0 color-mix(in oklab, var(--state) 70%, transparent); } to { box-shadow: 0 0 0 0.5rem transparent; } }
  .bar { position: absolute; inset: auto 0.9rem 0; display: flex; gap: 2px; height: 3px; }
  .bar span { flex: 1; border-radius: 2px 2px 0 0; background: var(--edge); }
  .bar .past { background: var(--done); }
  .bar .now { background: var(--working); animation: breathe 1.4s ease-in-out infinite alternate; }
  .failed .bar .now { background: var(--failed); animation: none; }
  @keyframes breathe { to { opacity: 0.35; } }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  @media (max-width: 50rem) {
    .step { display: none; }
    /* As in TermuxPP: what it is and how it goes. The name is in the drawer */
    .title { position: absolute; width: 1px; height: 1px; clip-path: inset(50%); }
    .chips { flex-wrap: nowrap; overflow-x: auto; scrollbar-width: none; }
  }
</style>
