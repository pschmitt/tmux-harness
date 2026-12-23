<script lang="ts">
  import { Check, X } from '@lucide/svelte'
  import { eta, finished, status } from './lib/panels'
  import { lasting } from './lib/timeline'
  import type { Panel } from './lib/types'

  let { panel }: { panel: Panel } = $props()
  let progress = $derived(panel.progress ?? { steps: [], current: null })
  let phase = $derived(status(panel))

  let now = $state(Math.floor(Date.now() / 1000))
  $effect(() => {
    if (phase !== 'running') return
    now = Math.floor(Date.now() / 1000)
    const timer = setInterval(() => (now = Math.floor(Date.now() / 1000)), 1000)
    return () => clearInterval(timer)
  })
  let list: HTMLElement
  // A small drawer scrolls; the running step stays in view
  let current = $derived(progress.current)
  $effect(() => { if (current !== null) list.children[current]?.scrollIntoView({ block: 'nearest' }) })
  let left = $derived(phase === 'running' ? eta(progress, now) : undefined)
  let started = $derived(progress.steps.find((s) => s.startedAt != null)?.startedAt)
  let ended = $derived(phase === 'done' ? Math.max(0, ...progress.steps.map((s) => s.endedAt ?? 0)) : undefined)
  const clock = (seconds: number) => new Date(seconds * 1000).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
  const percent = $derived(progress.steps.length ? Math.round((finished(progress) / progress.steps.length) * 100) : 0)
</script>

<div class={['progress', phase]}>
  <div class="summary">
    <b>
      {#if phase === 'done'}All {progress.steps.length} steps done
      {:else if progress.current !== null}Step {progress.current + 1} of {progress.steps.length}{/if}
    </b>
    <span>
      {#if started != null}{lasting((ended || now) - started)}{ended ? ' in all' : ' so far'}{/if}
      {#if left !== undefined}<em>about {lasting(left)} left</em>{/if}
      {#if phase === 'failed'}<em>the panel stopped</em>{/if}
    </span>
  </div>
  <div class="bar" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow={percent} aria-label="Finished steps">
    <span style:width="{percent}%"></span>
  </div>
  <ol bind:this={list}>
    {#each progress.steps as step, n (n)}
      {const current = $derived(n === progress.current)}
      {const is = $derived(step.endedAt != null ? 'past' : current ? 'now' : 'next')}
      <li class={is} aria-current={current ? 'step' : undefined}>
        <i aria-hidden="true">
          {#if is === 'past'}<Check />{:else if is === 'now' && phase === 'failed'}<X />{:else if is === 'next'}{n + 1}{/if}
        </i>
        <div>
          <span class="label">{step.label}</span>
          <small>
            {#if is === 'past' && step.endedAt != null}finished {clock(step.endedAt)}
            {:else if is === 'now' && step.startedAt != null}{phase === 'failed' ? 'stopped, started' : 'running since'} {clock(step.startedAt)}
            {:else}waiting{/if}
          </small>
        </div>
        {#if step.startedAt != null && (step.endedAt != null || (current && phase === 'running'))}
          <time>{lasting((step.endedAt ?? now) - step.startedAt)}</time>
        {/if}
      </li>
    {/each}
  </ol>
</div>

<style>
  .progress { --state: var(--working); flex: 1; min-height: 0; overflow-y: auto; padding: 0.9rem 1.1rem; }
  .progress.done { --state: var(--done); }
  .progress.failed { --state: var(--failed); }
  .summary { display: flex; flex-wrap: wrap; align-items: baseline; justify-content: space-between; gap: 0.25rem 1rem; }
  .summary b { font-size: 1.05rem; }
  .summary span { color: var(--quiet); font-size: 0.9rem; font-variant-numeric: tabular-nums; }
  em { margin-left: 0.6rem; color: var(--state); font-style: normal; font-weight: 650; }
  .bar { height: 6px; margin: 0.6rem 0 1rem; overflow: hidden; border-radius: 3px; background: color-mix(in oklab, var(--quiet) 20%, transparent); }
  .bar span { display: block; height: 100%; border-radius: 3px; background: linear-gradient(90deg, color-mix(in oklab, var(--state), var(--link) 45%), var(--state)); transition: width 0.6s var(--spring); }
  ol { margin: 0; padding: 0; list-style: none; }
  li { position: relative; display: flex; gap: 0.8rem; padding-bottom: 0.85rem; }
  li:last-child { padding-bottom: 0; }
  /* The wire from one step to the next */
  li:not(:last-child)::before { content: ''; position: absolute; top: 1.75rem; bottom: 0.15rem; left: calc(0.8rem - 1px); width: 2px; border-radius: 1px; background: var(--edge); }
  li.past:not(:last-child)::before { background: color-mix(in oklab, var(--done) 65%, transparent); }
  i { position: relative; display: grid; flex: none; place-items: center; width: 1.6rem; height: 1.6rem; border: 2px solid var(--edge); border-radius: 50%; color: var(--quiet); font-size: 0.75rem; font-style: normal; }
  .past i { border-color: transparent; background: color-mix(in oklab, var(--done) 22%, transparent); color: var(--done); font-size: 0.9rem; }
  .now i { border-color: color-mix(in oklab, var(--state) 25%, transparent); color: var(--state); }
  .running .now i::after { content: ''; position: absolute; inset: -2px; border: 2px solid transparent; border-top-color: var(--state); border-radius: 50%; animation: spin 0.9s linear infinite; }
  .running .now i::before { content: ''; width: 0.5rem; height: 0.5rem; border-radius: 50%; background: var(--state); }
  @keyframes spin { to { rotate: 1turn; } }
  li div { display: grid; flex: 1; min-width: 0; line-height: 1.35; }
  .label { overflow-wrap: anywhere; }
  .now .label { font-weight: 700; }
  .next .label { color: var(--quiet); }
  small { color: var(--quiet); font-size: 0.8rem; }
  time { color: var(--quiet); font-size: 0.86rem; font-variant-numeric: tabular-nums; white-space: nowrap; }
  .now time { color: var(--state); font-weight: 650; }
</style>
