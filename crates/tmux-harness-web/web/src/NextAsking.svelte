<script lang="ts">
  import { Bell, ChevronRight } from '@lucide/svelte'
  import { nextAsking, othersAsking } from './lib/next'
  import { sessions } from './lib/sessions.svelte'

  /** Below the prompt, where nothing is covered and the eyes are after an answer. */
  let { current }: { current: string } = $props()
  let count = $derived(othersAsking(sessions.all, current).length)
  let next = $derived(nextAsking(sessions.all, current))
</script>

{#if next}
  <a href="#/s/{encodeURIComponent(next.id)}" title="Go to “{next.title || next.windowName}” (Alt J)" aria-label="{count} {count === 1 ? 'other needs' : 'others need'} input. Next: {next.title || next.windowName}">
    <Bell /><b>{count}</b><span>{count === 1 ? 'needs' : 'need'} input</span><ChevronRight />
  </a>
{/if}

<style>
  a { position: relative; display: inline-flex; flex: none; align-items: center; gap: 0.3rem; min-height: 1.7rem; margin-left: auto; padding: 0 0.45rem 0 0.6rem; border-radius: 999px; background: color-mix(in oklab, var(--waiting) 16%, transparent); color: var(--waiting); font-size: 0.86rem; font-variant-numeric: tabular-nums; text-decoration: none; white-space: nowrap; }
  a:hover { background: color-mix(in oklab, var(--waiting) 28%, transparent); }
  a :global(svg) { width: 1rem; height: 1rem; }
  /* Thin to look at, not to hit */
  a::after { content: ''; position: absolute; inset: -0.35rem 0 -0.5rem; }
  @media (max-width: 50rem) { span { display: none; } }
</style>
