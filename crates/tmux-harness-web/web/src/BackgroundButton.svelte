<script lang="ts">
  import { Layers } from '@lucide/svelte'
  import { finished, status } from './lib/panels'
  import type { PanelDock } from './lib/panels.svelte'
  import { recent, running } from './lib/tasks'
  import type { Session } from './lib/types'

  /** All that is beside the agent, its panels and what runs in the background, behind one button of the header. */
  let { dock, session }: { dock: PanelDock; session: Session } = $props()
  let panels = $derived(dock.list(session))
  let tasks = $derived(session.tasks ?? [])
  let runs = $derived(running(session) + panels.filter((p) => status(p) === 'running').length)
  let failed = $derived(panels.some((p) => status(p) === 'failed'))
  let progress = $derived(panels.find((p) => p.kind === 'progress' && status(p) === 'running')?.progress)
  let says = $derived([
    runs ? `${runs} running` : '',
    progress ? `step ${Math.min(finished(progress) + 1, progress.steps.length)} of ${progress.steps.length}` : '',
    failed ? 'a panel has failed' : '',
  ].filter(Boolean).join(', '))
</script>

{#if panels.length || tasks.length}
  <button
    class={['plain', 'background', { live: runs, old: !runs && !panels.length && !recent(tasks, Date.now()) }]} data-background aria-expanded={!!dock.open}
    aria-label="Panels and background tasks{says ? `: ${says}` : ''}" title="Panels and background tasks{says ? `: ${says}` : ''}"
    onclick={() => dock.toggle(session)}
  >
    <Layers />{#if runs}<b>{runs}</b>{/if}
    {#if failed}<span class="failed"></span>{/if}
    {#if progress}
      <span class="bar" aria-hidden="true">{#each progress.steps as s, n (n)}<i class={s.endedAt != null ? 'past' : n === progress.current ? 'now' : ''}></i>{/each}</span>
    {/if}
  </button>
{/if}

<style>
  button.background { position: relative; flex: none; gap: 0.3rem; min-width: 2.25rem; min-height: 2.25rem; padding: 0 0.5rem; overflow: hidden; color: var(--quiet); font-variant-numeric: tabular-nums; }
  button.live { color: var(--running); }
  .failed { position: absolute; top: 0.3rem; left: 1.35rem; width: 0.55rem; height: 0.55rem; border-radius: 50%; background: var(--failed); }
  button[aria-expanded='true'] { background: color-mix(in oklab, var(--link) 16%, transparent); }
  .bar { position: absolute; inset: auto 0.4rem 1px; display: flex; gap: 1px; height: 3px; }
  .bar i { flex: 1; border-radius: 2px; background: var(--edge); }
  .bar .past { background: var(--done); }
  .bar .now { background: var(--running); }
  @media (max-width: 50rem) {
    button.background { min-width: 2.5rem; min-height: 2.5rem; padding: 0 0.3rem; }
    .failed { left: 1.2rem; }
    .old { display: none; }
  }
</style>
