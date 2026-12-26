<script lang="ts">
  import { Ban, Check, ChevronDown, ChevronRight, ChevronUp, X } from '@lucide/svelte'
  import PanelIcon from './PanelIcon.svelte'
  import TaskIcon from './TaskIcon.svelte'
  import { context } from './lib/menu.svelte'
  import { panelMenu } from './lib/menus'
  import { finished as steps, status } from './lib/panels'
  import { duration, openable, ordered, outcome } from './lib/tasks'
  import type { Panel, Task } from './lib/types'

  /** The panels of the agent and what it runs in the background, as one list. */
  let { panels, tasks, finished = $bindable(false), onopen, onpanel, onact }: {
    panels: Panel[]
    tasks: Task[]
    /** Those that ended are shown too; else they are folded, as in TermuxPP. */
    finished?: boolean
    onopen: (task: string) => void
    onpanel: (pane: string) => void
    onact: (pane: string, what: 'stop' | 'close') => void
  } = $props()
  let list = $derived(ordered(tasks))
  let runs = $derived(list.filter((t) => t.status === 'running'))
  let over = $derived(list.filter((t) => t.status !== 'running'))
  /** What runs or has failed comes first. */
  let urgent = $derived(panels.filter((p) => ['running', 'failed'].includes(status(p))))
  let calm = $derived(panels.filter((p) => !urgent.includes(p)))
  const word = { running: 'Running', done: 'Done', failed: 'Failed', none: '' }
  const kinds = { log: 'Log', progress: 'Progress', diff: 'Diff', image: 'Image', file: 'File' }
  function describe(p: Panel) {
    const { progress } = p
    const step = progress && progress.current !== null ? progress.steps[progress.current]?.label : undefined
    return [word[status(p)], p.kind === 'progress' ? '' : kinds[p.kind], progress && `${steps(progress)} of ${progress.steps.length}`, step].filter(Boolean).join(' · ')
  }
  let live = $derived(runs.length > 0)

  let now = $state(Date.now())
  $effect(() => {
    if (!live) return
    now = Date.now()
    const timer = setInterval(() => (now = Date.now()), 1000)
    return () => clearInterval(timer)
  })
</script>

{#snippet about(task: Task)}
  <TaskIcon kind={task.kind} />
  <span class="label">{task.label}</span>
  <span class="detail">{[outcome[task.status], duration(task, now), task.detail].filter(Boolean).join(' · ')}</span>
  <span class="end">
    {#if task.status === 'running'}<i class="dot"></i>{:else if task.status === 'completed'}<Check />{:else if task.status === 'failed'}<X />{:else}<Ban />{/if}
  </span>
{/snippet}

{#snippet shown(panel: Panel)}
  {const state = $derived(status(panel))}
  <li class={state} {@attach context(() => panelMenu(panel, { shown: false, running: state === 'running', toggle: () => onpanel(panel.paneId), act: (what) => onact(panel.paneId, what) }))}>
    <button class="plain" onclick={() => onpanel(panel.paneId)}>
      <PanelIcon kind={panel.kind} />
      <span class="label">{panel.title}</span>
      <span class="detail">{describe(panel)}</span>
      <span class="end">{#if state === 'running'}<i class="dot"></i>{:else if state === 'done'}<Check />{:else if state === 'failed'}<X />{/if}</span>
      <ChevronRight />
    </button>
  </li>
{/snippet}

{#snippet row(task: Task)}
  <li class={task.status}>
    {#if openable(task)}
      <button class="plain" onclick={() => onopen(task.id)}>{@render about(task)}<ChevronRight /></button>
    {:else}
      <div title="What it prints is not available here">{@render about(task)}</div>
    {/if}
  </li>
{/snippet}

<ul>
  {#each urgent as panel (panel.paneId)}{@render shown(panel)}{/each}
  {#each runs as task (task.id)}{@render row(task)}{/each}
  {#each calm as panel (panel.paneId)}{@render shown(panel)}{/each}
  {#if !runs.length && !panels.length}<li class="empty">Nothing runs in the background.</li>{/if}
  {#if over.length}
    <li class="fold"><button class="plain" aria-expanded={finished} onclick={() => (finished = !finished)}>{#if finished}<ChevronUp />{:else}<ChevronDown />{/if}{finished ? 'Hide' : 'Show'} {over.length} finished</button></li>
    {#if finished}{#each over as task (task.id)}{@render row(task)}{/each}{/if}
  {/if}
</ul>

<style>
  ul { flex: 1; margin: 0; padding: 0.4rem; overflow-y: auto; background: var(--solid); list-style: none; }
  li { --state: var(--quiet); }
  li.running { --state: var(--working); }
  li:is(.completed, .done) { --state: var(--done); }
  li.failed { --state: var(--failed); }
  li:not(.fold) > :is(button, div) { display: grid; grid-template-columns: auto minmax(0, 1fr) auto 1rem; align-items: center; justify-content: stretch; column-gap: 0.75rem; width: 100%; min-height: 3.25rem; padding: 0.4rem 0.6rem; text-align: left; }
  li :global(svg) { width: 1.15rem; height: 1.15rem; }
  li:not(.fold) > * > :global(svg:first-child) { grid-row: span 2; color: var(--state); }
  li:not(.fold) > * > :global(svg:last-child) { grid-area: 1 / 4 / 3; width: 1rem; color: var(--quiet); }
  .label { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 600; }
  .detail { grid-area: 2 / 2; overflow: hidden; color: var(--quiet); font-size: 0.86rem; text-overflow: ellipsis; white-space: nowrap; font-variant-numeric: tabular-nums; }
  .end { grid-area: 1 / 3 / 3; display: grid; place-items: center; width: 1.15rem; color: var(--state); }
  .dot { width: 0.6rem; height: 0.6rem; border-radius: 50%; background: var(--state); animation: pulse 1.6s ease-out infinite; }
  @keyframes pulse { from { box-shadow: 0 0 0 0 color-mix(in oklab, var(--state) 70%, transparent); } to { box-shadow: 0 0 0 0.5rem transparent; } }
  .fold button { justify-content: flex-start; gap: 0.75rem; width: 100%; min-height: 2.75rem; padding-inline: 0.6rem; color: var(--quiet); font-size: 0.93rem; font-weight: 600; }
  .empty { padding: 1rem 0.6rem; color: var(--quiet); }
  @media (prefers-reduced-motion: reduce) { .dot { animation: none; } }
</style>
