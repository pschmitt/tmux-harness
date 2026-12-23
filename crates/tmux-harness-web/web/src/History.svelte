<script lang="ts">
  import { onMount, untrack } from 'svelte'
  import HostPicker from './HostPicker.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import { ApiError, call, reason } from './lib/api'
  import { at, daemon } from './lib/hosts'
  import { touch } from './lib/layout'
  import { sessions } from './lib/sessions.svelte'
  import { ago, shortPath } from './lib/timeline'
  import type { Recorded, Session } from './lib/types'

  let { host: first, onclose, onopen }: { host: string; onclose: () => void; onopen: (id: string) => void } = $props()

  let box: HTMLDialogElement
  let search: HTMLInputElement
  let list: HTMLElement
  let picked = $state(0)
  let host = $state(untrack(() => first))
  let query = $state('')
  let items = $state.raw<Recorded[]>([])
  let next = $state.raw<number>()
  let loading = $state(true)
  let problem = $state('')
  /** What is being opened, or was refused because it is open outside tmux. */
  let opening = $state('')
  let elsewhere = $state.raw<Recorded>()

  onMount(() => {
    box.showModal()
    if (!touch()) search.focus()
  })
  /** From the search field, as in the palette. */
  function keys(event: KeyboardEvent) {
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key]
    if (step) {
      event.preventDefault()
      picked = Math.max(0, Math.min(items.length - 1, picked + step))
      list.children[picked]?.scrollIntoView({ block: 'nearest' })
    } else if (event.key === 'Enter' && !event.isComposing) {
      event.preventDefault()
      const item = items[picked]
      if (item && !opening && !item.missing) void open(item)
    }
  }

  async function load(q: string, before?: number, wanted = () => true) {
    loading = true
    problem = ''
    const params = new URLSearchParams({ q, limit: '30' })
    if (before !== undefined) params.set('before', String(before))
    try {
      const page = await call<{ items: Recorded[]; next?: number }>('GET', daemon(host, `history?${params}`))
      if (!wanted()) return
      items = before === undefined ? page.items : [...items, ...page.items]
      next = page.next
    } catch (error) {
      if (wanted()) problem = reason(error)
    }
    if (wanted()) loading = false
  }

  $effect(() => {
    const q = query.trim()
    void host
    let current = true
    const timer = setTimeout(() => void load(q, undefined, () => current), q ? 250 : 0)
    return () => { current = false; clearTimeout(timer) }
  })

  async function open(item: Recorded, force = false) {
    if (item.session) return onopen(at(host, item.session))
    opening = item.id
    problem = ''
    elsewhere = undefined
    try {
      const answer = await call<Session>('POST', daemon(host, 'history/resume'), { agent: item.agent, id: item.id, force })
      const session = sessions.put(host, answer)
      onopen(session.id)
    } catch (error) {
      if (error instanceof ApiError && error.code === 'open_elsewhere') elsewhere = item
      else problem = `Not opened: ${reason(error)}`
    }
    opening = ''
  }
</script>

<dialog bind:this={box} {onclose}>
  <h2>History</h2>
  <div class="hosts"><HostPicker bind:host onchange={() => { items = []; next = elsewhere = undefined }} /></div>
  <input type="search" bind:this={search} bind:value={query} onkeydown={keys} oninput={() => (picked = 0)} placeholder="Search titles and folders" aria-label="Search recorded conversations" />
  {#if problem}<p class="problem" role="alert">{problem}</p>{/if}
  {#if elsewhere}
    <div class="elsewhere" role="alert">
      <p>“{elsewhere.title}” is open outside tmux. Two agents writing to one conversation can damage it.</p>
      <button class="danger" onclick={() => open(elsewhere!, true)}>Open it anyway</button>
    </div>
  {/if}
  <div class="list" bind:this={list}>
    {#each items as item, i (item.agent + item.id)}
      <button class={['plain', { picked: i === picked }]} disabled={!!opening || item.missing} onclick={() => open(item)}>
        <span class="title">{item.title || 'Untitled'}</span>
        <span class="quiet">{opening === item.id ? 'Opening' : item.session ? 'Open' : ago(item.updatedAt)}</span>
        <span class="quiet where"><ProgramIcon of={item.agent} />{item.agent} in {shortPath(item.cwd ?? '')}{item.missing ? ' (folder is gone)' : ''}</span>
      </button>
    {:else}
      {#if !problem}<p class="quiet">{loading ? 'Looking.' : 'No recorded conversation matches.'}</p>{/if}
    {/each}
    {#if next !== undefined}<button disabled={loading} onclick={() => load(query.trim(), next)}>Show more</button>{/if}
  </div>
  <div class="actions"><button onclick={() => box.close()}>Done</button></div>
</dialog>

<style>
  .hosts :global(fieldset) { margin-bottom: 0.75rem; }
  .list { display: grid; gap: 0.15rem; height: 24rem; max-height: 55dvh; margin-top: 0.75rem; align-content: start; overflow-y: auto; }
  .list .plain { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 0 0.75rem; justify-content: stretch; padding: 0.3rem 0.8rem; line-height: 1.3; text-align: left; }
  .list .plain.picked { background: color-mix(in oklab, var(--link) 18%, transparent); }
  .title, .where { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .title { font-weight: 650; }
  .where { grid-column: 1 / -1; font-size: 0.875rem; }
  .where :global(svg) { width: 0.95rem; height: 0.95rem; margin-right: 0.4rem; vertical-align: -0.12rem; }
  .elsewhere { display: grid; gap: 0.5rem; justify-items: start; margin-top: 0.75rem; padding: 0.75rem; border: 1px solid var(--yellow); border-radius: 14px; }
  .problem { margin-top: 0.75rem; }
</style>
