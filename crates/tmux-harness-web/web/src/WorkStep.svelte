<script lang="ts">
  import { Brain, PanelRight, Pencil, SquareTerminal, Wrench } from '@lucide/svelte'
  import { call, reason, session } from './lib/api'
  import { adoptItem, hostOf } from './lib/hosts'
  import { context } from './lib/menu.svelte'
  import { imageMenu, stepMenu } from './lib/menus'
  import { getTasks } from './lib/tasks'
  import { brief, command } from './lib/timeline'
  import type { ToolItem } from './lib/types'
  import Diff from './Diff.svelte'
  import { getViewer, viewing } from './ImageViewer.svelte'

  let { item, conversation, whole = false }: {
    item: ToolItem
    conversation: string
    /** There is no more of it than this: it is a subagent's. */
    whole?: boolean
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

<details bind:open {@attach menu}>
  <summary class={item.kind === 'thinking' ? '' : item.status}>
    {#if item.kind === 'tool_call'}{#if item.name === 'Bash'}<SquareTerminal />{:else}<Wrench />{/if}<b>{item.name}</b> <code>{brief(item.name, item.summary)}</code>
    {:else if item.kind === 'diff'}<Pencil /><b>Edit</b> <code>{item.path}</code>
    {:else if item.kind === 'shell'}<SquareTerminal /><b>You ran</b> <code>{item.command}</code>
    {:else}<Brain /><b>Thinking</b> <span>{item.text.slice(0, 120)}</span>{/if}
    {#if started}<button class="plain open" onclick={(e) => { e.preventDefault(); tasks.open(started) }}><PanelRight />Open</button>{/if}
  </summary>
  {#if open}
    <div class="body">
      {#if problem && cut && !full}<p class="problem">Could not load the rest: {problem}</p>{/if}
      {#if shown.kind === 'tool_call'}
        {#if shown.input}<pre>{command(shown.name, shown.input)}</pre>{/if}
        {#if shown.output}<pre class="output">{shown.output}</pre>{/if}
        {#each shown.images ?? [] as image (image.id)}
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
  summary { display: flex; align-items: center; gap: 0.55rem; padding: 0.3rem 0.5rem; border-radius: 10px; white-space: nowrap; cursor: pointer; list-style: none; }
  summary:hover { background: color-mix(in oklab, var(--quiet) 12%, transparent); color: var(--text); }
  summary code, summary span { overflow: hidden; text-overflow: ellipsis; }
  summary.running { color: var(--working); }
  summary.error { color: var(--failed); }
  b { font-weight: 650; }
  .open { flex: none; min-height: 1.9rem; margin: -0.3rem 0 -0.3rem auto; padding: 0 0.6rem; border-radius: 8px; color: var(--link); font-size: 0.875rem; }
  @media (pointer: coarse) { .open { min-height: 2.5rem; } }
  .body { display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.5rem; padding: 0.35rem 0 0.8rem; }
  .body :global(pre) { margin: 0; max-height: 20rem; overflow: auto; padding: 0.8rem 1rem; border: 1px solid var(--edge); border-radius: 14px; background: var(--well); color: var(--text); font-size: 0.87rem; }
  .body pre.output { color: var(--quiet); }
  .thought { white-space: pre-wrap; overflow-wrap: anywhere; }
  img { display: block; cursor: zoom-in; max-width: 100%; max-height: 20rem; border-radius: 14px; }
</style>
