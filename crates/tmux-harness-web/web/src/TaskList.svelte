<script lang="ts">
  import { Ban, Check, ChevronRight, X } from '@lucide/svelte'
  import TaskIcon from './TaskIcon.svelte'
  import { duration, openable, ordered, outcome } from './lib/tasks'
  import type { Task } from './lib/types'

  let { tasks, onopen }: { tasks: Task[]; onopen: (task: string) => void } = $props()
  let list = $derived(ordered(tasks))
  let live = $derived(list.some((t) => t.status === 'running'))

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

<ul>
  {#each list as task (task.id)}
    <li class={task.status}>
      {#if openable(task)}
        <button class="plain" onclick={() => onopen(task.id)}>{@render about(task)}<ChevronRight /></button>
      {:else}
        <div title="What it prints is not available here">{@render about(task)}</div>
      {/if}
    </li>
  {:else}
    <li class="none">Nothing runs in the background.</li>
  {/each}
</ul>

<style>
  ul { flex: 1; margin: 0; padding: 0.4rem; overflow-y: auto; background: var(--solid); list-style: none; }
  li { --state: var(--quiet); }
  li.running { --state: var(--working); }
  li.completed { --state: var(--done); }
  li.failed { --state: var(--failed); }
  li > :is(button, div) { display: grid; grid-template-columns: auto minmax(0, 1fr) auto 1rem; align-items: center; justify-content: stretch; column-gap: 0.75rem; width: 100%; min-height: 3.25rem; padding: 0.4rem 0.6rem; text-align: left; }
  li :global(svg) { width: 1.15rem; height: 1.15rem; }
  li > * > :global(svg:first-child) { grid-row: span 2; color: var(--state); }
  li > * > :global(svg:last-child) { grid-area: 1 / 4 / 3; width: 1rem; color: var(--quiet); }
  .label { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 600; }
  .detail { grid-area: 2 / 2; overflow: hidden; color: var(--quiet); font-size: 0.86rem; text-overflow: ellipsis; white-space: nowrap; font-variant-numeric: tabular-nums; }
  .end { grid-area: 1 / 3 / 3; display: grid; place-items: center; width: 1.15rem; color: var(--state); }
  .dot { width: 0.6rem; height: 0.6rem; border-radius: 50%; background: var(--state); animation: pulse 1.6s ease-out infinite; }
  @keyframes pulse { from { box-shadow: 0 0 0 0 color-mix(in oklab, var(--state) 70%, transparent); } to { box-shadow: 0 0 0 0.5rem transparent; } }
  .none { padding: 1rem; color: var(--quiet); }
  @media (prefers-reduced-motion: reduce) { .dot { animation: none; } }
</style>
