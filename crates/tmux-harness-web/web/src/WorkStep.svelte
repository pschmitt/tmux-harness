<script lang="ts">
  import { ChevronRight, PanelRight } from '@lucide/svelte'
  import { call, reason, session } from './lib/api'
  import { adoptItem, hostOf } from './lib/hosts'
  import { context } from './lib/menu.svelte'
  import { imageMenu, stepMenu } from './lib/menus'
  import { getTasks } from './lib/tasks'
  import { command } from './lib/timeline'
  import type { ToolItem } from './lib/types'
  import { label, pictured, sort, wrong } from './lib/work'
  import Diff from './Diff.svelte'
  import StepIcon from './StepIcon.svelte'
  import { getViewer, viewing } from './ImageViewer.svelte'

  let { item, conversation, whole = false, alone = false }: {
    item: ToolItem
    conversation: string
    /** There is no more of it than this: it is a subagent's. */
    whole?: boolean
    /** It stands between two messages by itself. */
    alone?: boolean
  } = $props()
  const view = getViewer()
  const tasks = getTasks()
  /** What this step started and still can be looked into. */
  let started = $derived(tasks.of(item))
  let open = $state(false)
  let full = $state.raw<ToolItem>()
  let problem = $state('')

  let cut = $derived(!whole && (
    (item.kind === 'tool_call' && (item.inputTruncated || item.outputTruncated)) ||
      (item.kind === 'diff' && item.diffTruncated) || (item.kind === 'shell' && item.outputTruncated)
  ))
  let shown = $derived(cut && full ? full : item)
  let what = $derived(label(shown))
  /** Images it only names. The others stand below all steps, folded or not. */
  let named = $derived(shown.kind === 'tool_call' && !pictured(shown) ? (shown.images ?? []) : [])

  const fetched = () =>
    call<ToolItem>('GET', `${session(conversation)}/items/${encodeURIComponent(item.id)}`).then((i) => adoptItem(hostOf(conversation), i))
  const menu = context((at) => stepMenu(item, { ...at, node: at.target.closest('details')!, open, toggle: () => (open = !open), full: async () => full ?? fetched() }))

  // The stream carries short bodies; the rest comes when it is looked at, and
  // again when the item changes meanwhile
  $effect(() => {
    if (!open || !cut) return
    let current = true
    fetched()
      .then((answer) => { if (current) full = answer })
      .catch((error) => { if (current) problem = reason(error) })
    return () => (current = false)
  })
</script>

<details class={{ alone }} data-item={item.id} bind:open {@attach menu}>
  <summary class={item.kind === 'thinking' ? '' : item.status}>
    <StepIcon sort={sort(item)} />
    <span class="what">
      <span class={{ title: true, code: what.code }}>{what.title}</span>
      {#if what.detail && !open && !alone}<span class={{ detail: true, code: sort(item) === 'command' || sort(item) === 'yours' }}>{what.detail}</span>{/if}
    </span>
    {#if item.kind === 'diff'}
      {#if item.added}<span class="added">+{item.added}</span>{/if}
      {#if item.removed}<span class="removed">−{item.removed}</span>{/if}
    {/if}
    {#if wrong(item)}<span class="removed">failed</span>{/if}
    {#if alone}<span class="turn"><ChevronRight /></span>{/if}
    {#if started}<button class="plain open" onclick={(e) => { e.preventDefault(); tasks.open(started) }}><PanelRight />Open</button>{/if}
  </summary>
  {#if open}
    <div class="body">
      {#if problem && cut && !full}<p class="problem">Could not load the rest: {problem}</p>{/if}
      {#if shown.kind === 'tool_call'}
        {#if shown.input}<pre>{command(shown.name, shown.input)}</pre>{/if}
        {#if shown.output}<pre class="output">{shown.output}</pre>{/if}
        {#each named as image, n (n)}
          <a href={image.url} target="_blank" rel="noopener" onclick={viewing(view, image)} {@attach context(() => imageMenu(image.url, () => view(image)))}><img src={image.url} alt={image.alt ?? 'Image of this step'} /></a>
        {/each}
      {:else if shown.kind === 'diff'}
        <Diff lines={shown.diff.trimEnd().split('\n')} />
      {:else if shown.kind === 'shell'}
        <pre class="output">{shown.output || 'No output'}</pre>
      {:else}
        <p class="thought">{shown.text}</p>
      {/if}
    </div>
  {/if}
</details>

<style>
  summary { display: flex; align-items: center; gap: 0.6rem; padding: 0.35rem 0.5rem; border-radius: 10px; white-space: nowrap; cursor: pointer; list-style: none; }
  summary:hover { background: color-mix(in oklab, var(--quiet) 12%, transparent); }
  summary > :global(svg) { flex: none; }
  .what { flex: 1; display: grid; min-width: 0; line-height: 1.35; }
  .what span { overflow: hidden; text-overflow: ellipsis; }
  .title { color: var(--text); }
  .detail { font-size: 0.875rem; }
  .code { font-family: var(--mono); font-size: 0.875rem; }
  .added { color: var(--done); }
  .removed { color: var(--failed); }
  summary.running .title { color: var(--working); }
  .alone { color: var(--quiet); }
  .alone > summary { position: relative; display: inline-flex; gap: 0.5rem; max-width: 100%; padding: 0.15rem 0; border-radius: 6px; }
  .alone > summary:hover { background: none; color: var(--text); }
  .alone > summary:not(.running) .title { color: inherit; }
  .turn { display: flex; margin-left: -0.15rem; transition: rotate 0.35s var(--spring); }
  .alone[open] > summary .turn { rotate: 90deg; }
  @media (pointer: coarse) { .alone > summary::after { content: ''; position: absolute; inset: -0.4rem 0; } .alone .open { position: relative; z-index: 1; } }
  .open { flex: none; min-height: 1.9rem; margin: -0.3rem 0 -0.3rem auto; padding: 0 0.6rem; border-radius: 8px; color: var(--link); font-size: 0.875rem; }
  @media (pointer: coarse) { .open { min-height: 2.5rem; } }
  .body { display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.5rem; padding: 0.35rem 0 0.8rem; }
  .body :global(pre) { margin: 0; max-height: 20rem; overflow: auto; padding: 0.8rem 1rem; border: 1px solid var(--edge); border-radius: 14px; background: var(--well); color: var(--text); font-size: 0.87rem; }
  .body pre.output { color: var(--quiet); }
  .thought { white-space: pre-wrap; overflow-wrap: anywhere; }
  img { display: block; cursor: zoom-in; max-width: 100%; max-height: 20rem; border-radius: 14px; }
</style>
