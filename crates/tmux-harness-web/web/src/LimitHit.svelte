<script lang="ts">
  import { SquareTerminal, TriangleAlert } from '@lucide/svelte'
  import SavedResets from './SavedResets.svelte'
  import { account } from './lib/controls'
  import { windowKey } from './lib/hosts'
  import type { Session } from './lib/types'
  import { resetText } from './lib/usage'
  import { usage } from './lib/usage.svelte'

  let { session }: { session: Session } = $props()
  let limit = $derived(session.limitHit)
  let limits = $derived(usage.of(session.host, account(session)))
</script>

{#if limit}
  <span role="status" title={limit.detail}><TriangleAlert />Limit reached{limit.resetsAt ? `, resets ${resetText(new Date(limit.resetsAt * 1000).toISOString())}` : ''}</span>
  {#if limits?.resets?.available}<SavedResets host={session.host} usage={limits} short />
  {:else if session.agent === 'claude' && session.windowId}<a href="#/t/{windowKey(session.windowId)}" title="Claude tells only there whether the account has a saved reset: type /limit-reset"><SquareTerminal />/limit-reset</a>{/if}
{/if}

<style>
  span { display: inline-flex; align-items: center; gap: 0.35rem; min-width: 0; min-height: 1.7rem; padding: 0 0.6rem; color: var(--failed); font-size: 0.86rem; white-space: nowrap; }
  a { display: inline-flex; align-items: center; gap: 0.35rem; min-height: 1.7rem; padding: 0 0.5rem; color: var(--link); font-size: 0.86rem; text-decoration: none; white-space: nowrap; }
  a :global(svg) { width: 1rem; height: 1rem; }
  @media (max-width: 50rem) { span { min-height: 1.5rem; padding-inline: 0.4rem; } }
</style>
