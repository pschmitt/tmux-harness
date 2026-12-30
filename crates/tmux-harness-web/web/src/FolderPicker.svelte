<script lang="ts">
  import { ArrowLeft, ArrowUp, ChevronRight, Folder, Search, Check } from '@lucide/svelte'
  import { onMount, untrack } from 'svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import Skeleton from './Skeleton.svelte'
  import { call, reason } from './lib/api'
  import { daemon } from './lib/hosts'
  import { touch } from './lib/layout'
  import { crumbs, nameOf, wanted } from './lib/folders'
  import { shortPath } from './lib/timeline'
  import type { Dirs } from './lib/types'

  let { host, folder, onuse, onback }: { host: string; folder: string; onuse: (path: string) => void; onback: () => void } = $props()

  let path = $state(untrack(() => folder))
  let filter = $state('')
  let dirs = $state.raw<Dirs>()
  let problem = $state('')
  let at = $state(-1)
  let finder: HTMLInputElement
  let list: HTMLElement

  /** What is listed: the folder filtered, or the one of a path that is typed. */
  let ask = $derived(wanted(path, filter))
  let up = $derived(dirs?.parent)
  let rows = $derived(dirs?.entries ?? [])
  let trail = $derived(crumbs(dirs?.current ?? path))

  onMount(() => { if (!touch()) finder.focus() })

  $effect(() => {
    const url = daemon(host, `dirs?${new URLSearchParams({ path: ask.path, q: ask.filter })}`)
    let current = true
    const timer = setTimeout(async () => {
      try {
        const answer = await call<Dirs>('GET', url)
        if (!current) return
        dirs = answer
        problem = ''
        at = filter && answer.entries.length ? 0 : -1
        if (!filter) list.scrollTop = 0
      } catch (error) {
        if (current) problem = `Could not list the folders: ${reason(error)}`
      }
    }, filter ? 120 : 0)
    return () => { current = false; clearTimeout(timer) }
  })

  function go(to: string) {
    path = to
    filter = ''
    if (!touch()) finder.focus()
  }
  function keys(event: KeyboardEvent) {
    if (event.isComposing) return
    if ((event.ctrlKey || event.metaKey) && event.key === 'Enter') {
      if (dirs) onuse(dirs.current)
    } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      if (!rows.length) return
      const by = event.key === 'ArrowDown' ? 1 : -1
      at = at < 0 && by < 0 ? rows.length - 1 : (at + by + rows.length) % rows.length
      list.children[at]?.scrollIntoView({ block: 'nearest' })
    } else if (event.key === 'Enter') {
      const row = rows[at]
      if (row) go(row.path)
      else if (dirs) onuse(dirs.current)
    } else if (event.key === 'Backspace' && !filter && up) go(up)
    else return
    event.preventDefault()
    event.stopPropagation()
  }
</script>

<div class="picker">
  <div class="top">
    <button type="button" class="plain icon" aria-label="Back" onclick={onback}><ArrowLeft /></button>
    <h2 id="folder-title">Choose a folder</h2>
  </div>
  <div class="where">
    <button type="button" class="plain icon" aria-label="Up one folder" title="Up one folder (Backspace)" disabled={!up} onclick={() => go(up!)}><ArrowUp /></button>
    <!-- The end of a long path is what counts -->
    <nav aria-label="Path" {@attach (node) => { void trail; node.scrollLeft = node.scrollWidth }}>
      {#each trail as crumb, i (crumb.path)}
        {#if i}<ChevronRight />{/if}
        <button type="button" class="plain" aria-current={i === trail.length - 1 ? 'location' : undefined} onclick={() => go(crumb.path)}>{crumb.name}</button>
      {/each}
    </nav>
  </div>
  <label class="find"><Search /><input bind:this={finder} bind:value={filter} onkeydown={keys} placeholder="Filter, or type a path" aria-label="Filter folders" autocapitalize="off" autocomplete="off" spellcheck="false" enterkeyhint="go" /></label>
  <div class="entries" bind:this={list}>
    {#each rows as d, i (d.path)}
      <button type="button" class={['plain', { at: i === at }]} onclick={() => go(d.path)}>
        <span class="glyph">{#if d.isGitRepo}<ProgramIcon of="git" />{:else}<Folder />{/if}</span>
        <span class="name">{d.name}</span>
        {#if d.isGitRepo}<span class="sr">git repository</span>{/if}
        <ChevronRight />
      </button>
    {/each}
    {#if problem}<p class="problem" role="alert">{problem}</p>
    {:else if !dirs}<Skeleton kind="rows" label="Loading folders" />
    {:else if !dirs.entries.length}<p class="quiet">{filter ? 'No folder matches.' : 'No folders in here.'}</p>{/if}
  </div>
  <button type="button" class="primary use" disabled={!dirs} title={dirs && shortPath(dirs.current)} onclick={() => onuse(dirs!.current)}><Check /><span>Use {dirs ? nameOf(dirs.current) : 'this folder'}</span></button>
</div>

<style>
  .picker { display: flex; flex: 1; flex-direction: column; gap: 0.6rem; min-height: 0; height: 40rem; animation: in 0.22s ease-out; }
  @keyframes in { from { opacity: 0; transform: translateX(1.5rem); } }
  .top { display: flex; align-items: center; gap: 0.35rem; min-height: 2.4rem; margin-left: -0.5rem; padding-right: 3rem; }
  h2 { margin: 0; font-size: 1.25rem; line-height: 1.3; }
  .where { display: flex; flex: none; align-items: center; gap: 0.15rem; padding: 0.2rem; border: 1px solid var(--edge); border-radius: 14px; }
  .where .icon { flex: none; border-radius: 10px; }
  nav { display: flex; flex: 1; align-items: center; min-width: 0; overflow-x: auto; scrollbar-width: none; color: var(--quiet); }
  nav button { flex: none; min-height: 2.2rem; padding: 0 0.5rem; border-radius: 9px; }
  nav [aria-current] { color: var(--text); font-weight: 650; }
  nav > :global(svg) { width: 0.9rem; opacity: 0.7; }
  .find { position: relative; flex: none; }
  .find > :global(svg) { position: absolute; top: 50%; left: 0.9rem; color: var(--quiet); translate: 0 -50%; pointer-events: none; }
  .find input { min-height: 2.85rem; padding-left: 2.5rem; border-radius: 16px; }
  .entries { flex: 1; min-height: 6rem; margin-inline: -0.4rem; overflow-y: auto; overscroll-behavior: contain; }
  .entries button { justify-content: flex-start; gap: 0.75rem; width: 100%; min-height: 2.75rem; padding: 0 0.7rem; border-radius: 14px; text-align: left; }
  .entries button > :global(svg:last-child) { color: var(--quiet); opacity: 0.6; }
  .at { background: color-mix(in oklab, var(--link) 18%, transparent); }
  .glyph { display: grid; flex: none; place-items: center; width: 1.5rem; color: var(--quiet); }
  .glyph :global(svg.lucide) { width: 1.25rem; height: 1.25rem; }
  .name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .entries p { padding: 0.75rem 0.7rem; }
  .use { flex: none; min-height: 2.85rem; border-radius: 16px; }
  .use span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  @media (pointer: coarse) { .entries button { min-height: 3rem; } nav button { min-height: 2.6rem; } }
</style>
