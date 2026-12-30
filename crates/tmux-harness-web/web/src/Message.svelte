<script lang="ts">
  import { Check, Copy, ChevronDown, ChevronUp, FoldVertical, MessagesSquare } from '@lucide/svelte'
  import SentFile from './SentFile.svelte'
  import { attached, words } from './lib/attachment'
  import { copyButton } from './lib/copy'
  import { render } from './lib/markdown'
  import type { ImageRef, Item, Session, ToolItem } from './lib/types'
  import { getViewer, viewing } from './ImageViewer.svelte'
  import { context, type At } from './lib/menu.svelte'
  import { imageMenu, messageMenu } from './lib/menus'
  import { compaction, outcome, failed, sender } from './lib/timeline'
  import { toast } from './lib/toasts.svelte'

  /** `closing`: the last word of a turn, which is what one copies. */
  let { item, closing = false, session }: { item: Exclude<Item, ToolItem>; closing?: boolean; session?: Session } = $props()
  const view = getViewer()
  let copied = $state(false)
  async function copy() {
    try {
      await navigator.clipboard.writeText(item.kind === 'assistant' ? item.markdown : '')
    } catch {
      return toast("Couldn't copy")
    }
    copied = true
    setTimeout(() => (copied = false), 1600)
  }
  let html = $derived(item.kind === 'assistant' ? render(item.markdown) : '')
  let peer = $derived(item.kind === 'system' ? sender(item) : undefined)
  let task = $derived(item.kind === 'system' ? outcome(item) : undefined)
  let folded = $derived(item.kind === 'system' ? compaction(item) : undefined)
  let prompt = $derived(item.kind === 'user' ? attached(item.text) : undefined)
  let said = $derived(item.kind === 'user' && prompt ? words(prompt.text, item.images?.length) : '')
  const menu = context((at: At) => messageMenu(item, at, session))
  // A long prompt is cut short on a touch screen, where scrolling inside it would catch the thumb
  let long = $state(false)
  let all = $state(false)
  function fits(node: HTMLElement) {
    const seen = new ResizeObserver(() => { if (!all) long = node.scrollHeight > node.clientHeight + 1 })
    seen.observe(node)
    return () => seen.disconnect()
  }
</script>

