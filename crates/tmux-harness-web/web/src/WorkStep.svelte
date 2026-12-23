<script lang="ts">
  import { Brain, Pencil, SquareTerminal, Wrench } from '@lucide/svelte'
  import { call, reason, session } from './lib/api'
  import { adoptItem, hostOf } from './lib/hosts'
  import type { ToolItem } from './lib/types'
  import { getViewer, viewing } from './ImageViewer.svelte'

  let { item, conversation }: { item: ToolItem; conversation: string } = $props()
  const view = getViewer()
  let open = $state(false)
  let full = $state.raw<ToolItem>()
  let problem = $state('')

  let cut = $derived(
    (item.kind === 'tool_call' && (item.inputTruncated || item.outputTruncated)) ||
      (item.kind === 'diff' && item.diffTruncated) || (item.kind === 'shell' && item.outputTruncated),
  )
  let shown = $derived(cut && full ? full : item)

  // The stream carries short bodies; the rest comes when it is looked at, and
  // again when the item changes meanwhile
  $effect(() => {
    if (!open || !cut) return
    const { id } = item
    let current = true
    call<ToolItem>('GET', `${session(conversation)}/items/${encodeURIComponent(id)}`).then((item) => adoptItem(hostOf(conversation), item))
      .then((answer) => { if (current) full = answer })
      .catch((error) => { if (current) problem = reason(error) })
    return () => (current = false)
  })
  const kind = (line: string) => (line.startsWith('+') ? 'plus' : line.startsWith('-') ? 'minus' : line.startsWith('@@') ? 'place' : '')
</script>

<details bind:open>
  <summary class={item.kind === 'thinking' ? '' : item.status}>
    {#if item.kind === 'tool_call'}{#if item.name === 'Bash'}<SquareTerminal />{:else}<Wrench />{/if}<b>{item.name}</b> <code>{item.summary}</code>
    {:else if item.kind === 'diff'}<Pencil /><b>Edit</b> <code>{item.path}</code>
    {:else if item.kind === 'shell'}<SquareTerminal /><b>You ran</b> <code>{item.command}</code>
    {:else}<Brain /><b>Thinking</b> <span>{item.text.slice(0, 120)}</span>{/if}
  </summary>
  {#if open}
    <div class="body">
      {#if problem && cut && !full}<p class="problem">Could not load the rest: {problem}</p>{/if}
      {#if shown.kind === 'tool_call'}
        {#if shown.input}<pre>{shown.input}</pre>{/if}
        {#if shown.output}<pre class="output">{shown.output}</pre>{/if}
        {#each shown.images ?? [] as image (image.id)}
          <a href={image.url} target="_blank" rel="noopener" onclick={viewing(view, image)}><img src={image.url} alt={image.alt ?? 'Image of this step'} /></a>
        {/each}
      {:else if shown.kind === 'diff'}
        <pre class="diff">{#each shown.diff.trimEnd().split('\n') as line}<span class={kind(line)}>{line}{'\n'}</span>{/each}</pre>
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
  .body { display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.5rem; padding: 0.35rem 0 0.8rem; }
  pre { margin: 0; max-height: 28rem; overflow: auto; padding: 0.8rem 1rem; border: 1px solid var(--edge); border-radius: 14px; background: var(--well); color: var(--text); font-size: 0.87rem; }
  pre.output { color: var(--quiet); }
  .diff { padding-inline: 0; }
  .diff span { display: block; width: max-content; min-width: 100%; padding-inline: 1rem; }
  .plus { background: color-mix(in oklab, var(--done) 16%, transparent); color: var(--done); }
  .minus { background: color-mix(in oklab, var(--failed) 16%, transparent); color: var(--failed); }
  .place { color: var(--working); }
  .thought { white-space: pre-wrap; overflow-wrap: anywhere; }
  img { display: block; cursor: zoom-in; max-width: 100%; max-height: 20rem; border-radius: 14px; }
</style>
