<script lang="ts">
  import { bars, type UsageStyle } from './lib/usage'
  import type { AgentUsage } from './lib/types'

  let { usage, style, numbers }: { usage: AgentUsage; style: UsageStyle; numbers: boolean } = $props()
</script>

<span class="bars">
  {#each bars(usage, style) as b (b.label)}
    <span class={['bar', b.state]}>
      <span class="track" role="meter" aria-label={b.label} aria-valuenow={b.percent} aria-valuemin="0" aria-valuemax="100" aria-valuetext={b.says}>
        <i style:width="{Math.min(100, b.percent)}%"></i>
        {#if b.expected !== undefined}<u style:left="{b.expected}%"></u>{/if}
      </span>
      {#if numbers}<b aria-hidden="true">{b.text}</b>{/if}
    </span>
  {/each}
</span>

<style>
  .bars { display: grid; grid-template-columns: minmax(0, 1fr); min-width: 0; gap: 0.2rem; }
  .bar { display: flex; min-width: 0; align-items: center; gap: 0.5rem; }
  .track { position: relative; flex: 0 1 6.5rem; width: 6.5rem; min-width: 2rem; height: 0.45rem; border-radius: 999px; background: color-mix(in oklab, var(--quiet) 25%, transparent); }
  i { position: absolute; inset: 0 auto 0 0; min-width: 0.45rem; border-radius: 999px; background: var(--state); transition: width 0.4s var(--spring); }
  u { position: absolute; top: -0.2rem; bottom: -0.2rem; width: 2px; translate: -1px 0; border-radius: 2px; background: var(--text); }
  b { min-width: 2.6rem; color: var(--quiet); font-weight: 400; font-variant-numeric: tabular-nums; text-align: right; }
  /* Two in the height of one */
  .bar:not(:only-child) .track { height: 0.35rem; }
  .bar:not(:only-child) b { font-size: 0.75rem; line-height: 1; }
</style>
