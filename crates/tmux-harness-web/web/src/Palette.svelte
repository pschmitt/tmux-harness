<script lang="ts">
  import { onMount, type Component } from 'svelte'
  import AgentMark from './AgentMark.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import StateIcon from './StateIcon.svelte'
  import { grouped, sessions } from './lib/sessions.svelte'
  import { matches, shortPath } from './lib/timeline'

  export interface Command { name: string; key?: string; program?: string; hint?: string; keys?: string; icon: Component; run: () => void }
  let { commands, onclose, onopen }: { commands: Command[]; onclose: () => void; onopen: (id: string) => void } = $props()

  let box: HTMLDialogElement
  let typed = $state('')
  let at = $state(0)
  onMount(() => box.showModal())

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

  function run(i: number) {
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
      at = (at + step + found.length) % Math.max(1, found.length)
      document.getElementById(`entry-${at}`)?.scrollIntoView({ block: 'nearest' })
    } else if (event.key === 'Enter' && !event.isComposing) {
      event.preventDefault()
      run(at)
    }
  }
</script>

<dialog bind:this={box} {onclose} aria-label="Go to or do" onclick={(e) => { if (e.target === box) box.close() }}>
  <input
    bind:value={typed} {onkeydown} oninput={() => (at = 0)} placeholder="Go to a conversation or do something"
    role="combobox" aria-expanded="true" aria-controls="entries" aria-activedescendant="entry-{at}" aria-label="Go to or do"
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
    {:else}<p class="quiet">Nothing matches “{typed}”.</p>{/each}
  </div>
</dialog>

<style>
  dialog { width: min(42rem, calc(100vw - 1.5rem)); margin-top: min(14vh, 8rem); padding: 0; overflow: hidden; }
  dialog[open] { display: flex; flex-direction: column; }
  input:not([type='radio']) { min-height: 48px; padding: 0 1rem; border: 0; border-bottom: 1px solid var(--edge); border-radius: 0; background: none; font-size: 1.05rem; outline: none; }
  #entries { max-height: min(34rem, 65dvh); overflow-y: auto; padding: 0.35rem; }
  button { display: flex; justify-content: flex-start; gap: 0.65rem; width: 100%; min-height: 2.5rem; padding: 0.2rem 0.6rem; border-radius: 10px; line-height: 1.3; text-align: left; }
  button[aria-selected='true'], button[aria-selected='true']:hover:not(:disabled) { background: color-mix(in oklab, var(--link) 18%, transparent); }
  .glyph, button :global(.mark) { display: grid; flex: none; place-items: center; width: 1.7rem; height: 1.7rem; border-radius: 9px; }
  .glyph { background: var(--well); color: var(--link); }
  .name { display: flex; flex: 1; align-items: baseline; gap: 0.6rem; min-width: 0; white-space: nowrap; }
  .name > span, small { overflow: hidden; text-overflow: ellipsis; }
  .name > span { flex: 0 1 auto; min-width: 0; font-weight: 600; }
  small { flex: 1 1 0; min-width: 0; color: var(--quiet); font-size: 0.83rem; font-weight: 400; }
  p { padding: 1rem; }
</style>
