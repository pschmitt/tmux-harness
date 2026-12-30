<script lang="ts">
  import ProgramIcon from './ProgramIcon.svelte'
  import CloseButton from './CloseButton.svelte'
  import { ChevronRight, CloudOff, Folder, History, MessageSquare, Play, SquareTerminal, Zap } from '@lucide/svelte'
  import { onMount, tick, untrack } from 'svelte'
  import FolderPicker from './FolderPicker.svelte'
  import HostIcon from './HostIcon.svelte'
  import Meters from './Meters.svelte'
  import Select from './Select.svelte'
  import { nameOf } from './lib/folders'
  import { touch } from './lib/layout'
  import { defaultOption, modelOption } from './lib/controls'
  import { prefs, setOpenNew } from './lib/prefs.svelte'
  import { sessions } from './lib/sessions.svelte'
  import { Starter, draft } from './lib/start.svelte'
  import { shortPath } from './lib/timeline'
  import { usage } from './lib/usage.svelte'
  import { windows } from './lib/windows.svelte'

  let { host: first, agent: wanted, onclose, onopen, onterminal, onresume }: { host: string; agent: string; onclose: () => void; onopen: (id: string) => void; onterminal: (host: string, where: { session?: string; cwd: string }) => Promise<unknown>; onresume: () => void } = $props()

  let box: HTMLDialogElement
  let form = $state<HTMLFormElement>()
  let changer = $state<HTMLButtonElement>()
  let words = $state<HTMLTextAreaElement>()
  const starter = untrack(() => new Starter(first, wanted))
  /** Of the account that the chosen agent runs on. */
  let limits = $derived(usage.of(starter.host, starter.agentId))
  let kind = $state<'conversation' | 'terminal'>('conversation')
  let opening = $state(false)
  let quick = $derived(kind === 'conversation' && starter.quick)
  /** Those of the host; `starter` only knows the ones with a conversation. */
  let places = $derived([...new Map(windows.all.filter((w) => w.host === starter.host).map((w) => [w.session, w.sessionName]))])
  let tmux = $derived(kind === 'terminal' ? places : starter.tmuxSessions)
  /** Where a folder is, unless its name says that. */
  const inside = (path: string) => { const short = shortPath(path); return short === nameOf(path) ? '' : short.slice(0, short.lastIndexOf('/')) || '/' }
  let live = $derived(sessions.on(starter.host)?.link === 'live')
  /** The folder list is over the sheet. */
  let choosing = $state(false)

  onMount(() => {
    box.showModal()
    // A keyboard would cover half of the sheet
    if (touch()) box.focus()
    else words?.focus()
  })
  function keys(event: KeyboardEvent) {
    if (choosing || event.key !== 'Enter' || !(event.ctrlKey || event.metaKey)) return
    event.preventDefault()
    form?.requestSubmit()
  }

  function use(path: string) {
    starter.use(path)
    void leave()
  }
  async function leave() {
    choosing = false
    await tick()
    changer?.focus()
  }

  async function start(event: SubmitEvent) {
    event.preventDefault()
    if (kind === 'terminal') {
      opening = true
      // Opening it closes the sheet
      await onterminal(starter.host, { session: starter.tmux, cwd: starter.folder })
      opening = false
      return
    }
    const { stays } = starter
    const made = await starter.start()
    if (made && 'id' in made && !stays) onopen(made.id)
    else if (made) box.close()
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<dialog class="window" bind:this={box} {onclose} oncancel={(e) => { if (choosing && e.target === box) { e.preventDefault(); void leave() } }} onkeydown={keys} tabindex="-1" aria-labelledby={choosing ? 'folder-title' : 'new-title'}>
  {#if choosing}<FolderPicker host={starter.host} folder={starter.folder} onuse={use} onback={leave} />{:else}
  <div class="top">
    <h2 id="new-title" class="sr">New {kind}</h2>
    <div class="which" role="radiogroup" aria-label="What to open">
      <label><input type="radio" name="kind" value="conversation" bind:group={kind} /><MessageSquare />Conversation</label>
      <label><input type="radio" name="kind" value="terminal" bind:group={kind} /><SquareTerminal />Terminal</label>
    </div>
  </div>
  <form bind:this={form} onsubmit={start}>
    <div class="fields">
      {#if kind === 'conversation'}
        <textarea bind:this={words} bind:value={draft.text} rows="3" aria-label="Prompt" placeholder={quick ? 'What do you want to know?' : 'What should it do? You can leave this empty.'} autocapitalize="sentences"></textarea>
        <fieldset>
          <legend class="sr">Agent</legend>
          {#each starter.agents as a (a.id)}
            <label class="agent" style:--agent={a.color}>
              <input type="radio" name="agent" value={a.id} bind:group={starter.agentId} onchange={() => (starter.model = '')} />
              <ProgramIcon of={a.icon ?? a.kind} />{a.label}
            </label>
          {/each}
        </fieldset>
        {#if limits}<div class="limits" role="group" aria-label="Usage limits"><Meters usage={limits} host={starter.host} slim /></div>{/if}
      {/if}
      <div class="folder">
        <span aria-hidden="true">Folder</span>
        <button type="button" class="where" bind:this={changer} aria-label="Folder, {quick ? 'none, a quick chat' : shortPath(starter.folder)}" title={quick ? 'Choose a folder instead' : shortPath(starter.folder)} onclick={() => (choosing = true)}>
          {#if quick}<Zap /><b>Quick chat</b><small>In the background, no folder needed</small>{:else}<Folder /><b>{nameOf(starter.folder)}</b><small>{inside(starter.folder)}</small>{/if}<ChevronRight />
        </button>
        {const offered = $derived(kind === 'conversation' && starter.quickable)}
        {#if offered || starter.recent.length > 1 || (starter.recent[0] && starter.recent[0] !== starter.folder)}
          <div class="recent" role="group" aria-label="Folders in use">
            {#if offered}<button type="button" title="In the background, in a scratch folder of its own" aria-pressed={quick} onclick={() => (starter.quick = !quick)}><Zap />Quick chat</button>{/if}
            {#each starter.recent as path (path)}<button type="button" title={shortPath(path)} aria-pressed={!quick && path === starter.folder} onclick={() => { starter.quick = false; starter.folder = path }}><Folder />{nameOf(path)}</button>{/each}
          </div>
        {/if}
      </div>
      <div class="more">
        {#if sessions.several}
          <div class="field"><span aria-hidden="true">Computer</span>
            <Select
              label="Computer" bind:value={starter.host} onchange={() => starter.moved()}
              options={sessions.hosts.map((h) => ({ value: h.name, label: h.label, host: h.name, disabled: h.link !== 'live' && sessions.link === 'live', hint: h.link === 'live' ? undefined : 'Not connected' }))}
            >{#snippet icon()}<HostIcon host={starter.host} />{/snippet}</Select>
          </div>
        {/if}
        {#if kind === 'conversation' && starter.agent?.models?.length}
          <div class="field"><span aria-hidden="true">Model</span>
            <Select label="Model" bind:value={starter.model} options={[{ value: '', label: defaultOption(starter.agent) }, ...starter.agent.models.map((m) => ({ value: m.id, label: modelOption(m) }))]} />
          </div>
        {/if}
        {#if tmux.length > 1 && !quick}
          <div class="field"><span aria-hidden="true">tmux session</span>
            <Select label="tmux session" bind:value={starter.tmux} options={[{ value: '', label: 'Automatic' }, ...tmux.map(([id, name]) => ({ value: id, label: name }))]} />
          </div>
        {/if}
      </div>
      {#if kind === 'conversation' && !quick}
        <label class="show"><input type="checkbox" role="switch" checked={prefs.openNew} onchange={(e) => setOpenNew(e.currentTarget.checked)} />Open it when it starts</label>
      {/if}
    </div>
    {#if starter.problem}<p class="problem" role="alert">{starter.problem}</p>{/if}
    {#if kind === 'conversation' && starter.waits && !starter.problem && sessions.on(starter.host)?.link !== 'connecting'}<p class="waits" role="status"><CloudOff />{starter.why}</p>{/if}
    <div class="actions">
      {#if kind === 'conversation'}<button type="button" class="plain resume" title="Go on with an earlier conversation" onclick={onresume}><History />Resume</button>{/if}
      {#if kind === 'terminal'}<button class="primary" disabled={opening || !live || !starter.found}><SquareTerminal />{opening ? 'Opening' : 'Open'}</button>
      {:else}<button class="primary" disabled={!starter.ready}><Play />{starter.busy ? 'Starting' : 'Start'}</button>{/if}
    </div>
  </form>
  {/if}
  <CloseButton />
</dialog>

<style>
  .which { display: grid; flex: 0 1 21rem; grid-template-columns: 1fr 1fr; gap: 0.2rem; padding: 0.2rem; border-radius: 14px; background: var(--well); }
  .which label { display: flex; padding-inline: 0.6rem; white-space: nowrap; align-items: center; justify-content: center; gap: 0.5rem; min-height: 2.4rem; border-radius: 11px; color: var(--quiet); font-weight: 600; cursor: pointer; }
  .which label:has(:checked) { background: color-mix(in oklab, var(--link) 24%, var(--solid)); color: var(--link); }
  .which label:focus-within { outline: 2px solid var(--link); outline-offset: 2px; }
  .which input { position: absolute; width: 1px; height: 1px; min-height: 0; margin: 0; opacity: 0; }
  @media (pointer: coarse) { .which label { min-height: 44px; } }
  .waits { display: flex; align-items: center; gap: 0.5rem; color: var(--quiet); font-size: 0.93rem; }
  .waits :global(svg) { width: 1.1rem; height: 1.1rem; }
  dialog[open] { display: flex; flex-direction: column; overflow: hidden; }
  .top { display: flex; align-items: center; min-height: 2.4rem; margin-bottom: 0.65rem; padding-right: 3rem; }
  .sr { position: absolute; width: 1px; height: 1px; margin: 0; overflow: hidden; clip-path: inset(50%); }
  form { display: flex; flex-direction: column; gap: 0.6rem; min-height: 0; flex: 1; }
  /* Scrolls when the sheet is short, so that Start stays where it is */
  .fields { display: flex; flex: 1; flex-direction: column; gap: 0.95rem; min-height: 0; margin-inline: -1.25rem; padding-inline: 1.25rem; overflow-y: auto; }
  /* Room for the ring around the first and the last field */
  .fields > :global(:first-child) { margin-top: 4px; }
  .fields > :global(:last-child) { margin-bottom: 4px; }
  .fields > :global(*) { flex: none; }
  .actions { flex: none; margin-top: 0.3rem; }
  .resume { margin-right: auto; margin-left: -0.6rem; }
  .more { display: grid; grid-template-columns: repeat(auto-fit, minmax(9rem, 1fr)); gap: 0.7rem; }
  .more:empty { display: none; }
  .field > span, .folder > span { color: var(--quiet); font-size: 0.875rem; }
  .limits { display: grid; grid-template-columns: repeat(auto-fit, minmax(9rem, 1fr)); gap: 0.35rem 1.5rem; font-size: 0.875rem; }
  label, .field { display: grid; gap: 0.25rem; min-width: 0; }
  .show { display: flex; align-items: center; gap: 0.65rem; cursor: pointer; }
  fieldset { display: flex; flex-wrap: wrap; gap: 0.45rem; margin: 0; padding: 0; border: 0; }
  textarea { width: 100%; min-height: 5.4rem; max-height: 14rem; padding: 0.6rem 0.9rem; border-radius: 16px; line-height: 1.45; resize: none; field-sizing: content; }
  .agent { --agent-ink: color-mix(in oklab, var(--agent, var(--link)) 70%, var(--text)); display: flex; align-items: center; gap: 0.5rem; min-height: 2.6rem; padding: 0 0.9rem 0 0.7rem; border: 1px solid var(--edge); border-radius: 12px; background: var(--well); cursor: pointer; }
  .agent:has(:checked) { border-color: var(--agent-ink); background: color-mix(in oklab, var(--agent, var(--link)) 20%, var(--solid)); }
  .agent:focus-within { outline: 2px solid var(--link); outline-offset: 2px; }
  .agent input { position: absolute; width: 1px; height: 1px; min-height: 0; margin: 0; opacity: 0; }
  .folder { display: grid; gap: 0.25rem; }
  .where { justify-content: flex-start; gap: 0.65rem; width: 100%; min-height: 2.85rem; padding: 0.4rem 0.8rem; background: var(--well); font-weight: 400; text-align: left; }
  .where > :global(svg) { flex: none; width: 1.2rem; height: 1.2rem; color: var(--link); }
  .where > :global(svg:last-child) { width: 1rem; height: 1rem; color: var(--quiet); }
  .where > * { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  b { flex: 0 1 auto; min-width: 0; font-weight: 600; }
  small { flex: 1 100 0; min-width: 0; color: var(--quiet); font-size: 0.875rem; }
  /* To the edge of the sheet */
  .recent { display: flex; gap: 0.4rem; margin: 0.35rem -1.25rem 0; padding: 2px 1.25rem; mask-image: linear-gradient(to right, transparent, #000 1.25rem calc(100% - 2.5rem), transparent); overflow-x: auto; scrollbar-width: none; }
  .recent button { flex: none; max-width: 14rem; min-height: 2.2rem; padding: 0 0.9rem; border-radius: 999px; font-size: 0.92rem; }
  .recent [aria-pressed='true'] { border-color: transparent; background: color-mix(in oklab, var(--link) 24%, var(--solid)); color: var(--link); font-weight: 600; }
  @media (pointer: coarse) { .recent button { min-height: 2.6rem; } }
  :global(:root[data-phone]) dialog { width: 100%; max-width: 100%; height: 100dvh; max-height: 100dvh; margin: 0; padding: max(0.9rem, env(safe-area-inset-top)) 0.9rem max(0.75rem, env(safe-area-inset-bottom)); border: 0; border-radius: 0; }
  :global(:root[data-phone]) .actions button { min-height: 44px; }
  :global(:root[data-phone]) .actions .primary { flex: 1; }
  :global(:root[data-phone]) .resume { margin-left: 0; }
</style>
