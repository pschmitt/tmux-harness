<script lang="ts">
  import { ChevronRight } from '@lucide/svelte'
  import StepIcon from './StepIcon.svelte'
  import WorkStep from './WorkStep.svelte'
  import type { ToolItem } from './lib/types'
  import { label, sort, summary } from './lib/work'

  let { items, conversation, whole }: { items: ToolItem[]; conversation: string; whole?: boolean } = $props()
  let open = $state(false)
  let running = $derived(items.findLast((i) => i.kind !== 'thinking' && i.status === 'running'))
  let sum = $derived(summary(items))
</script>

{#if items.length === 1}
  <!-- A single step needs no line over it -->
  <WorkStep item={items[0]!} {conversation} {whole} alone />
{:else}
<details bind:open>
  <summary class={{ live: running }}>
    <StepIcon sort={running ? sort(running) : sum.sort} />
    <span class="line">
      <span class="text">{running ? label(running).title : sum.text}</span>
      {#if sum.failed}<span class="failed">({sum.failed} failed)</span>{/if}
      {#if sum.added}<span class="added">+{sum.added}</span>{/if}
      {#if sum.removed}<span class="removed">−{sum.removed}</span>{/if}
    </span>
    <span class="turn"><ChevronRight /></span>
  </summary>
  {#if open}
    <div class="steps">
      {#each items as item (item.id)}<WorkStep {item} {conversation} {whole} />{/each}
    </div>
  {/if}
</details>
{/if}

<style>
  details { color: var(--quiet); }
  summary { position: relative; display: inline-flex; gap: 0.5rem; max-width: 100%; padding: 0.15rem 0; border-radius: 6px; cursor: pointer; list-style: none; transition: color 0.15s; }
  summary:hover { color: var(--text); }
  /* The symbols stay beside the first line when it takes a second one */
  summary > :global(svg), .turn { flex: none; height: 1lh; }
  .turn { align-items: center; }
  .line { min-width: 0; overflow-wrap: anywhere; }
  .line > :not(.text) { margin-left: 0.3rem; white-space: nowrap; }
  /* What runs now may be a long command */
  .live .line { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .added, .removed { font-variant-numeric: tabular-nums; }
  .added { color: var(--done); }
  .removed, .failed { color: var(--failed); }
  .turn { display: flex; margin-left: -0.15rem; transition: rotate 0.35s var(--spring); }
  details[open] > summary .turn { rotate: 90deg; }
  .live .text { background: linear-gradient(90deg, var(--working) 35%, var(--text) 50%, var(--working) 65%) 0 / 300% 100%; background-clip: text; color: transparent; animation: shine 2.2s linear infinite; }
  @keyframes shine { from { background-position: 100% 0; } to { background-position: 0 0; } }
  .steps { display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.1rem; margin: 0.4rem 0 0 0.5rem; padding-left: 0.7rem; border-left: 2px solid var(--edge); }
  @media (pointer: coarse) { summary::after { content: ''; position: absolute; inset: -0.4rem 0; } }
</style>
