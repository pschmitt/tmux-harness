<script lang="ts">
  import { untrack } from 'svelte'
  import CloseButton from './CloseButton.svelte'
  import HostIcon from './HostIcon.svelte'
  import { ArrowUp, CloudOff, Folder, FolderSearch, SlidersHorizontal, Zap } from '@lucide/svelte'
  import FolderPicker from './FolderPicker.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import Select from './Select.svelte'
  import { nameOf } from './lib/folders'
  import { sessions } from './lib/sessions.svelte'
  import { Starter, draft } from './lib/start.svelte'
  import { shortPath } from './lib/timeline'

  /** Starts a conversation with its first message, from the start page. `slim`: its fields fit on one line, for a phone. `onmore` opens the dialog that has the rest. */
  let { onopen, slim = false, onmore }: { onopen: (id: string) => void; slim?: boolean; onmore?: (host: string, agent: string) => void } = $props()

  const starter = new Starter(sessions.near(''))
  /** Until something is chosen it goes to a computer that is there. */
  let chosen = $state(false)
  $effect(() => {
    const host = sessions.near('')
    untrack(() => {
      if (chosen || host === starter.host) return
      starter.host = host
      starter.moved()
    })
  })
  let choosing = $state(false)
  /** In the list of folders; no path is like that. */
  const QUICK = 'quick'
  let ready = $derived(starter.ready && !!draft.text.trim())
  let folders = $derived([...new Set([starter.folder, ...starter.recent])])

  async function submit(event?: Event) {
    event?.preventDefault()
    if (!ready) return
    const { stays } = starter
    const made = await starter.start()
    if (made && 'id' in made && !stays) onopen(made.id)
  }
  function keys(event: KeyboardEvent) {
    // On a touch screen Enter is the only way to a new line
    if (event.key !== 'Enter' || event.isComposing || event.shiftKey || (matchMedia('(pointer: coarse)').matches && !event.ctrlKey && !event.metaKey)) return
    void submit(event)
  }
</script>

<form class={['start', { slim }]} onsubmit={submit}>
  <textarea bind:value={draft.text} onkeydown={keys} rows={slim ? 1 : 2} aria-label="Prompt of a new conversation" placeholder="What should an agent do?" autocapitalize="sentences"></textarea>
  <div class="with">
    <span class="agent" style:--agent={starter.agent?.color}>
      <Select pill label="Agent" bind:value={starter.agentId} options={starter.agents.map((a) => ({ value: a.id, label: a.label, mark: { kind: a.icon ?? a.kind, color: a.color } }))} onchange={() => { chosen = true; starter.model = '' }}
        more={onmore && [{ label: 'Model and more…', icon: SlidersHorizontal, run: () => onmore(starter.host, starter.agentId) }]}>
        {#snippet icon()}<ProgramIcon of={starter.agent?.icon ?? starter.agent?.kind ?? ''} />{/snippet}
      </Select>
    </span>
    <Select
      pill label="Folder" title={starter.quick ? 'Quick chat' : shortPath(starter.folder)} value={starter.quick ? QUICK : starter.folder} options={[...(starter.quickable ? [{ value: QUICK, label: 'Quick chat', hint: 'In the background, no folder needed', icon: Zap }] : []), ...folders.map((path) => ({ value: path, label: slim ? nameOf(path) : shortPath(path), hint: slim ? shortPath(path).split('/').slice(0, -1).join('/') : undefined, icon: Folder }))]}
      more={[{ label: 'Another folder…', icon: FolderSearch, run: () => (choosing = true) }]} onchange={(path) => { chosen = true; if (path === QUICK) starter.quick = true; else starter.use(path) }}
    >{#snippet icon()}{#if starter.quick}<Zap />{:else}<Folder />{/if}{/snippet}</Select>
    {#if sessions.several}
      <Select
        pill label="Computer" bind:value={starter.host} onchange={() => { chosen = true; starter.moved() }}
        options={sessions.hosts.map((h) => ({ value: h.name, label: h.label, host: h.name, disabled: h.link !== 'live' && sessions.link === 'live', hint: h.link === 'live' ? undefined : 'Not connected' }))}
      >{#snippet icon()}<HostIcon host={starter.host} />{/snippet}</Select>
    {/if}
    <button class="primary icon" aria-label="Start" title="{starter.quick ? 'Start a quick chat' : `Start in ${nameOf(starter.folder)}`} (Enter)" disabled={!ready}><ArrowUp /></button>
  </div>
  {#if starter.problem}<p class="problem" role="alert">{starter.problem}</p>{/if}
  {#if starter.waits && !starter.problem && sessions.on(starter.host)?.link !== 'connecting'}<p class="waits" role="status"><CloudOff />{starter.why}</p>{/if}
</form>

{#if choosing}
  <dialog class="window" aria-labelledby="folder-title" {@attach (box) => box.showModal()} onclose={() => (choosing = false)}>
    <FolderPicker host={starter.host} folder={starter.folder} onuse={(path) => { chosen = true; starter.use(path); choosing = false }} onback={() => (choosing = false)} />
    <CloseButton />
  </dialog>
{/if}

<style>
  .waits { display: flex; align-items: center; gap: 0.5rem; color: var(--quiet); font-size: 0.93rem; }
  .waits :global(svg) { width: 1.1rem; height: 1.1rem; }
  .start { display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.6rem; padding: 0.7rem; border: 1px solid var(--prompt-edge); border-radius: var(--prompt-round); background: var(--prompt); box-shadow: var(--prompt-shadow); transition: border-color 0.15s; }
  .start:focus-within { border-color: var(--prompt-focus); }
  .start textarea { max-height: 40vh; padding: 0.4rem 0.5rem; border: 0; outline: 0; background: none; font-size: 1.1rem; line-height: 1.45; resize: none; field-sizing: content; }
  .with { display: flex; flex-wrap: wrap; align-items: center; gap: 0.5rem; }
  .agent { --agent-ink: color-mix(in oklab, var(--agent, var(--link)) 70%, var(--text)); display: flex; min-width: 0; }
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
