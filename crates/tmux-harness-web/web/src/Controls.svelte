<script lang="ts">
  import { Brain, Cpu, LoaderCircle, Shield, ShieldAlert, Gauge } from '@lucide/svelte'
  import { untrack } from 'svelte'
  import LimitHit from './LimitHit.svelte'
  import Picker from './Picker.svelte'
  import { account, choices, contextPercent, effortName, effortNow, efforts, isCurrent, modeLabel, modelName, modelNow } from './lib/controls'
  import { controls, models, type What } from './lib/controls.svelte'
  import type { Model, Session } from './lib/types'
  import { level, meters } from './lib/usage'
  import { usage } from './lib/usage.svelte'

  /** `inside`: in the prompt box, with less room; what is not usual shows below it. */
  let { session, phase, inside = false }: { session: Session; phase?: string; inside?: boolean } = $props()

  let can = $derived(choices(session.agent))
  let model = $derived(controls.get(session.id, 'model'))
  let mode = $derived(controls.get(session.id, 'mode'))
  let list = $state.raw<Model[]>([])
  // The daemon reports the new model only with the next answer
  let next = $derived(model?.state === 'requested' && session.model === model.from && !(list.length ? modelNow(list, session.model)?.id === model.target : isCurrent(session.model, model.target)) ? model.target : undefined)
  // Which efforts there are depends on the model
  let asked = $derived(`${session.host} ${session.agentId ?? session.agent} ${session.model}`)
  $effect(() => {
    void asked
    untrack(() => models(session)).then((all) => (list = all), () => (list = []))
  })
  let levels = $derived(can.effort ? efforts(list, session.model) : [])
  let effort = $derived(controls.get(session.id, 'effort'))
  let nextEffort = $derived(effort?.state === 'requested' && effortNow(session) === effort.from && effortNow(session) !== effort.target ? effort.target : undefined)
  let percent = $derived(contextPercent(session.tokens))
  let limits = $derived(usage.of(session.host, account(session)))
  let shown = $derived(limits ? meters(limits) : [])
  // A phone has room for one
  let worst = $derived(shown.slice(0, 2).sort((a, b) => b.percent - a.percent)[0])
  let numbers = $derived(!inside ? shown.slice(0, 2) : worst && level(worst.percent) !== 'done' ? [worst] : [])

  const open = (what: What | 'usage') => (controls.picking = { id: session.id, what })
  $effect(() => () => (controls.picking = undefined))
</script>