{#if item.kind === 'user'}
  <!-- A prompt of images only has no words to show -->
  {#if said || item.images?.length || prompt?.files.length}
    <div class="user" data-item={item.id} {@attach menu}>
      {@render pictures(item.images)}
      {#if prompt?.files.length}<div class="files">{#each prompt.files as name, n (n)}<SentFile {name} />{/each}</div>{/if}
      {#if said}<div class={['text', { all }]} data-text {@attach fits}>{said}</div>{/if}
    </div>
  {/if}
  {#if long}<button class="plain more" aria-expanded={all} onclick={() => (all = !all)}>{#if all}<ChevronUp />{:else}<ChevronDown />{/if}{all ? 'Show less' : 'Show more'}</button>{/if}
{:else if item.kind === 'assistant'}
  <!-- Sanitized in lib/markdown.ts -->
  <div class="answer" data-item={item.id} data-text {@attach menu} {@attach (node) => {
    void html
    for (const block of node.querySelectorAll('.code')) block.append(copyButton('Copy code', () => block.querySelector('code')!.textContent))
    // A cell cannot be capped, a box in it can
    for (const cell of node.querySelectorAll('td')) {
      const box = document.createElement('div')
      box.append(...cell.childNodes)
      cell.append(box)
    }
  }}>{@html html}</div>
  <button class={["copy", { copied, closing }]} aria-label={copied ? 'Copied' : 'Copy answer'} title="Copy answer" onclick={copy}>{#if copied}<Check />{:else}<Copy />{/if}</button>
{:else if task}
  <button class={['plain', 'task', item.status, { all }]} data-item={item.id} aria-expanded={all} aria-label={item.text} title={item.text} onclick={() => (all = !all)} {@attach menu}>
    <i></i><span>{task.title}</span>{#if task.how}<small>{task.how}</small>{/if}
  </button>
{:else if folded}
  <p class="compacted" data-item={item.id} title="Earlier messages were summarized for the agent" {@attach menu}><FoldVertical /><span>{folded.title}</span>{#if folded.how}<small>{folded.how}</small>{/if}</p>
{:else}
  {#if item.kind === 'system' && peer}
    <div class="peer" data-item={item.id} {@attach menu}><b><MessagesSquare />{peer.name}</b><div class={['text', { all }]} data-text {@attach fits}>{peer.text}</div></div>
    {#if long}<button class="plain more" aria-expanded={all} onclick={() => (all = !all)}>{#if all}<ChevronUp />{:else}<ChevronDown />{/if}{all ? 'Show less' : 'Show more'}</button>{/if}
  {:else}
  <p class={["system", { problem: failed(item) }]} data-item={item.id} data-text {@attach menu}>{item.text}{item.status === 'retrying' ? ' (retrying)' : ''}</p>
  {/if}
{/if}
{#if item.kind === 'assistant'}{@render pictures(item.images)}{/if}

{#snippet pictures(images?: ImageRef[])}
  {#if images?.length}
    <div class="images">
      <!-- The same one may be there twice -->
      {#each images as image, n (n)}
        <a href={image.url} target="_blank" rel="noopener" onclick={viewing(view, image)} {@attach context(() => imageMenu(image.url, () => view(image)))}><img src={image.url} alt={image.alt ?? 'Attached image'} /></a>
      {/each}
    </div>
  {/if}
{/snippet}

<style>
  .user { justify-self: end; max-width: 85%; padding: 0.45rem 0.8rem; border: 1px solid var(--bubble-edge); border-radius: 20px 20px 6px 20px; background: var(--bubble); color: var(--bubble-text); overflow-wrap: anywhere; }
  .files { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 0.4rem; margin-block: 0.15rem 0.35rem; }
  .user .text { max-height: 26rem; white-space: pre-wrap; overflow-y: auto; }
  /* From another session, so on the side of what is not the user's */
  .peer { justify-self: start; max-width: 85%; padding: 0.45rem 0.8rem; border: 1px solid var(--edge); border-radius: 20px 20px 20px 6px; background: var(--well); overflow-wrap: anywhere; }
  .peer b { display: flex; align-items: center; gap: 0.45rem; color: var(--link); font-size: 0.875rem; }
  .peer .text { display: -webkit-box; overflow: hidden; white-space: pre-wrap; -webkit-box-orient: vertical; -webkit-line-clamp: 6; line-clamp: 6; }
  .peer .text.all { display: block; }
  .peer + .more { justify-self: start; }
  .more { position: relative; justify-self: end; min-height: 1.75rem; margin-top: -0.25rem; padding: 0 0.5rem; color: var(--link); font-size: 0.85rem; }
  .more::after { content: ''; position: absolute; inset: -0.4rem 0; }
  /* With a mouse the prompt scrolls instead */
  @media not (pointer: coarse) { .user + .more { display: none; } }
  @media (pointer: coarse) {
    .user .text { max-height: none; overflow: visible; }
    .user .text:not(.all) { display: -webkit-box; overflow: hidden; -webkit-box-orient: vertical; -webkit-line-clamp: 8; line-clamp: 8; }
  }
  /* A break in the conversation: the line goes on to its edge */
  .compacted { display: flex; align-items: center; gap: 0.6rem; margin-block: 0.5rem; color: var(--quiet); font-size: 0.9rem; line-height: 1.4; }
  .compacted :global(svg) { flex: none; width: 1.15rem; height: 1.15rem; color: var(--link); }
  .compacted span { color: var(--text); font-weight: 600; }
  .compacted small { font-size: inherit; }
  .compacted::after { content: ''; flex: 1; min-width: 1rem; border-top: 1px solid var(--edge); }
  .system { justify-self: start; color: var(--quiet); font-size: 0.85rem; line-height: 1.35; white-space: pre-wrap; overflow-wrap: anywhere; }
  .task { --state: var(--quiet); position: relative; justify-self: start; display: flex; align-items: baseline; justify-content: flex-start; gap: 0.6rem; max-width: 100%; min-height: 0; padding: 0.1rem 0; color: var(--quiet); font-size: 0.9rem; font-weight: 400; line-height: 1.4; text-align: left; }
  .task::after { content: ''; position: absolute; inset: -0.25rem 0; }
  .task:hover { color: var(--text); }
  .task.ok { --state: var(--done); }
  .task.failed { --state: var(--failed); }
  .task.running { --state: var(--running); }
  .task i { flex: none; width: 0.5rem; height: 0.5rem; margin-inline: 0.35rem 0.1rem; border-radius: 50%; background: var(--state); translate: 0 -0.05rem; }
  .task span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  /* Mostly a word or two, but it is what an agent says: never wider than the line */
  .task small { flex: none; max-width: 60%; overflow: hidden; color: var(--state); font-size: inherit; text-overflow: ellipsis; white-space: nowrap; }
  .task.all { flex-wrap: wrap; }
  .task.all span { flex: 1; white-space: pre-wrap; overflow-wrap: anywhere; }
  .task.all small { max-width: 100%; white-space: pre-wrap; overflow-wrap: anywhere; }
  .system.problem { color: var(--failed); }
  .images { display: flex; flex-wrap: wrap; gap: 0.5rem; }
  .user .images { justify-content: flex-end; margin-block: 0.25rem; }
  .user .images:not(:last-child) { margin-bottom: 0.5rem; }
  .images img { display: block; cursor: zoom-in; max-width: 100%; max-height: 14rem; border-radius: 14px; }
  .answer { overflow-wrap: anywhere; }
  .answer :global(> * + *) { margin-top: 0.8rem; }
  .answer :global(:is(h1, h2, h3, h4)) { margin-top: 1.5rem; font-size: 1.22rem; line-height: 1.3; }
  .answer :global(:is(ul, ol)) { padding-left: 1.4rem; margin-bottom: 0; }
  .answer :global(li + li) { margin-top: 0.3rem; }
  .answer :global(li::marker) { color: var(--link); }
  .answer :global(a[href]) { color: var(--link); text-underline-offset: 0.2em; }
  .answer :global(code) { padding: 0.12em 0.4em; border-radius: 6px; background: var(--well); font-size: 0.92em; }
  .answer :global(.code) { position: relative; overflow: hidden; border: 1px solid var(--edge); border-radius: 16px; background: var(--well); }
  .answer :global(.code::before) { content: attr(data-lang); display: block; min-height: 1.8rem; padding: 0.2rem 0.9rem; line-height: 1.35rem; border-bottom: 1px solid var(--edge); color: var(--quiet); font-size: 0.86rem; }
  .answer :global(.code > button) { position: absolute; top: 0.1rem; right: 0.25rem; min-height: 1.6rem; padding-block: 0; font-size: 0.86rem; }
  @media (pointer: coarse) { .answer :global(.code > button::after) { content: ''; position: absolute; inset: -0.2rem 0 -0.6rem; } }
  .answer :global(pre) { margin: 0; padding: 0.6rem 0.9rem; overflow-x: auto; }
  .answer :global(pre code) { padding: 0; background: none; font-size: 0.9rem; overflow-wrap: normal; }
  .answer :global(blockquote) { margin-inline: 0; padding: 0.1rem 0 0.1rem 1rem; border-left: 3px solid var(--link); color: var(--quiet); }
  .answer :global(table) { display: block; width: fit-content; max-width: 100%; overflow-x: auto; border: 1px solid var(--edge); border-spacing: 0; border-radius: 14px; overflow-wrap: normal; font-size: 0.9rem; }
  .answer :global(:is(th, td)) { padding: 0.35rem 0.6rem; text-align: left; vertical-align: top; }
  .answer :global(th) { white-space: nowrap; }
  .answer :global(td > div) { width: max-content; max-width: 16rem; }
  .answer :global(th) { background: color-mix(in oklab, var(--quiet) 12%, transparent); font-weight: 650; }
  .answer :global(td) { border-top: 1px solid var(--edge); }
  .answer :global(hr) { border: 0; border-top: 1px solid var(--edge); }
  /* On the corner of its own answer, clear of the next block. Always on top: were
     that to change with the opacity, showing it could take the pointer off it. */
  .copy { position: absolute; z-index: 1; right: 0; bottom: -0.95rem; display: grid; place-items: center; width: 2.1rem; min-height: 1.9rem; padding: 0; border: 1px solid var(--edge); border-radius: 10px; background: var(--solid); box-shadow: var(--shadow); color: var(--quiet); opacity: 0; transition: opacity 0.15s, color 0.15s, border-color 0.15s; }
  .copy :global(svg) { width: 1rem; height: 1rem; }
  .copy:hover { border-color: var(--link); color: var(--text); }
  .copy.copied { border-color: var(--done); color: var(--done); }
  :global(.block:hover) > .copy, .copy:focus-visible, .copy.copied { opacity: 1; }
  /* Nothing points at an answer on a touch screen: a line of its own below the
     last one of a turn, clear of the text. A long press copies the others. */
  @media (hover: none) {
    .copy { display: none; }
    .copy.closing { position: static; display: grid; justify-self: start; margin: -0.2rem 0 -0.5rem -0.5rem; border-color: transparent; background: none; box-shadow: none; opacity: 1; }
  }
</style>
