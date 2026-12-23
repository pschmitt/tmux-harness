<script lang="ts">
  import { copyButton } from './lib/copy'
  import { render } from './lib/markdown'
  import type { Item, ToolItem } from './lib/types'

  let { item }: { item: Exclude<Item, ToolItem> } = $props()
  let html = $derived(item.kind === 'assistant' ? render(item.markdown) : '')
  let failed = $derived(item.kind === 'system' && ['error', 'failed', 'retrying'].includes(item.status ?? ''))
</script>

{#if item.kind === 'user'}
  <div class="user">{item.text}</div>
{:else if item.kind === 'assistant'}
  <!-- Sanitized in lib/markdown.ts -->
  <div class="answer" {@attach (node) => {
    void html
    for (const block of node.querySelectorAll('.code')) block.append(copyButton('Copy code', () => block.querySelector('code')!.textContent))
  }}>{@html html}</div>
  <div class="tools" {@attach (node) => {
    const button = copyButton('Copy answer', () => (item.kind === 'assistant' ? item.markdown : ''))
    node.append(button)
    return () => button.remove()
  }}></div>
{:else}
  <p class={["system", { problem: failed }]}>{item.text}{item.status === 'retrying' ? ' (trying again)' : ''}</p>
{/if}
{#if item.kind !== 'system' && item.images?.length}
  <div class="images">
    {#each item.images as image (image.id)}
      <a href={image.url} target="_blank" rel="noopener"><img src={image.url} alt={image.alt ?? 'Attached image'} loading="lazy" /></a>
    {/each}
  </div>
{/if}

<style>
  .user { justify-self: end; max-width: 85%; max-height: 26rem; padding: 0.75rem 1.15rem; overflow-y: auto; border: 1px solid color-mix(in oklab, var(--link) 35%, transparent); border-radius: 20px 20px 6px 20px; background: linear-gradient(135deg, color-mix(in oklab, var(--link) 26%, transparent), color-mix(in oklab, var(--working) 14%, transparent)); white-space: pre-wrap; overflow-wrap: anywhere; }
  .system { justify-self: center; color: var(--quiet); font-size: 0.9rem; text-align: center; white-space: pre-wrap; overflow-wrap: anywhere; }
  .system.problem { color: var(--failed); }
  .images { display: flex; flex-wrap: wrap; gap: 0.5rem; }
  .images img { display: block; max-width: 100%; max-height: 14rem; border-radius: 14px; }
  .answer { overflow-wrap: anywhere; }
  .answer :global(> * + *) { margin-top: 0.8rem; }
  .answer :global(:is(h1, h2, h3, h4)) { margin-top: 1.5rem; font-size: 1.22rem; line-height: 1.3; }
  .answer :global(:is(ul, ol)) { padding-left: 1.4rem; margin-bottom: 0; }
  .answer :global(li + li) { margin-top: 0.3rem; }
  .answer :global(li::marker) { color: var(--link); }
  .answer :global(a[href]) { color: var(--link); text-underline-offset: 0.2em; }
  .answer :global(code) { padding: 0.12em 0.4em; border-radius: 6px; background: var(--well); font-size: 0.92em; }
  .answer :global(.code) { position: relative; overflow: hidden; border: 1px solid var(--edge); border-radius: 16px; background: var(--well); }
  .answer :global(.code::before) { content: attr(data-lang); display: block; min-height: 2.3rem; padding: 0.4rem 1.1rem; border-bottom: 1px solid var(--edge); color: var(--quiet); font-size: 0.86rem; }
  .answer :global(.code > button) { position: absolute; top: 0.15rem; right: 0.25rem; min-height: 2rem; font-size: 0.86rem; }
  .answer :global(pre) { margin: 0; padding: 0.9rem 1.1rem; overflow-x: auto; }
  .answer :global(pre code) { padding: 0; background: none; font-size: 0.9rem; overflow-wrap: normal; }
  .answer :global(blockquote) { margin-inline: 0; padding: 0.1rem 0 0.1rem 1rem; border-left: 3px solid var(--link); color: var(--quiet); }
  .answer :global(table) { display: block; width: fit-content; max-width: 100%; overflow-x: auto; border: 1px solid var(--edge); border-spacing: 0; border-radius: 14px; overflow-wrap: normal; }
  .answer :global(:is(th, td)) { padding: 0.5rem 1rem; text-align: left; vertical-align: top; }
  .answer :global(th) { background: color-mix(in oklab, var(--quiet) 12%, transparent); font-weight: 650; }
  .answer :global(td) { border-top: 1px solid var(--edge); }
  .answer :global(hr) { border: 0; border-top: 1px solid var(--edge); }
  .tools { height: 0; }
  .tools :global(button) { min-height: 1.8rem; margin-left: -0.6rem; padding: 0 0.6rem; color: var(--quiet); font-size: 0.86rem; opacity: 0; }
  :global(.block:hover) .tools :global(button), .tools :global(button:focus-visible) { opacity: 1; }
</style>
