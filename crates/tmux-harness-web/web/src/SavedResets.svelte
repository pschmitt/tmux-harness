<script lang="ts">
  import { TimerReset } from '@lucide/svelte'
  import { savedText } from './lib/resets'
  import { resetting } from './lib/resets.svelte'
  import type { AgentUsage } from './lib/types'

  /** `short`: only the way to use one, beside a limit that is reached. */
  let { host, usage, short = false }: { host: string; usage: AgentUsage; short?: boolean } = $props()
  let saved = $derived(usage.resets)

  function ask(event: MouseEvent) {
    event.stopPropagation()
    resetting.asked = { host, agentId: usage.agentId }
  }
</script>

{#if saved?.available}
  <div class={['saved', { short }]}>
    {#if !short}<span>{savedText(saved)}</span>{/if}
    <button type="button" aria-label={short ? 'Use a saved reset' : undefined} title={savedText(saved)} onclick={ask}><TimerReset />{short ? 'Use reset' : 'Use one'}</button>
  </div>
{/if}

<style>
  .saved { display: flex; grid-column: 1 / -1; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 0.2rem 0.75rem; min-width: 0; font-size: 0.875rem; }
  .short { display: inline-flex; }
  span { color: var(--quiet); }
  button { min-height: 2rem; padding: 0 0.7rem; font-size: 0.875rem; white-space: nowrap; }
  :global(:root[data-phone]) .saved:not(.short) button { min-height: 2.5rem; }
</style>