<div class={["controls", { inside }]} role="group" aria-label="Agent settings">
  {#if session.model || can.model}
    <button class="plain chip model" disabled={!can.model} title={can.model ? `Model: ${session.model ?? 'not reported'}. Switch` : `Model: ${session.model}. This agent cannot switch it from here`} onclick={() => open('model')}>
      {#if model?.state === 'sending'}<LoaderCircle class="spin" />{:else}<Cpu />{/if}
      <span>{session.model ? modelName(session.model, session.effort) : 'Model'}</span>
      {#if next}<em title="Requested; shows with the next answer">next: {modelName(next)}</em>{/if}
    </button>
  {/if}
  {#if levels.length}
    <button class="plain chip effort" title="Reasoning effort. Switch" onclick={() => open('effort')}>
      {#if effort?.state === 'sending'}<LoaderCircle class="spin" />{:else}<Brain />{/if}
      <span>{session.effort ? effortName(session.effort) : 'Effort'}</span>
      {#if nextEffort}<em title="Requested; shows when the agent reports it">next: {effortName(nextEffort)}</em>{/if}
    </button>
  {:else if session.effort}
    <span class="chip effort" title="Reasoning effort">{effortName(session.effort)}</span>
  {/if}
  {#if session.permissionMode || can.modes.length}
    <button class={["plain chip mode", session.permissionMode]} disabled={!can.modes.length} title={`Permission mode${session.permissionMode ? `: ${modeLabel(session.permissionMode)}` : ''}. ${can.modes.length ? 'Switch' : 'This agent cannot switch it from here'}`} aria-label={inside ? `Permission mode${session.permissionMode ? `: ${modeLabel(session.permissionMode)}` : ''}` : undefined} onclick={() => open('mode')}>
      {#if mode?.state === 'sending'}<LoaderCircle class="spin" />{:else if session.permissionMode === 'bypassPermissions'}<ShieldAlert />{:else}<Shield />{/if}
      <span>{session.permissionMode ? modeLabel(session.permissionMode) : 'Mode'}</span>
    </button>
  {:else if session.agentName}
    <span class="chip">{session.agentName}</span>
  {/if}
  {#if !inside}<LimitHit {session} />{/if}
  {#if percent !== undefined || shown.length || session.tokens}
    <button class="plain chip numbers" title={percent === undefined ? 'Context and usage limits' : `${percent}% of the context is in use. Context and usage limits`} aria-label="Context and usage limits" onclick={() => open('usage')}>
      {#if percent !== undefined}
        <span class={["context", level(percent)]}>
          <svg viewBox="0 0 20 20" aria-hidden="true"><circle cx="10" cy="10" r="7" /><circle class="used" cx="10" cy="10" r="7" pathLength="100" stroke-dasharray="{percent} 100" /></svg>
          <span class="percent">{percent}%</span><small>context</small>
        </span>
      {/if}
      {#each numbers as m (m.label)}
        <span class={["limit", level(m.percent), { worst: m === worst }]}><small>{m.short}</small>{m.percent}%</span>
      {/each}
      {#if percent === undefined && !numbers.length}<Gauge />{/if}
    </button>
  {/if}
</div>

{#if controls.picking?.id === session.id}
  {#key controls.picking.what}<Picker {session} {phase} what={controls.picking.what} />{/key}
{/if}

<style>
  .controls { display: flex; flex-wrap: wrap; align-items: center; gap: 0.25rem; min-width: 0; color: var(--quiet); font-size: 0.86rem; }
  .chip { display: inline-flex; align-items: center; gap: 0.35rem; min-width: 0; min-height: 1.7rem; padding: 0 0.6rem; border-radius: 999px; white-space: nowrap; }
  button.chip:disabled { opacity: 1; }
  .model span { max-width: 14rem; overflow: hidden; text-overflow: ellipsis; color: var(--text); font-weight: 600; }
  em { color: var(--link); font-style: normal; }
  .effort { border: 1px solid var(--edge); min-height: 1.4rem; }
  .mode.acceptEdits, .mode.auto { color: var(--link); }
  .mode.plan { color: var(--done); }
  .mode.bypassPermissions { color: var(--yellow); }
  .numbers { gap: 0.8rem; margin-left: auto; font-variant-numeric: tabular-nums; }
  .numbers span { display: inline-flex; align-items: center; gap: 0.3rem; color: var(--text); }
  .numbers small { color: var(--quiet); }
  .numbers .limit.waiting, .numbers .context.waiting { color: var(--yellow); }
  .numbers .limit.error, .numbers .context.error { color: var(--failed); }
  svg:not(.lucide) { width: 1.15rem; height: 1.15rem; rotate: -90deg; }
  circle { fill: none; stroke: var(--edge); stroke-width: 3.5; }
  .used { stroke: var(--state); }
  .controls :global(.spin) { animation: spin 0.9s linear infinite; }
  @keyframes spin { to { rotate: 1turn; } }
  @media (max-width: 50rem) {
    .model span { max-width: 9rem; }
    .numbers small { display: none; }
    .numbers .limit small { display: inline; }
    .numbers .limit:not(.worst) { display: none; }
    .controls { gap: 0; }
    .chip { position: relative; min-height: 1.5rem; padding-inline: 0.4rem; }
    .effort { min-height: 1.25rem; }
    /* Thin to look at, not to hit */
    button.chip::after { content: ''; position: absolute; inset: -0.35rem 0 -0.5rem; }
    .numbers { gap: 0.5rem; }
  }

  /* One line, whatever is on it: the names give way */
  .inside { flex: 1 1 0; flex-wrap: nowrap; gap: 0; container-type: inline-size; overflow: hidden; font-size: 0.93rem; }
  .inside .chip { flex: none; min-height: 2.5rem; padding-inline: 0.45rem; }
  .inside button.chip::after { content: none; }
  .inside .model { flex: 0 1 auto; min-width: 2.5rem; }
  .inside .effort { flex: 0 8 auto; min-width: 1.5rem; border: 0; padding-left: 0.1rem; }
  .inside :is(.model, .effort) > :global(svg:not(.spin)), .inside .mode span, .inside .numbers small { display: none; }
  .inside :is(.model, .effort) :is(span, em), .inside span.effort { max-width: none; overflow: hidden; text-overflow: ellipsis; }
  .inside :is(.model, .effort) span:has(+ em) { display: none; }
  .inside .effort { color: var(--quiet); }
  .inside .mode :global(svg) { width: 1.15rem; height: 1.15rem; }
  .inside .numbers { gap: 0.6rem; }
  .inside .numbers :is(.limit, .context).working { color: var(--yellow); }
  .inside .numbers .limit small { display: inline; }
  @container (max-width: 13.5rem) {
    .inside .chip { padding-inline: 0.35rem; }
    .inside .numbers :is(.limit, .percent) { display: none; }
  }
  @container (max-width: 11.5rem) { .inside .effort { display: none; } }
  @container (max-width: 9rem) { .inside :is(.numbers, .mode) { display: none; } }
</style>
