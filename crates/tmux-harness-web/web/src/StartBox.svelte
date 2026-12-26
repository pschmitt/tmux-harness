<script lang="ts">
  import { ArrowUp, ChevronDown, Folder, Server } from '@lucide/svelte'
  import FolderPicker from './FolderPicker.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import { nameOf } from './lib/folders'
  import { sessions } from './lib/sessions.svelte'
  import { Starter, draft } from './lib/start.svelte'
  import { shortPath } from './lib/timeline'

  /** Starts a conversation with its first message, from the start page. */
  let { onopen }: { onopen: (id: string) => void } = $props()

  const OTHER = '\n'
  const starter = new Starter('')
  let choosing = $state(false)
  let ready = $derived(starter.ready && !!draft.text.trim())
  let folders = $derived([...new Set([starter.folder, ...starter.recent])])

  async function submit(event?: Event) {
    event?.preventDefault()
    if (!ready) return
    const id = await starter.start()
    if (id) onopen(id)
  }
  function keys(event: KeyboardEvent) {
    // On a touch screen Enter is the only way to a new line
    if (event.key !== 'Enter' || event.isComposing || event.shiftKey || (matchMedia('(pointer: coarse)').matches && !event.ctrlKey && !event.metaKey)) return
    void submit(event)
  }
  function folder(event: Event & { currentTarget: HTMLSelectElement }) {
    const { value } = event.currentTarget
    if (value !== OTHER) return starter.use(value)
    event.currentTarget.value = starter.folder
    choosing = true
  }
</script>

<form class="start" onsubmit={submit}>
  <textarea bind:value={draft.text} onkeydown={keys} rows="2" aria-label="First message of a new conversation" placeholder="What should an agent do?" autocapitalize="sentences"></textarea>
  <div class="with">
    <label title="Agent" style:--agent={starter.agent?.color}>
      <ProgramIcon of={starter.agent?.kind ?? ''} />
      <select aria-label="Agent" bind:value={starter.agentId} onchange={() => (starter.model = '')}>{#each starter.agents as a (a.id)}<option value={a.id}>{a.label}</option>{/each}</select>
      <ChevronDown />
    </label>
    <label title="Folder: {shortPath(starter.folder)}">
      <Folder />
      <select aria-label="Folder" value={starter.folder} onchange={folder}>
        {#each folders as path (path)}<option value={path}>{shortPath(path)}</option>{/each}
        <option value={OTHER}>Another folder…</option>
      </select>
      <ChevronDown />
    </label>
    {#if sessions.several}
      <label title="Computer">
        <Server />
        <select aria-label="Computer" bind:value={starter.host} onchange={() => starter.moved()}>{#each sessions.hosts as h (h.name)}<option value={h.name} disabled={h.link !== 'live'}>{h.label}</option>{/each}</select>
        <ChevronDown />
      </label>
    {/if}
    <button class="primary icon" aria-label="Start" title="Start in {nameOf(starter.folder)} (Enter)" disabled={!ready}><ArrowUp /></button>
  </div>
  {#if starter.problem}<p class="problem" role="alert">{starter.problem}</p>{/if}
</form>

{#if choosing}
  <dialog aria-labelledby="folder-title" {@attach (box) => box.showModal()} onclose={() => (choosing = false)}>
    <FolderPicker host={starter.host} folder={starter.folder} onuse={(path) => { starter.use(path); choosing = false }} onback={() => (choosing = false)} />
  </dialog>
{/if}

<style>
  .start { display: grid; gap: 0.6rem; padding: 0.7rem; border: 1px solid var(--edge); border-radius: 20px; background: var(--solid); box-shadow: var(--shadow); transition: border-color 0.15s; }
  .start:focus-within { border-color: color-mix(in oklab, var(--link) 60%, transparent); }
  .start textarea { max-height: 40vh; padding: 0.4rem 0.5rem; border: 0; outline: 0; background: none; font-size: 1.1rem; line-height: 1.45; resize: none; field-sizing: content; }
  .with { display: flex; flex-wrap: wrap; align-items: center; gap: 0.5rem; }
  label { --agent-ink: color-mix(in oklab, var(--agent, var(--link)) 70%, var(--text)); position: relative; display: flex; align-items: center; min-width: 0; max-width: 17rem; border: 1px solid var(--edge); border-radius: 999px; color: var(--quiet); }
  label:hover { border-color: color-mix(in oklab, var(--link) 60%, transparent); }
  label:focus-within { outline: 2px solid var(--link); outline-offset: 2px; }
  label > :global(svg) { position: absolute; left: 0.75rem; width: 1.1rem; height: 1.1rem; pointer-events: none; }
  label > :global(svg:last-child) { right: 0.6rem; left: auto; width: 0.95rem; }
  .start select { min-height: 2.25rem; padding: 0 1.9rem 0 2.25rem; border: 0; border-radius: inherit; outline: 0; background: none; font-size: 0.93rem; text-overflow: ellipsis; appearance: none; field-sizing: content; cursor: pointer; }
  option { background: var(--solid); color: var(--text); }
  .with button { margin-left: auto; border-radius: 50%; }
  p { padding: 0 0.5rem 0.2rem; }
  dialog[open] { display: flex; flex-direction: column; overflow: hidden; }
</style>
