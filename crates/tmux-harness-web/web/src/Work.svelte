<script lang="ts">
  import { ChevronRight } from '@lucide/svelte'
  import WorkStep from './WorkStep.svelte'
  import { brief, workSummary } from './lib/timeline'
  import type { ToolItem } from './lib/types'

  let { items, conversation, whole }: { items: ToolItem[]; conversation: string; whole?: boolean } = $props()
  let open = $state(false)
  let running = $derived(items.findLast((i) => i.kind !== 'thinking' && i.status === 'running'))
  const name = (i: ToolItem) => (i.kind === 'tool_call' ? brief(i.name, i.summary) || i.name : i.kind === 'diff' ? i.path : i.kind === 'shell' ? i.command : 'Thinking')
</script>

<details bind:open>
  <summary class={{ live: running }}>
    <ChevronRight /><span>{workSummary(items)}</span>
    {#if running}<span class="now">{name(running)}</span>{/if}
  </summary>
  {#if open}
    <div class="steps">
      {#each items as item (item.id)}<WorkStep {item} {conversation} {whole} />{/each}
    </div>
  {/if}
</details>

<style>
  details { color: var(--quiet); font-size: 0.94rem; }
  summary { position: relative; display: inline-flex; align-items: center; gap: 0.5rem; max-width: 100%; padding: 0.15rem 0.8rem 0.15rem 0.5rem; border: 1px solid var(--edge); border-radius: 999px; background: color-mix(in oklab, var(--raised) 45%, transparent); cursor: pointer; white-space: nowrap; list-style: none; transition: color 0.15s, border-color 0.15s; }
  summary:hover { border-color: color-mix(in oklab, var(--link) 60%, transparent); color: var(--text); }
  summary :global(svg) { transition: rotate 0.35s var(--spring); }
  details[open] > summary :global(svg) { rotate: 90deg; }
  .now { overflow: hidden; text-overflow: ellipsis; font-family: var(--mono); font-size: 0.875rem; }
  .live .now { background: linear-gradient(90deg, var(--working) 35%, var(--text) 50%, var(--working) 65%) 0 / 300% 100%; background-clip: text; color: transparent; animation: shine 2.2s linear infinite; }
  @keyframes shine { from { background-position: 100% 0; } to { background-position: 0 0; } }
  .steps { display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.1rem; margin: 0.6rem 0 0 1rem; padding-left: 1rem; border-left: 2px solid var(--edge); }
  @media (pointer: coarse) { summary::after { content: ''; position: absolute; inset: -0.35rem 0; } }
  @media (max-width: 50rem) { .steps { margin: 0.5rem 0 0 0.25rem; padding-left: 0.5rem; } }
</style>
