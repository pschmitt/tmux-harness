<!-- There is no connection. The first sentence says what is wrong, the others what that means. -->
<script lang="ts">
  import { CloudOff } from '@lucide/svelte'

  /** `card`: among other things. Else a banner from edge to edge. */
  let { text, card = false }: { text: string; card?: boolean } = $props()

  let end = $derived(text.search(/\.\s/))
  let what = $derived((end < 0 ? text : text.slice(0, end)).replace(/\.$/, ''))
  let rest = $derived(end < 0 ? '' : text.slice(end + 2))
</script>

<!-- The space is read out, and copied -->
<p class={['away-banner', { card }]} role="alert"><CloudOff /><span><b>{what}.</b>{' '}{#if rest}<small>{rest}</small>{/if}</span></p>

<style>
  p {
    display: flex; align-items: center; gap: 0.75rem; margin: 0; padding: 0.65rem 1.1rem;
    border-bottom: 1px solid color-mix(in oklab, var(--failed) 70%, transparent);
    background: color-mix(in oklab, var(--failed) 26%, var(--page)); color: var(--text);
    animation: come 0.25s ease-out;
  }
  .card { padding: 0.6rem 0.8rem; border: 1px solid color-mix(in oklab, var(--failed) 55%, transparent); border-radius: 12px; }
  p > :global(svg) { width: 1.4rem; height: 1.4rem; color: var(--failed); }
  span { min-width: 0; line-height: 1.35; overflow-wrap: anywhere; }
  b, small { display: block; }
  small { font-size: 0.9rem; }
  @keyframes come { from { opacity: 0; translate: 0 -0.4rem; } }
  @media (prefers-reduced-motion: reduce) { p { animation: none; } }
  @media (max-width: 50rem) { p:not(.card) { padding-inline: 0.9rem; } }
</style>
