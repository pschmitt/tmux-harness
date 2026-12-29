<script lang="ts">
  import { onMount, type Component } from 'svelte'
  import CloseButton from './CloseButton.svelte'
  import { LoaderCircle } from '@lucide/svelte'
  import AgentMark from './AgentMark.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import StateIcon from './StateIcon.svelte'
  import { grouped, sessions } from './lib/sessions.svelte'
  import { SaidSearch } from './lib/said.svelte'
  import { pieces } from './lib/recorded'
  import { ago, matches, shortPath } from './lib/timeline'
  import type { Recorded } from './lib/types'

  export interface Command { name: string; key?: string; program?: string; hint?: string; keys?: string; icon: Component; run: () => void }
  let { commands, onclose, onopen, onsaid }: {
    commands: Command[]
    onclose: () => void
    onopen: (id: string) => void
    /** Something that was said, in an open conversation or in a recorded one. */
    onsaid: (host: string, query: string, item: Recorded) => void
  } = $props()

  let box: HTMLDialogElement
  let typed = $state('')
  let at = $state(0)
  const search = new SaidSearch()
  onMount(() => {
    box.showModal()
    return () => search.stop()
  })

  let found = $derived.by(() => {
    // What needs the user first; what matches as well keeps that order
    const talks = grouped(sessions.all).flatMap((g) => g.sessions).map((s) => ({
      key: s.id, session: s, command: undefined, name: s.title || s.windowName,
      hint: `${s.label ?? s.agent} in ${shortPath(s.cwd)}${sessions.several ? ` on ${sessions.on(s.host)?.label}` : ''}`, keys: '', run: () => onopen(s.id),
    }))
    const rest = commands.map((c) => ({ key: c.key ?? c.name, session: undefined, command: c, name: c.name, hint: c.hint ?? '', keys: c.keys ?? '', run: c.run }))
    return [...talks, ...rest]
      .flatMap((entry) => {
        const score = matches(`${entry.name} ${entry.hint}`, typed)
        return score === undefined ? [] : [{ ...entry, score }]
      })
      .sort((a, b) => (typed ? a.score - b.score : 0))
  })

  let count = $derived(found.length + search.found.length)

  function run(i: number) {
    const said = search.found[i - found.length]
    if (said) {
      const { query } = search
      box.close()
      return onsaid(said.host, query, said.item)
    }
    const entry = found[i]
    if (!entry) return
    // First, so that a sheet the command opens is not under this one
    box.close()
    entry.run()
  }
  function onkeydown(event: KeyboardEvent) {
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key]
    if (step) {
      event.preventDefault()
      at = (at + step + count) % Math.max(1, count)
      document.getElementById(`entry-${at}`)?.scrollIntoView({ block: 'nearest' })
    } else if (event.key === 'Enter' && !event.isComposing) {
      event.preventDefault()
      run(at)
    }
  }
</script>

