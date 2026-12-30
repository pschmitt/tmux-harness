<script lang="ts">
  import { Ban, Check, ChevronDown, ChevronRight, ChevronUp, X } from '@lucide/svelte'
  import PanelIcon from './PanelIcon.svelte'
  import TaskIcon from './TaskIcon.svelte'
  import { context } from './lib/menu.svelte'
  import { panelMenu } from './lib/menus'
  import { finished as steps, status } from './lib/panels'
  import { ahead } from './lib/subagents'
  import { duration, openable, ordered, outcome } from './lib/tasks'
  import type { Panel, Task } from './lib/types'
  import { untrack } from 'svelte'

  /** The panels of the agent and what it runs in the background, as one list. */
  let { conversation, panels, tasks, finished = $bindable(false), onopen, onpanel, onact }: {
    conversation: string
    panels: Panel[]
    tasks: Task[]
    /** Those that ended are shown too; else they are folded, as in TermuxPP. */
    finished?: boolean
    onopen: (task: string) => void
    onpanel: (pane: string) => void
    onact: (pane: string, what: 'stop' | 'close') => void
  } = $props()
  /** By what they are, and in the order of `ordered` within that. */
  const sorts = { agent: 'Subagents', shell: 'Commands', monitor: 'Monitors' }
  const rank = (t: Task) => Object.keys(sorts).indexOf(t.kind)
  let list = $derived(ordered(tasks).sort((a, b) => rank(a) - rank(b)))
  let runs = $derived(list.filter((t) => t.status === 'running'))
  let over = $derived(list.filter((t) => t.status !== 'running'))
  /** What runs or has failed comes first. */
  let urgent = $derived(panels.filter((p) => ['running', 'failed'].includes(status(p))))
  let shownPanels = $derived([...urgent, ...panels.filter((p) => !urgent.includes(p))])
  let groups = $derived(Object.entries(sorts).map(([kind, name]) => ({ name, tasks: runs.filter((t) => t.kind === kind) })).filter((g) => g.tasks.length))
  /** A single group needs no name. */
  let named = $derived(groups.length + (panels.length ? 1 : 0) > 1)
  const word = { running: 'Running', done: 'Done', failed: 'Failed', none: '' }
  const kinds = { log: 'Log', progress: 'Progress', diff: 'Diff', image: 'Image', file: 'File' }
  function describe(p: Panel) {
    const { progress } = p
    const step = progress && progress.current !== null ? progress.steps[progress.current]?.label : undefined
    return [word[status(p)], p.kind === 'progress' ? '' : kinds[p.kind], progress && `${steps(progress)} of ${progress.steps.length}`, step].filter(Boolean).join(' · ')
  }
  let live = $derived(runs.length > 0)

  // One of them is likely to be opened next
  $effect(() => {
    const [of, stop] = [conversation, new AbortController()]
    void ahead(of, untrack(() => tasks), stop.signal)
    return () => stop.abort()
  })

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
      <div title="Output not available">{@render about(task)}</div>
    {/if}
  </li>
{/snippet}

<ul>
  {#if named && panels.length}<li class="sort">Panels</li>{/if}
  {#each shownPanels as panel (panel.paneId)}{@render shown(panel)}{/each}
  {#each groups as group (group.name)}
    {#if named}<li class="sort">{group.name}</li>{/if}
    {#each group.tasks as task (task.id)}{@render row(task)}{/each}
  {/each}
  {#if !runs.length && !panels.length}<li class="empty">No background tasks</li>{/if}
  {#if over.length}
    <li class="fold"><button class="plain" aria-expanded={finished} onclick={() => (finished = !finished)}>{#if finished}<ChevronUp />{:else}<ChevronDown />{/if}{finished ? 'Hide' : 'Show'} {over.length} finished</button></li>
    {#if finished}{#each over as task (task.id)}{@render row(task)}{/each}{/if}
  {/if}
</ul>

<style>
  /* The icons begin where that of the header does */
  ul { flex: 1; margin: 0; padding: 0.4rem 0.4rem 0.4rem var(--in, 0.3rem); overflow-y: auto; background: var(--solid); list-style: none; }
  li { --state: var(--quiet); }
  li.running { --state: var(--running); }
  li:is(.completed, .done) { --state: var(--done); }
  li.failed { --state: var(--failed); }
  li:not(.fold) > :is(button, div) { display: grid; grid-template-columns: auto minmax(0, 1fr) auto 1rem; align-items: center; justify-content: stretch; gap: 0 0.75rem; width: 100%; min-height: 3.5rem; padding: 0.4rem 0.6rem; border: 1px solid transparent; line-height: 1.4; align-content: center; text-align: left; }
  li :global(svg) { width: 1.15rem; height: 1.15rem; }
  li:not(.fold) > * > :global(.kind) { grid-row: span 2; }
  li:not(.fold) > * > :global(svg:last-child) { grid-area: 1 / 4 / 3; width: 1rem; color: var(--quiet); }
  .label { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 600; }
  .detail { grid-area: 2 / 2; overflow: hidden; color: var(--quiet); font-size: 0.86rem; text-overflow: ellipsis; white-space: nowrap; font-variant-numeric: tabular-nums; }
  .end { grid-area: 1 / 3 / 3; display: grid; place-items: center; width: 1.15rem; color: var(--state); }
  .dot { width: 0.6rem; height: 0.6rem; border-radius: 50%; background: var(--state); animation: pulse 1.6s ease-out infinite; }
  @keyframes pulse { from { box-shadow: 0 0 0 0 color-mix(in oklab, var(--state) 70%, transparent); } to { box-shadow: 0 0 0 0.5rem transparent; } }
  /* Below the icons, its words below theirs */
  .fold button > :global(svg:first-child) { margin-inline: 0.425rem; }
  .fold button { justify-content: flex-start; gap: 0.75rem; width: 100%; min-height: 2.75rem; padding-inline: 0.6rem; color: var(--quiet); font-size: 0.93rem; font-weight: 600; }
  .sort { padding: 0.7rem 0.6rem 0.2rem; color: var(--quiet); font-size: 0.86rem; font-weight: 650; }
  .sort:first-child { padding-top: 0.3rem; }
  .empty { padding: 1rem 0.6rem; color: var(--quiet); }
  @media (prefers-reduced-motion: reduce) { .dot { animation: none; } }
</style>
