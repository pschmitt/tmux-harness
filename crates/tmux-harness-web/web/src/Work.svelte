<script lang="ts">
  import { ChevronRight } from '@lucide/svelte'
  import StepIcon from './StepIcon.svelte'
  import WorkStep from './WorkStep.svelte'
  import type { ToolItem } from './lib/types'
  import { context } from './lib/menu.svelte'
  import { imageMenu } from './lib/menus'
  import { label, pictures, sort, summary } from './lib/work'
  import { getViewer, viewing } from './ImageViewer.svelte'

  let { items, conversation, whole }: { items: ToolItem[]; conversation: string; whole?: boolean } = $props()
  const view = getViewer()
  let open = $state(false)
  let shown = $derived(pictures(items))
  /** The file is gone. */
  const missing = (event: Event) => { (event.currentTarget as HTMLElement).parentElement!.hidden = true }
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
{#if shown.length}
  <div class="pictures">
    {#each shown as { id, caption, images } (id)}
      <figure>
        {#if caption}<figcaption>{caption}</figcaption>{/if}
        {#each images as image (image.url)}
          <a href={image.url} target="_blank" rel="noopener" onclick={viewing(view, image)} {@attach context(() => imageMenu(image.url, () => view(image)))}><img src={image.url} alt={image.alt ?? (caption || 'Image of this step')} onerror={missing} /></a>
        {/each}
      </figure>
    {/each}
  </div>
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
  .pictures, figure { display: flex; flex-wrap: wrap; gap: 0.5rem; }
  .pictures { margin-top: 0.5rem; }
  figure { max-width: 100%; margin: 0; }
  figcaption { width: 100%; overflow-wrap: anywhere; }
  figure:has(figcaption) { width: 100%; }
  figure:has(figcaption):not(:first-child) { margin-top: 0.4rem; }
  img { display: block; max-width: 100%; max-height: 14rem; border: 1px solid var(--edge); border-radius: 14px; cursor: zoom-in; }
  .steps { display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.1rem; margin: 0.4rem 0 0 0.5rem; padding-left: 0.7rem; border-left: 2px solid var(--edge); }
  @media (pointer: coarse) { summary::after { content: ''; position: absolute; inset: -0.4rem 0; } }
</style>