<dialog bind:this={box} {onclose} aria-label="Search">
  <input
    bind:value={typed} {onkeydown} oninput={() => { at = 0; search.look(typed) }} placeholder="Search"
    role="combobox" aria-expanded="true" aria-controls="entries" aria-activedescendant="entry-{at}" aria-label="Search"
  />
  <div id="entries" role="listbox" aria-label="Matches">
    {#each found as entry, i (entry.key)}
      <button id="entry-{i}" type="button" tabindex="-1" role="option" aria-selected={i === at} class={["plain", entry.session?.state]} onpointermove={() => (at = i)} onclick={() => run(i)}>
        {#if entry.session}
          <AgentMark agent={entry.session.agent} color={entry.session.color} />
        {:else if entry.command}
          <span class="glyph">{#if entry.command.program}<ProgramIcon of={entry.command.program} />{:else}<entry.command.icon />{/if}</span>
        {/if}
        <span class="name"><span>{entry.name}</span> <small>{entry.hint}</small></span>
        {#if entry.session}<StateIcon state={entry.session.state} />{:else if entry.keys}<kbd>{entry.keys}</kbd>{/if}
      </button>
    {:else}
      {#if !search.found.length && !search.busy}<p class="quiet">Nothing matches “{typed}”.</p>{/if}
    {/each}
    {#if search.found.length || search.busy || search.silent.length}
      <div class="group" role="presentation">In messages{#if search.busy}<LoaderCircle class="spin" /><span role="status">Searching</span>{/if}</div>
    {/if}
    {#each search.found as { key, host, item }, n (key)}
      {const i = $derived(found.length + n)}
      <button id="entry-{i}" type="button" tabindex="-1" role="option" aria-selected={i === at} class="plain" onpointermove={() => (at = i)} onclick={() => run(i)}>
        <span class="glyph"><ProgramIcon of={item.kind ?? item.agent} /></span>
        <span class="told">
          <span class="name"><span>{item.title || 'Untitled'}</span> <small>{item.session ? 'Open' : ago(item.updatedAt)} in {shortPath(item.cwd ?? '')}{sessions.several ? ` on ${sessions.on(host)?.label}` : ''}</small></span>
          {#if item.match}<span class="match">{#each pieces(item.match.text, search.query) as piece, k (k)}{#if k % 2}<mark>{piece}</mark>{:else}{piece}{/if}{/each}</span>{/if}
        </span>
      </button>
    {/each}
    {#if search.silent.length}<p class="quiet">No answer from {search.silent.join(', ')}.</p>{/if}
  </div>
  <CloseButton />
</dialog>

<style>
  dialog { width: min(42rem, calc(100vw - 1.5rem)); margin-top: min(14vh, 8rem); padding: 0; overflow: hidden; }
  dialog[open] { display: flex; flex-direction: column; }
  input:not([type='radio']) { min-height: 3.4rem; padding: 0 3.75rem 0 1.1rem; border: 0; border-bottom: 1px solid var(--edge); border-radius: 0; background: none; font-size: 1.05rem; outline: none; }
  #entries { max-height: min(34rem, 65dvh); overflow-y: auto; padding: 0.35rem; }
  dialog > :global(.leave) { top: 0.5rem; right: 0.6rem; }
  #entries button { display: flex; justify-content: flex-start; gap: 0.65rem; width: 100%; min-height: 2.5rem; padding: 0.2rem 0.6rem; border-radius: 10px; line-height: 1.3; text-align: left; }
  #entries button[aria-selected='true'], #entries button[aria-selected='true']:hover:not(:disabled) { background: color-mix(in oklab, var(--link) 18%, transparent); }
  .glyph, button :global(.mark) { display: grid; flex: none; place-items: center; width: 1.7rem; height: 1.7rem; border-radius: 9px; }
  .glyph { background: var(--well); color: var(--link); }
  .name { display: flex; flex: 1; align-items: baseline; gap: 0.6rem; min-width: 0; white-space: nowrap; }
  .name > span, small { overflow: hidden; text-overflow: ellipsis; }
  .name > span { flex: 0 1 auto; min-width: 0; font-weight: 600; }
  small { flex: 1 1 0; min-width: 0; color: var(--quiet); font-size: 0.83rem; font-weight: 400; }
  p { padding: 1rem; }
  .group { display: flex; align-items: center; gap: 0.5rem; padding: 0.7rem 0.6rem 0.3rem; color: var(--quiet); font-size: 0.86rem; font-weight: 600; }
  .group span { font-weight: 400; }
  .group :global(svg) { width: 1rem; height: 1rem; }
  .group :global(.spin) { animation: spin 0.9s linear infinite; }
  @keyframes spin { to { rotate: 1turn; } }
  .told { display: grid; flex: 1; min-width: 0; }
  .match { overflow: hidden; color: var(--quiet); font-size: 0.86rem; font-weight: 400; text-overflow: ellipsis; white-space: nowrap; }
  mark { border-radius: 3px; background: color-mix(in oklab, var(--yellow) 35%, transparent); color: inherit; }
</style>
