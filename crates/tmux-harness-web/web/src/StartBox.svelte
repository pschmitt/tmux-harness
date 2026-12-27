<script lang="ts">
  import { ArrowUp, CloudOff, Folder, FolderSearch, Server, SlidersHorizontal } from '@lucide/svelte'
  import FolderPicker from './FolderPicker.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import Select from './Select.svelte'
  import { nameOf } from './lib/folders'
  import { sessions } from './lib/sessions.svelte'
  import { Starter, draft } from './lib/start.svelte'
  import { shortPath } from './lib/timeline'

  /** Starts a conversation with its first message, from the start page. `slim`: one line until it is used, for a phone. `onmore` opens the dialog that has the rest. */
  let { onopen, slim = false, onmore }: { onopen: (id: string) => void; slim?: boolean; onmore?: (host: string, agent: string) => void } = $props()

  const starter = new Starter('')
  let choosing = $state(false)
  let form = $state<HTMLElement>()
  let field = $state<HTMLElement>()
  let used = $state(false)
  /** A prompt that is not sent yet keeps it open. */
  let folded = $derived(slim && !used && !draft.text.trim())
  /** Its own menus and dialogs lie outside of it. A click, not the press: what is pressed must not move. */
  function leave(event: MouseEvent) {
    const to = event.target as Element
    if (used && !form?.contains(to) && !to.closest('dialog')) used = false
  }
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

<svelte:window onclickcapture={leave} />

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<form class={['start', { slim, folded }]} style:--agent={starter.agent?.color} bind:this={form} onsubmit={submit} onclick={() => { if (folded) field?.focus() }}>
  {#if folded}<span class="mark"><ProgramIcon of={starter.agent?.kind ?? ''} /></span>{/if}
  <textarea bind:this={field} onfocus={() => (used = true)} bind:value={draft.text} onkeydown={keys} rows={folded ? 1 : 2} aria-label="Prompt of a new conversation" placeholder="What should an agent do?" autocapitalize="sentences"></textarea>
  {#if !folded}
  <div class="with">
    <span class="agent">
      <Select pill label="Agent" bind:value={starter.agentId} options={starter.agents.map((a) => ({ value: a.id, label: a.label, mark: a }))} onchange={() => (starter.model = '')}
        more={onmore && [{ label: 'Model and more…', icon: SlidersHorizontal, run: () => onmore(starter.host, starter.agentId) }]}>
        {#snippet icon()}<ProgramIcon of={starter.agent?.kind ?? ''} />{/snippet}
      </Select>
    </span>
    <Select
      pill label="Folder" title={shortPath(starter.folder)} value={starter.folder} options={folders.map((path) => ({ value: path, label: slim ? nameOf(path) : shortPath(path), hint: slim ? shortPath(path).split('/').slice(0, -1).join('/') : undefined, icon: Folder }))}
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
  {/if}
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
  .start { display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.6rem; padding: 0.7rem; border: 1px solid var(--edge); border-radius: 20px; background: var(--solid); box-shadow: var(--shadow); transition: border-color 0.15s; }
  .start:focus-within { border-color: color-mix(in oklab, var(--link) 60%, transparent); }
  .start textarea { max-height: 40vh; padding: 0.4rem 0.5rem; border: 0; outline: 0; background: none; font-size: 1.1rem; line-height: 1.45; resize: none; field-sizing: content; }
  .with { display: flex; flex-wrap: wrap; align-items: center; gap: 0.5rem; }
  .agent, .mark { --agent-ink: color-mix(in oklab, var(--agent, var(--link)) 70%, var(--text)); display: flex; min-width: 0; }
  .folded { grid-template-columns: auto minmax(0, 1fr); align-items: center; gap: 0.3rem; padding: 0.35rem 0.6rem 0.35rem 1rem; border-radius: 999px; cursor: text; }
  .folded textarea { overflow: hidden; }
  /* On one line, whatever they are called */
  .slim .with { flex-wrap: nowrap; gap: 0.4rem; }
  .slim .with > .primary { flex: none; }
  .slim .agent { flex: none; max-width: 45%; }
  .slim .with :global(.pill) { min-width: 2.6rem; min-height: 2.6rem; }
  .slim .with :global(.pill > svg:last-child) { display: none; }
  .with > .primary { margin-left: auto; border-radius: 50%; }
  p { padding: 0 0.5rem 0.2rem; }
  dialog[open] { display: flex; flex-direction: column; overflow: hidden; }
</style>
