<script lang="ts">
  import { ChevronRight, RotateCw } from '@lucide/svelte'
  import { tick, untrack } from 'svelte'
  import Diff from './Diff.svelte'
  import ImageViewer from './ImageViewer.svelte'
  import Skeleton from './Skeleton.svelte'
  import { call, reason } from './lib/api'
  import { daemon, hostOf } from './lib/hosts'
  import { highlight } from './lib/markdown'
  import { context } from './lib/menu.svelte'
  import { imageMenu } from './lib/menus'
  import { diffFiles, fileLine } from './lib/panels'
  import { panelPath } from './lib/panels.svelte'
  import type { Panel, PanelSource } from './lib/types'

  let { conversation, panel, wrap, onnote }: { conversation: string; panel: Panel; wrap: boolean; onnote: (note: string) => void } = $props()

  let content = $state.raw<PanelSource>()
  let problem = $state('')
  let tries = $state(0)
  let viewing = $state(false)
  let code = $state<HTMLElement>()

  // Again when the panel shows another file
  let src = $derived(panel.src)
  $effect(() => {
    void [src, tries]
    let current = true
    problem = ''
    const path = untrack(() => panelPath(conversation, panel.paneId, 'content'))
    call<PanelSource>('GET', path)
      .then((answer) => { if (current) content = answer })
      .catch((error) => { if (current) problem = reason(error) })
    return () => (current = false)
  })

  let text = $derived(content?.isText ? (content.content ?? '') : '')
  let files = $derived(panel.kind === 'diff' ? diffFiles(text) : [])
  let line = $derived(panel.kind === 'file' && content && src ? fileLine(src, content.path) : undefined)
  let count = $derived(text ? text.replace(/\n$/, '').split('\n').length : 0)
  let markup = $derived(panel.kind === 'file' ? highlight(text.replace(/\n$/, ''), content?.name.split('.').pop()?.toLowerCase()) : '')
  let image = $derived.by(() => {
    const url = content?.imageUrl
    if (!url) return
    // The other host's image store is behind its prefix
    return { id: url, url: url.startsWith('/v1/') ? daemon(hostOf(conversation), url.slice(4)) : url, alt: content!.name }
  })

  $effect(() => {
    const added = files.reduce((n, f) => n + f.added, 0)
    const removed = files.reduce((n, f) => n + f.removed, 0)
    onnote(files.length ? `+${added} −${removed}` : line ? `line ${line}` : '')
  })
  $effect(() => {
    if (!line) return
    void markup
    void tick().then(() => {
      const mark = code?.querySelector('.mark')
      if (mark && code) code.scrollTop += mark.getBoundingClientRect().top - code.getBoundingClientRect().top - code.clientHeight / 3
    })
  })
</script>

{#if viewing && image}<ImageViewer images={[image]} first={image.url} onclose={() => (viewing = false)} />{/if}

{#if problem}
  <div class="say">
    <p class="problem" role="alert">{problem}</p>
    <button onclick={() => tries++}><RotateCw />Try again</button>
  </div>
{:else if !content}
  <div class="soon"><Skeleton kind="text" label="Loading" /></div>
{:else if image}
  <button class="plain picture" aria-label="Open {image.alt}" onclick={() => (viewing = true)} {@attach context(() => imageMenu(image!.url, () => (viewing = true)))}><img src={image.url} alt={image.alt} /></button>
{:else if !content.isText}
  <div class="say"><p class="quiet">{content.name} is not a text file.</p></div>
{:else if panel.kind === 'diff'}
  <div class="files">
    {#each files as file (file.name)}
      <details open>
        <summary><ChevronRight /><code>{file.name}</code><span class="plus">+{file.added}</span><span class="minus">−{file.removed}</span></summary>
        <Diff lines={file.lines} {wrap} />
      </details>
    {:else}
      <div class="say"><p class="quiet">No changes</p></div>
    {/each}
    {#if content.truncated}<p class="quiet cut">Only the start of this diff is shown.</p>{/if}
  </div>
{:else}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <div class="code" bind:this={code} tabindex="0" role="region" aria-label={content.name}>
    <div class="sheet">
      {#if line && line <= count}<div class="mark" style:--line={line - 1}></div>{/if}
      <pre class="numbers" aria-hidden="true">{Array.from({ length: count }, (_, i) => i + 1).join('\n')}</pre>
      <pre class="text"><code>{@html markup}</code></pre>
    </div>
    {#if content.truncated}<p class="quiet cut">Only the start of this file is shown.</p>{/if}
  </div>
{/if}

<style>
  .soon { padding: 1rem; }
  .say { display: flex; flex-wrap: wrap; align-items: center; justify-content: center; gap: 0.75rem; margin: auto; padding: 1rem; }
  .picture { display: grid; flex: 1; place-items: center; min-height: 0; padding: 0.75rem; border: 0; border-radius: 0; cursor: zoom-in; }
  .picture img { width: 100%; height: 100%; min-height: 0; object-fit: scale-down; }
  .picture:hover:not(:disabled) { background: none; }
  .files { flex: 1; min-height: 0; overflow: auto; }
  details + details { border-top: 1px solid var(--edge); }
  summary { position: sticky; top: 0; display: flex; align-items: center; gap: 0.6rem; padding: 0.45rem 0.8rem; background: var(--solid); cursor: pointer; list-style: none; font-size: 0.88rem; }
  summary code { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  summary :global(svg) { transition: rotate 0.3s var(--spring); }
  details[open] > summary :global(svg) { rotate: 90deg; }
  .plus { color: var(--done); }
  .minus { color: var(--failed); }
  .files :global(pre) { margin: 0; padding-block: 0.4rem; overflow-x: auto; font: var(--panel-size)/1.5 var(--panel-font); }
  .code { flex: 1; min-height: 0; overflow: auto; }
  .sheet { position: relative; display: flex; width: max-content; min-width: 100%; padding-block: 0.6rem; font: var(--panel-size)/1.55 var(--panel-font); }
  pre { margin: 0; font: inherit; }
  pre code { font: inherit; }
  .numbers { position: sticky; left: 0; z-index: 1; padding: 0 0.7rem 0 0.8rem; background: var(--well); color: var(--quiet); text-align: right; opacity: 0.8; user-select: none; }
  .text { padding-right: 1rem; }
  .mark { position: absolute; top: calc(0.6rem + var(--line) * 1.55em); right: 0; left: 0; z-index: 2; height: 1.55em; border-left: 3px solid var(--yellow); background: color-mix(in oklab, var(--yellow) 18%, transparent); pointer-events: none; }
  .cut { padding: 0.5rem 1rem; font-size: 0.86rem; }
</style>
