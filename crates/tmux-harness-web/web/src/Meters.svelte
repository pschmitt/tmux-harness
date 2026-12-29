<script lang="ts">
  import SavedResets from './SavedResets.svelte'
  import { level, meters, paceText } from './lib/usage'
  import type { AgentUsage } from './lib/types'

  /** `host`: where its saved resets can be used. `slim`: a line each, the rest in the tooltip. */
  let { usage, host, slim = false }: { usage: AgentUsage; host?: string; slim?: boolean } = $props()
  let pace = $derived(paceText(usage.pace))
</script>

{#each meters(usage) as m (m.label)}
  <div class={["meter", level(m.percent), { slim }]} title={[m.reset && `Resets ${m.reset}`, slim && pace].filter(Boolean).join('. ') || undefined}>
    <span>{m.label}</span>
    <b>{m.percent}%</b>
    <div class="track" role="meter" aria-label="{m.label} used" aria-valuenow={m.percent} aria-valuemin="0" aria-valuemax="100">
      <i style:width="{Math.min(100, m.percent)}%"></i>
      {#if m.expected !== undefined}<u style:left="{m.expected}%" title="An even week would be here"></u>{/if}
    </div>
    {#if m.reset && !slim}<small>Resets {m.reset}</small>{/if}
  </div>
{/each}
{#if pace && !slim}<p>{pace}</p>{/if}
{#if host !== undefined}<SavedResets {host} {usage} short={slim} />{/if}

<style>
  .meter { display: grid; grid-template-columns: 1fr auto; column-gap: 0.75rem; }
  b { font-variant-numeric: tabular-nums; }
  .slim { grid-template-columns: auto 1fr auto; align-items: center; column-gap: 0.55rem; }
  .slim > span { color: var(--quiet); }
  .slim > b { order: 1; }
  .slim > .track { grid-column: auto; }
  .track { position: relative; grid-column: 1 / -1; height: 0.45rem; margin: 0.15rem 0; border-radius: 999px; background: var(--well); }
  i { position: absolute; inset: 0 auto 0 0; min-width: 0.45rem; border-radius: 999px; background: var(--state); transition: width 0.4s var(--spring); }
  u { position: absolute; top: -0.15rem; bottom: -0.15rem; width: 2px; translate: -1px 0; border-radius: 2px; background: var(--text); opacity: 0.6; }
  small, p { grid-column: 1 / -1; color: var(--quiet); font-size: 0.82rem; }
</style>
