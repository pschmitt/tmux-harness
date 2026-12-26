<script lang="ts">
  import { ArrowUp, CloudOff, Folder, FolderSearch, Server } from '@lucide/svelte'
  import FolderPicker from './FolderPicker.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import Select from './Select.svelte'
  import { nameOf } from './lib/folders'
  import { sessions } from './lib/sessions.svelte'
  import { Starter, draft } from './lib/start.svelte'
  import { shortPath } from './lib/timeline'

  /** Starts a conversation with its first message, from the start page. */
  let { onopen }: { onopen: (id: string) => void } = $props()

  const starter = new Starter('')
  let choosing = $state(false)
  let ready = $derived(starter.ready && !!draft.text.trim())
  let folders = $derived([...new Set([starter.folder, ...starter.recent])])

  async function submit(event?: Event) {
    event?.preventDefault()
    if (!ready) return
    const made = await starter.start()
    if (made && 'id' in made) onopen(made.id)
  }
  function keys(event: KeyboardEvent) {
    // On a touch screen Enter is the only way to a new line
    if (event.key !== 'Enter' || event.isComposing || event.shiftKey || (matchMedia('(pointer: coarse)').matches && !event.ctrlKey && !event.metaKey)) return
    void submit(event)
  }
</script>

<form class="start" onsubmit={submit}>
  <textarea bind:value={draft.text} onkeydown={keys} rows="2" aria-label="Prompt of a new conversation" placeholder="What should an agent do?" autocapitalize="sentences"></textarea>
  <div class="with">
    <span class="agent" style:--agent={starter.agent?.color}>
      <Select pill label="Agent" bind:value={starter.agentId} options={starter.agents.map((a) => ({ value: a.id, label: a.label, mark: a }))} onchange={() => (starter.model = '')}>
        {#snippet icon()}<ProgramIcon of={starter.agent?.kind ?? ''} />{/snippet}
      </Select>
    </span>
    <Select
      pill label="Folder" title={shortPath(starter.folder)} value={starter.folder} options={folders.map((path) => ({ value: path, label: shortPath(path), icon: Folder }))}
      more={[{ label: 'Another folder…', icon: FolderSearch, run: () => (choosing = true) }]} onchange={(path) => starter.use(path)}
    >{#snippet icon()}<Folder />{/snippet}</Select>
    {#if sessions.several}
      <Select
        pill label="Computer" bind:value={starter.host} onchange={() => starter.moved()}
        options={sessions.hosts.map((h) => ({ value: h.name, label: h.label, icon: Server, disabled: h.link !== 'live' && sessions.link === 'live', hint: h.link === 'live' ? undefined : 'Not connected' }))}
      >{#snippet icon()}<Server />{/snippet}</Select>
    {/if}
    <button class="primary icon" aria-label="Start" title="Start in {nameOf(starter.folder)} (Enter)" disabled={!ready}><ArrowUp /></button>
  </div>
  {#if starter.problem}<p class="problem" role="alert">{starter.problem}</p>{/if}
  {#if starter.waits && !starter.problem && sessions.on(starter.host)?.link !== 'connecting'}<p class="waits" role="status"><CloudOff />No connection. It starts once there is one.</p>{/if}
</form>

{#if choosing}
  <dialog aria-labelledby="folder-title" {@attach (box) => box.showModal()} onclose={() => (choosing = false)}>
    <FolderPicker host={starter.host} folder={starter.folder} onuse={(path) => { starter.use(path); choosing = false }} onback={() => (choosing = false)} />
  </dialog>
{/if}

<style>
  .waits { display: flex; align-items: center; gap: 0.5rem; color: var(--quiet); font-size: 0.93rem; }
  .waits :global(svg) { width: 1.1rem; height: 1.1rem; }
  .start { display: grid; gap: 0.6rem; padding: 0.7rem; border: 1px solid var(--edge); border-radius: 20px; background: var(--solid); box-shadow: var(--shadow); transition: border-color 0.15s; }
  .start:focus-within { border-color: color-mix(in oklab, var(--link) 60%, transparent); }
  .start textarea { max-height: 40vh; padding: 0.4rem 0.5rem; border: 0; outline: 0; background: none; font-size: 1.1rem; line-height: 1.45; resize: none; field-sizing: content; }
  .with { display: flex; flex-wrap: wrap; align-items: center; gap: 0.5rem; }
  .agent { --agent-ink: color-mix(in oklab, var(--agent, var(--link)) 70%, var(--text)); display: flex; min-width: 0; }
  .with > .primary { margin-left: auto; border-radius: 50%; }
  p { padding: 0 0.5rem 0.2rem; }
  dialog[open] { display: flex; flex-direction: column; overflow: hidden; }
</style>
