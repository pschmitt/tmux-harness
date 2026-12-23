<script lang="ts">
  import { Layers } from '@lucide/svelte'
  import { running } from './lib/tasks'
  import type { Session } from './lib/types'

  /** How much runs beside the agent, for the list and the cards. */
  let { session }: { session: Session } = $props()
  let n = $derived(running(session))
</script>

{#if n}<span class="count" title="{n} running in the background"><Layers />{n}<span class="sr"> running in the background</span></span>{/if}

<style>
  .count { display: inline-flex; align-items: center; gap: 0.2rem; color: var(--working); font-weight: 650; font-variant-numeric: tabular-nums; vertical-align: bottom; }
  span.count > :global(svg) { width: 0.95em; height: 0.95em; }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
</style>
