<script lang="ts">
  import { onMount, type Component } from 'svelte'
  import AgentMark from './AgentMark.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import { sessions, stateLabel } from './lib/sessions.svelte'
  import { matches, shortPath } from './lib/timeline'

  export interface Command { name: string; key?: string; program?: string; hint?: string; keys?: string; icon: Component; run: () => void }
  let { commands, onclose, onopen }: { commands: Command[]; onclose: () => void; onopen: (id: string) => void } = $props()

  let box: HTMLDialogElement
  let typed = $state('')
  let at = $state(0)
  onMount(() => box.showModal())

  let found = $derived.by(() => {
    const talks = sessions.all.map((s) => ({
      key: s.id, session: s, command: undefined, name: s.title || s.windowName,
      hint: `${s.label ?? s.agent} in ${shortPath(s.cwd)}${sessions.several ? ` on ${sessions.on(s.host)?.label}` : ''}`, keys: s.state ? stateLabel[s.state] : '', run: () => onopen(s.id),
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
          <AgentMark agent={entry.session.agent} color={entry.session.color} phase={entry.session.state} />
        {:else if entry.command}
          <span class="glyph">{#if entry.command.program}<ProgramIcon of={entry.command.program} />{:else}<entry.command.icon />{/if}</span>
        {/if}
        <span class="name">{entry.name}<small>{entry.hint}</small></span>
        {#if entry.session}<span class="state">{entry.keys}</span>{:else if entry.keys}<kbd>{entry.keys}</kbd>{/if}
      </button>
    {:else}<p class="quiet">Nothing matches “{typed}”.</p>{/each}
  </div>
</dialog>

<style>
  dialog { width: min(42rem, calc(100vw - 1.5rem)); margin-top: min(14vh, 8rem); padding: 0; overflow: hidden; }
  dialog[open] { display: flex; flex-direction: column; }
  input:not([type='radio']) { min-height: 4rem; padding: 0 1.5rem; border: 0; border-bottom: 1px solid var(--edge); border-radius: 0; background: none; font-size: 1.2rem; outline: none; }
  #entries { max-height: min(28rem, 55dvh); overflow-y: auto; padding: 0.5rem; }
  button { display: flex; justify-content: flex-start; gap: 0.85rem; width: 100%; padding: 0.5rem 0.75rem; text-align: left; }
  button[aria-selected='true'], button[aria-selected='true']:hover:not(:disabled) { background: color-mix(in oklab, var(--link) 18%, transparent); }
  .glyph { display: grid; place-items: center; width: 2.4rem; height: 2.4rem; border-radius: 13px; background: var(--well); color: var(--link); }
  .name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 600; }
  small { display: block; overflow: hidden; text-overflow: ellipsis; color: var(--quiet); font-size: 0.86rem; font-weight: 400; }
  .state { color: color-mix(in oklab, var(--state, var(--quiet)) 80%, var(--text)); font-size: 0.9rem; }
  p { padding: 1rem; }
</style>
