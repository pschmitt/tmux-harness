<script lang="ts">
  import { TriangleAlert } from '@lucide/svelte'
  import type { Session } from './lib/types'
  import { resetText } from './lib/usage'

  let { session }: { session: Session } = $props()
  let limit = $derived(session.limitHit)
</script>

{#if limit}
  <span role="status" title={limit.detail}><TriangleAlert />Limit reached{limit.resetsAt ? `, resets ${resetText(new Date(limit.resetsAt * 1000).toISOString())}` : ''}</span>
{/if}

<style>
  span { display: inline-flex; align-items: center; gap: 0.35rem; min-width: 0; min-height: 1.7rem; padding: 0 0.6rem; color: var(--failed); font-size: 0.86rem; white-space: nowrap; }
  @media (max-width: 50rem) { span { min-height: 1.5rem; padding-inline: 0.4rem; } }
</style>
