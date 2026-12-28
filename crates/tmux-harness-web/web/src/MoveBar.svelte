<!-- How far a conversation's move to another computer is: a line in a row, or with `full` a banner above it. -->
<script lang="ts">
  import { ArrowRightLeft, Check, MessageCircleQuestion, RotateCw, TriangleAlert, X } from '@lucide/svelte'
  import { hops, type Movable } from './lib/hop.svelte'
  import { at, hostOf } from './lib/hosts'
  import { details, percent, rule, step } from './lib/moving'
  import { sessions } from './lib/sessions.svelte'

  /** `bare`: only the line. `closed`: it has no window. */
  let { s, full = false, bare = false, closed = false }: { s: Movable; full?: boolean; bare?: boolean; closed?: boolean } = $props()

  let hop = $derived(hops.of(s))
  let lost = $derived(hops.failed(s))
  let moving = $derived(hops.moving(s))
  let done = $derived(moving && percent(moving))
  /** Where the agent over there asks. */
  let place = $derived(hop?.to ?? sessions.hosts.find((h) => h.name === moving?.to || h.label === moving?.to)?.name)
  let answer = $derived(moving?.phase === 'asking' && moving.arrived && place !== undefined ? at(place, moving.arrived) : undefined)
  let stopping = $state(false)
  let trying = $state(false)
  async function cancel() {
    stopping = true
    await hops.cancel(hop!)
    stopping = false
  }
  async function again() {
    trying = true
    await hops.again(lost!)
    trying = false
  }
</script>

{#snippet track()}
  <span class={['track', { busy: done === undefined, held: moving!.phase === 'waiting' || moving!.phase === 'asking' }]} role="progressbar" aria-label="Moving to {moving!.to}" aria-valuemin="0" aria-valuemax="100" aria-valuenow={done}><i style:width={done === undefined ? undefined : `${done}%`}></i></span>
{/snippet}

{#if moving && full}
  <section class={['banner', { asks: moving.phase === 'asking' }]} aria-label="Moving to another computer">
    {#if moving.phase === 'asking'}<MessageCircleQuestion />{:else}<ArrowRightLeft />{/if}
    <div class="what">
      <b>Moving from {sessions.on(hostOf(s.id))?.label ?? 'here'} to {moving.to}</b>
      <span>{step(moving)}{done === undefined ? '' : `, ${done}%`}</span>
    </div>
    <div class="acts">
      {#if answer}<button class="primary" onclick={() => (location.hash = `#/s/${encodeURIComponent(answer)}`)}><MessageCircleQuestion />Answer there</button>{/if}
      {#if hop && moving.phase !== 'closing'}<button class="plain" disabled={stopping} onclick={cancel}><X />Cancel</button>{/if}
    </div>
    {@render track()}
    <p>{#if moving.phase === 'asking' && hop?.message}<em>{hop.message}</em>{' '}{/if}{#if details(moving)}<span class="numbers">{details(moving)}.</span>{' '}{/if}{rule(moving, closed)}</p>
  </section>
{:else if lost && full}
  <section class="banner lost" aria-label="Not moved">
    <TriangleAlert />
    <div class="what"><b>Not moved to {sessions.on(lost.to)?.label ?? lost.to}</b><span>{lost.message}</span></div>
    <div class="acts">
      <button disabled={trying} onclick={again}><RotateCw />Try again</button>
      <button class="plain" onclick={() => hops.dismiss(lost!)}><Check />OK</button>
    </div>
    {#if lost.said?.length}<pre aria-label="The last lines of the agent there">{lost.said.join('\n')}</pre>{/if}
  </section>
{:else if moving}
  <span class={['row', { bare }]}>
    {#if !bare}<span class="line">{moving.phase === 'copying' ? `Moving to ${moving.to}` : step(moving)}{done === undefined ? '' : `, ${done}%`}</span>{/if}
    {@render track()}
  </span>
{/if}

<style>
  .banner {
    --state: var(--running);
    display: grid; grid-template-columns: auto minmax(0, 1fr) auto; align-items: center; column-gap: 0.75rem; row-gap: 0.4rem;
    padding: 0.6rem 1.1rem 0.7rem; border-bottom: 1px solid var(--edge); background: color-mix(in oklab, var(--state) 14%, var(--page));
  }
  .banner.asks { --state: var(--waiting); }
  .banner.lost { --state: var(--failed); }
  .banner > :global(svg) { color: var(--state); }
  .what { display: grid; line-height: 1.35; overflow-wrap: anywhere; }
  .what span, p { color: var(--quiet); font-size: 0.9rem; font-variant-numeric: tabular-nums; }
  .acts { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 0.4rem; }
  p, pre, .banner .track { grid-column: 1 / -1; margin: 0; }
  p .numbers, p em { color: var(--text); font-style: normal; }
  pre { max-height: 9rem; padding: 0.5rem 0.75rem; overflow: auto; border-radius: 9px; background: var(--paper); color: var(--ink); font-size: 0.82rem; white-space: pre-wrap; overflow-wrap: anywhere; }
  .track { position: relative; display: block; height: 0.45rem; overflow: hidden; border-radius: 999px; background: color-mix(in oklab, var(--state) 22%, var(--well)); }
  .track i { position: absolute; inset: 0 auto 0 0; border-radius: 999px; background: var(--state); transition: width 0.9s linear; }
  .busy i { width: 30%; animation: along 1.6s ease-in-out infinite; }
  /* Nothing goes on until somebody else is done */
  .held i { width: 100%; opacity: 0.35; animation: none; }
  @keyframes along { from { left: -30%; } to { left: 100%; } }
  .row { --state: var(--running); display: grid; gap: 0.3rem; padding: 0.1rem 0 0.25rem; }
  .row .line { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--text); font-variant-numeric: tabular-nums; }
  .row .track { height: 0.25rem; }
  .bare { width: 100%; padding: 0; }
  @media (prefers-reduced-motion: reduce) { .busy i { width: 100%; opacity: 0.5; animation: none; } }
  @media (max-width: 50rem) {
    .banner { padding-inline: 0.9rem; }
    .acts > * { flex: 1; min-height: 2.75rem; justify-content: center; }
    .acts:has(> :nth-child(2)) { grid-column: 1 / -1; }
  }
</style>
