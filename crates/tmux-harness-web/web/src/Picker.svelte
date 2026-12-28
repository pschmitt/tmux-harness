<script lang="ts">
  import { Check, LoaderCircle, X } from '@lucide/svelte'
  import { onMount } from 'svelte'
  import Meters from './Meters.svelte'
  import { reason } from './lib/api'
  import { busy, choices, contextPercent, effortName, effortNow, efforts, isCurrent, modelOption, tokenLines } from './lib/controls'
  import { controls, models, type What } from './lib/controls.svelte'
  import type { Model, Session } from './lib/types'
  import { usage } from './lib/usage.svelte'

  let { session, phase, what }: { session: Session; phase?: string; what: What | 'usage' } = $props()

  let box: HTMLDialogElement
  let list = $state.raw<Model[]>()
  let problem = $state('')
  let other = $state('')
  onMount(() => {
    box.showModal()
    // Not on the close button, which would be ringed
    box.focus()
    if (what === 'model' || what === 'effort') models(session).then((all) => (list = all), (error) => ((list = []), (problem = reason(error))))
  })

  let change = $derived(what === 'usage' ? undefined : controls.get(session.id, what))
  let can = $derived(choices(session.agent))
  let held = $derived(busy(session.agent, phase))
  let limits = $derived(usage.of(session.host, session.agentId ?? session.agent))
  let percent = $derived(contextPercent(session.tokens))
  let rows = $derived(
    what === 'mode'
      ? can.modes.map((m) => ({ ...m, current: session.permissionMode === m.id, risky: 'risky' in m }))
      : what === 'effort'
      ? efforts(list ?? [], session.model).map((id) => ({ id, label: effortName(id), hint: id === 'default' ? 'As the model decides' : '', current: effortNow(session) === id, risky: false }))
      : (list ?? []).map((m) => ({ id: m.id, label: modelOption(m), hint: m.label.toLowerCase() === m.id.toLowerCase() ? '' : m.id, current: isCurrent(session.model, m.id), risky: false })),
  )

  // The levels have an order, so they are a slider
  let slid = $state<number>()
  let at = $derived(Math.min(slid ?? Math.max(0, rows.findIndex((r) => r.current)), rows.length - 1))
  let level = $derived(what === 'effort' ? rows[at] : undefined)

  /** Up and down go through the choices. */
  function keys(event: KeyboardEvent) {
    const by = { ArrowDown: 1, ArrowUp: -1 }[event.key]
    const all = [...box.querySelectorAll<HTMLButtonElement>('.rows button:not(:disabled)')]
    if (!by || !all.length) return
    event.preventDefault()
    const at = all.indexOf(document.activeElement as HTMLButtonElement)
    const next = at >= 0 ? (at + by + all.length) % all.length : Math.max(0, all.findIndex((b) => b.classList.contains('current')))
    all[next]!.focus()
  }

  async function pick(target: string, current = false) {
    if (what === 'usage') return
    if (current) return box.close()
    await controls.to(session, what, target)
    // A failure stays on the sheet
    if (controls.get(session.id, what)?.state !== 'failed') box.close()
  }
  function closed() {
    if (what !== 'usage' && change?.state === 'failed') controls.set(session.id, what, undefined)
    controls.picking = undefined
  }
  const title = { model: 'Model', mode: 'Permission mode', effort: 'Reasoning effort', usage: 'Context and limits' }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<dialog bind:this={box} onclose={closed} onkeydown={keys} aria-label={title[what]}>
  <div class="sheet">
    <header>
      <h2>{title[what]}</h2>
      <button class="plain icon" aria-label="Done" onclick={() => box.close()}><X /></button>
    </header>
    {#if what === 'usage'}
      {#if percent !== undefined}
        <p><b>{percent}%</b> of the context window is in use.</p>
      {/if}
      <dl>{#each tokenLines(session.tokens) as [name, value] (name)}<dt>{name}</dt><dd>{value}</dd>{/each}</dl>
      {#if limits}<div class="limits"><Meters usage={limits} host={session.host} /></div>{/if}
    {:else}
      {#if held}<p class="quiet">{held}</p>{/if}
      {#if change?.state === 'failed'}<p class="problem" role="alert">{change.problem}</p>{:else if problem}<p class="problem" role="alert">{problem}</p>{/if}
      {#if level}
        <form class="levels" onsubmit={(e) => { e.preventDefault(); if (!held && !level.current) void pick(level.id) }}>
          <p aria-hidden="true"><b>{level.label}</b>{#if level.current}<small>now</small>{:else if level.hint}<small>{level.hint}</small>{/if}</p>
          <div class="slider" style:--at={rows.length > 1 ? at / (rows.length - 1) : 0}>
            <span class="stops" aria-hidden="true">{#each rows as row, n (row.id)}<i class={{ past: n <= at }}></i>{/each}</span>
            <input type="range" min="0" max={rows.length - 1} step="1" value={at} aria-label={title[what]} aria-valuetext={level.label} disabled={rows.length < 2 || change?.state === 'sending'} oninput={(e) => (slid = e.currentTarget.valueAsNumber)} />
          </div>
          <p class="ends" aria-hidden="true"><span>{rows[0]!.label}</span><span>{rows.at(-1)!.label}</span></p>
          <button class="primary" disabled={level.current || !!held || change?.state === 'sending'}>{#if change?.state === 'sending'}<LoaderCircle class="spin" />{:else}<Check />{/if}Switch to {level.label.toLowerCase()}</button>
        </form>
      {:else}
      <div class="rows">
        {#each rows as row (row.id)}
          <button class={["plain", { current: row.current, risky: row.risky }]} aria-pressed={row.current} disabled={!!held || change?.state === 'sending'} onclick={() => pick(row.id, row.current)}>
            <span>{row.label}{#if row.hint}<small>{row.hint}</small>{/if}</span>
            {#if change?.state === 'sending' && change.target === row.id}<LoaderCircle class="spin" />{:else if row.current}<Check />{/if}
          </button>
        {:else}
          <p class="quiet">{!list ? 'Loading the models.' : what === 'effort' ? 'This model has no effort levels to choose.' : 'The host lists no models for this agent.'}</p>
        {/each}
      </div>
      {/if}
      {#if what === 'model'}
        <form onsubmit={(e) => { e.preventDefault(); if (other.trim() && !held) void pick(other.trim()) }}>
          <input bind:value={other} aria-label="Other model" placeholder={session.agent === 'opencode' ? 'provider/model#variant' : 'Another model by name'} autocapitalize="off" autocomplete="off" spellcheck="false" />
          <button class="primary" disabled={!other.trim() || !!held || change?.state === 'sending'}><Check />Switch</button>
        </form>
        <p class="quiet note">The new name shows with the agent's next answer.</p>
      {:else if what === 'effort' && session.agent === 'claude'}
        <p class="quiet note">Claude also saves it as the default for new sessions.</p>
      {:else if what === 'effort' && session.agent === 'agy'}
        <p class="quiet note">The new effort shows with the agent's next answer.</p>
      {/if}
    {/if}
  </div>
</dialog>

<style>
  dialog { width: min(28rem, calc(100vw - 2rem)); padding: 0; outline: none; }
  .sheet { display: grid; gap: 0.75rem; padding: 1rem 1.25rem 1.25rem; }
  header { display: flex; align-items: center; justify-content: space-between; }
  header h2 { margin: 0; font-size: 1.25rem; }
  .rows { display: grid; gap: 0.25rem; max-height: min(22rem, 45dvh); overflow-y: auto; }
  .rows button { justify-content: space-between; gap: 0.75rem; min-height: 3rem; padding: 0.35rem 0.8rem; text-align: left; }
  .rows button.current { background: color-mix(in oklab, var(--link) 18%, transparent); }
  .rows button.risky span { color: color-mix(in oklab, var(--yellow) 80%, var(--text)); }
  .rows span { min-width: 0; font-weight: 600; overflow-wrap: anywhere; }
  small { display: block; color: var(--quiet); font-size: 0.83rem; font-weight: 400; }
  form { display: flex; gap: 0.4rem; }
  .levels { display: grid; gap: 0.35rem; }
  .levels p { margin: 0; }
  .levels b { font-size: 1.35rem; }
  .levels small { display: inline; margin-left: 0.6rem; }
  .levels .primary { margin-top: 0.75rem; }
  .slider { --thumb: 1.6rem; position: relative; height: 2.75rem; }
  .slider::before, .slider::after { content: ''; position: absolute; top: calc(50% - 0.25rem); left: 0; height: 0.5rem; border-radius: 1rem; }
  .slider::before { width: 100%; background: var(--well); }
  .slider::after { width: calc(var(--thumb) / 2 + (100% - var(--thumb)) * var(--at)); background: var(--link); }
  .stops { position: absolute; z-index: 1; inset: 0 calc(var(--thumb) / 2 - 0.1rem); display: flex; align-items: center; justify-content: space-between; }
  .stops i { width: 0.2rem; height: 0.2rem; border-radius: 50%; background: var(--quiet); }
  .stops i.past { background: var(--pane); }
  .slider input { position: relative; z-index: 2; width: 100%; height: 100%; min-height: 0; margin: 0; padding: 0; border: 0; background: none; appearance: none; cursor: grab; outline: none; touch-action: pan-y; }
  .slider input:active { cursor: grabbing; }
  .slider input::-webkit-slider-runnable-track { background: none; }
  .slider input::-moz-range-track { background: none; }
  .slider input::-webkit-slider-thumb { appearance: none; width: var(--thumb); height: var(--thumb); border: 3px solid var(--link); border-radius: 50%; background: var(--text); }
  .slider input::-moz-range-thumb { box-sizing: border-box; width: var(--thumb); height: var(--thumb); border: 3px solid var(--link); border-radius: 50%; background: var(--text); }
  .slider input:focus-visible::-webkit-slider-thumb { outline: 2px solid var(--text); outline-offset: 2px; }
  .slider input:focus-visible::-moz-range-thumb { outline: 2px solid var(--text); outline-offset: 2px; }
  .ends { display: flex; justify-content: space-between; color: var(--quiet); font-size: 0.83rem; }
  .note { font-size: 0.83rem; }
  dl { display: grid; grid-template-columns: 1fr auto; gap: 0.15rem 1rem; margin: 0; }
  dt { color: var(--quiet); }
  dd { margin: 0; text-align: right; font-variant-numeric: tabular-nums; }
  .limits { display: grid; gap: 0.6rem; }
  .sheet :global(.spin) { animation: spin 0.9s linear infinite; }
  @keyframes spin { to { rotate: 1turn; } }
  @media (max-width: 50rem) {
    dialog { width: 100%; max-width: 100%; max-height: 85dvh; margin: auto 0 0; border-width: 1px 0 0; border-radius: 22px 22px 0 0; }
    .sheet { padding-bottom: max(1.25rem, env(safe-area-inset-bottom)); }
  }
</style>
