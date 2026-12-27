<!-- The heading of a part of the list; a press folds that part. -->
<script lang="ts">
  import { ChevronRight } from '@lucide/svelte'
  import type { Snippet } from 'svelte'

  let { open, count, onclick, children }: { open: boolean; count?: number; onclick: () => void; children: Snippet } = $props()
</script>

<h2><button class="plain" aria-expanded={open} {onclick}>{@render children()}<span>{#if count !== undefined}<small>{count}</small>{/if}<ChevronRight class="turn" /></span></button></h2>

<style>
  h2 { margin: var(--fold-gap, 0.2rem) 0 0; padding: 0; font-size: 0.88rem; line-height: 1.3; letter-spacing: 0; }
  button { width: 100%; min-height: 2rem; justify-content: flex-start; gap: 0.5rem; padding: 0.2rem var(--fold-inset, 0.6rem); border-radius: 10px; color: var(--state, var(--quiet)); font-size: inherit; font-weight: 700; }
  button :global(svg) { width: 1.1rem; height: 1.1rem; }
  span { display: flex; align-items: center; gap: 0.35rem; margin-left: auto; color: var(--quiet); }
  small { font-weight: 400; }
  span :global(.turn) { width: 0.95rem; height: 0.95rem; transition: rotate 0.2s; }
  [aria-expanded='true'] :global(.turn) { rotate: 90deg; }
  @media (pointer: coarse) { button { min-height: 2.5rem; } }
</style>
